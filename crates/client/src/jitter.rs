//! Turns one person's irregularly arriving packets into a steady signal.

use crate::codec::{self, Decoder};
use acre_core::FRAME;
use acre_proto::Voice;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

// All in samples, as packets can be of 10 or 20 ms.
/// How late a packet may come. That much is collected before playback starts, and one
/// packet to begin with.
const CUSHION: usize = 1920;
/// Beyond this the backlog is skipped, or delay would only ever grow.
const LIMIT: usize = 9600;
const CONCEAL: usize = 3840;
/// A longer gap in the numbers is not loss: the talker's microphone was reopened.
const PLAUSIBLE: usize = 48_000;

pub struct Stream {
    decoder: Decoder,
    /// Of one packet.
    length: usize,
    packets: BTreeMap<i64, Voice>,
    newest: Option<i64>,
    next: i64,
    playing: bool,
    waiting_since: Instant,
    missing: u32,
    received: u64,
    lost: i64,
    pcm: VecDeque<i16>,
}

impl Stream {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            decoder: Decoder::new()?,
            length: codec::PACKET,
            packets: BTreeMap::new(),
            newest: None,
            next: i64::MIN,
            playing: false,
            waiting_since: Instant::now(),
            missing: 0,
            received: 0,
            lost: 0,
            pcm: VecDeque::new(),
        })
    }

    /// How many packets take that long.
    fn packets_in(&self, samples: usize) -> usize {
        samples / self.length
    }

    pub fn push(&mut self, packet: Voice) {
        self.length = codec::length(&packet.opus);
        let plausible = self.packets_in(PLAUSIBLE) as i16;
        // Nothing is that late: they count anew, for instance after changing their microphone.
        if self.newest.is_some_and(|n| (packet.sequence.wrapping_sub(n as u16) as i16) < -plausible) {
            self.packets.clear();
            (self.newest, self.next, self.playing) = (None, i64::MIN, false);
        }
        // Sequence numbers wrap; place this one near the newest seen.
        let at = match self.newest {
            None => packet.sequence as i64,
            Some(n) => n + packet.sequence.wrapping_sub(n as u16) as i16 as i64,
        };
        if !self.packets.contains_key(&at) {
            self.count(at);
        }
        if at < self.next {
            return;
        }
        if self.packets.is_empty() && !self.playing {
            self.waiting_since = Instant::now();
        }
        self.newest = Some(self.newest.map_or(at, |n| n.max(at)));
        self.packets.insert(at, packet);
        while self.packets.len() > self.packets_in(LIMIT) {
            self.packets.pop_first();
        }
    }

    /// Keeps the score by sequence number, as opposed to by what was audible.
    fn count(&mut self, at: i64) {
        self.received += 1;
        let plausible = self.packets_in(PLAUSIBLE) as i64;
        match self.newest.map(|n| at - n) {
            Some(ahead) if (1..=plausible).contains(&ahead) => self.lost += ahead - 1,
            Some(..=0) => self.lost = (self.lost - 1).max(0), // late, not lost
            _ => {}
        }
    }

    /// Packets received, and packets that never came.
    pub fn score(&self) -> (u64, u64) {
        (self.received, self.lost as u64)
    }

    /// Nothing is playing or about to.
    pub fn is_idle(&self) -> bool {
        !self.playing && self.packets.is_empty() && self.pcm.is_empty()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// The next 10 ms, or `None` while silent.
    pub fn pull(&mut self) -> Option<[i16; FRAME]> {
        while self.pcm.len() < FRAME {
            if !self.playing {
                let target = self.packets_in(CUSHION) + 1;
                let longest = Duration::from_micros((target * self.length) as u64 * 1000 / 48);
                let ready = self.packets.len() >= target
                    || self.packets.values().any(|p| p.last)
                    || (!self.packets.is_empty() && self.waiting_since.elapsed() > longest);
                if !ready {
                    self.pcm.clear();
                    return None;
                }
                self.playing = true;
                self.missing = 0;
                self.next = *self.packets.first_key_value().unwrap().0;
            }
            self.step();
        }
        let mut out = [0; FRAME];
        out.iter_mut().zip(self.pcm.drain(..FRAME)).for_each(|(o, s)| *o = s);
        Some(out)
    }

    fn step(&mut self) {
        let conceal = self.packets_in(CONCEAL);
        if let Some((&first, _)) = self.packets.first_key_value() {
            if first - self.next > conceal as i64 {
                self.next = first;
            }
        }
        let block = if let Some(p) = self.packets.remove(&self.next) {
            self.missing = 0;
            self.playing = !p.last;
            self.decoder.decode(Some(&p.opus), false, self.length)
        } else if let Some(p) = self.packets.get(&(self.next + 1)) {
            self.decoder.decode(Some(&p.opus), true, self.length)
        } else {
            self.missing += 1;
            // Whoever this was has stopped, or the connection has: wait afresh.
            self.playing = (self.missing as usize) < conceal || !self.packets.is_empty();
            self.decoder.decode(None, false, self.length)
        };
        self.next += 1;
        self.pcm.extend(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Encoder, LONG_PACKET, PACKET};
    use bytes::Bytes;

    /// Found by fuzzing: they stayed silent until they had caught up, for minutes.
    #[test]
    fn whoever_counts_anew_is_heard() {
        for start in [0, 100, 40_000, 65_000] {
            let mut s = Stream::new().unwrap();
            packets(10, 200).into_iter().for_each(|p| s.push(p));
            while s.pull().is_some() {}
            packets(10, start).into_iter().for_each(|p| s.push(p));
            assert!((0..10).all(|_| s.pull().is_some()), "from {start}");
            assert_eq!(s.score(), (20, 0));
        }
    }

    fn packets(n: usize, start: u16) -> Vec<Voice> {
        packets_of(PACKET, n, start)
    }

    fn packets_of(length: usize, n: usize, start: u16) -> Vec<Voice> {
        let mut e = Encoder::new().unwrap();
        (0..n)
            .map(|p| {
                let pcm: Vec<i16> =
                    (0..length).map(|i| (((p * length + i) as f32 * 0.03).sin() * 9000.0) as i16).collect();
                Voice { sequence: start.wrapping_add(p as u16), last: p + 1 == n, opus: Bytes::from(e.encode(&pcm)) }
            })
            .collect()
    }

    fn drain(s: &mut Stream) -> Vec<[i16; FRAME]> {
        std::iter::from_fn(|| s.pull()).take(1000).collect()
    }

    fn loud(f: &[i16; FRAME]) -> bool {
        f.iter().any(|s| s.abs() > 3000)
    }

    #[test]
    fn plays_in_order_across_wraparound_with_loss_and_reordering() {
        for length in [PACKET, LONG_PACKET] {
            in_order(length);
        }
    }

    fn in_order(length: usize) {
        let frames = length / FRAME;
        let mut s = Stream::new().unwrap();
        let mut p = packets_of(length, 9, 65_533);
        p.remove(4); // lost
        p.swap(1, 2);
        p.push(p[0].clone()); // duplicate
        p.into_iter().for_each(|p| s.push(p));
        let out = drain(&mut s);
        assert_eq!(out.len(), 9 * frames);
        assert!(out[1..].iter().all(loud), "the gap is concealed");
        assert!(s.is_idle());
        assert_eq!(s.score(), (8, 1), "reordered and repeated packets are not losses");
        // The next sentence continues the numbering.
        packets_of(length, 4, 65_533u16.wrapping_add(9)).into_iter().for_each(|p| s.push(p));
        assert_eq!(drain(&mut s).len(), 4 * frames);
    }

    #[test]
    fn what_comes_too_late_is_not_played() {
        let mut s = Stream::new().unwrap();
        let mut p = packets(6, 0);
        let late = p.remove(1);
        p.into_iter().for_each(|p| s.push(p));
        for _ in 0..6 {
            s.pull();
        }
        let left = s.packets.len();
        s.push(late);
        assert_eq!(s.packets.len(), left);
        assert_eq!(s.score(), (6, 0), "but it did arrive");
    }

    #[test]
    fn waits_for_a_cushion_and_gives_up_on_silence() {
        // 50 ms of short packets, or 60 of those from before.
        for (length, cushion) in [(PACKET, 5), (LONG_PACKET, 3)] {
            let mut s = Stream::new().unwrap();
            let mut p = packets_of(length, 7, 0);
            p[6].last = false;
            for (n, p) in p.into_iter().enumerate() {
                assert_eq!(s.playing, n >= cushion);
                s.push(p);
                assert_eq!(s.pull().is_some(), n + 1 >= cushion, "{n}");
            }
            let played = 7 - cushion + 1;
            assert_eq!(drain(&mut s).len(), (7 * length + CONCEAL) / FRAME - played);
            assert!(s.is_idle());
        }
    }

    #[test]
    fn garbage_is_harmless_and_backlog_is_bounded() {
        let mut s = Stream::new().unwrap();
        for i in 0..2000u32 {
            let junk: Vec<u8> =
                (0..i % 90).map(|b| (b.wrapping_mul(i).wrapping_mul(2_654_435_761) >> 13) as u8).collect();
            s.push(Voice { sequence: (i * 7) as u16, last: i % 50 == 0, opus: junk.into() });
            assert!(s.packets.len() <= LIMIT / PACKET);
            if i % 2 == 0 {
                s.pull();
            }
        }
    }
}
