//! Turns one person's irregularly arriving packets into a steady signal.

use crate::codec::Decoder;
use acre_core::FRAME;
use acre_proto::Voice;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Packets (20 ms each) collected before playback starts.
const TARGET: usize = 3;
/// Beyond this the backlog is skipped, or delay would only ever grow.
const LIMIT: usize = 10;
const CONCEAL: u32 = 4;
/// A longer gap in the numbers is not loss: the talker's microphone was reopened.
const PLAUSIBLE: i64 = 50;

pub struct Stream {
    decoder: Decoder,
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

    pub fn push(&mut self, packet: Voice) {
        // Nothing is that late: they count anew, for instance after changing their microphone.
        if self.newest.is_some_and(|n| (packet.sequence.wrapping_sub(n as u16) as i16) < -PLAUSIBLE as i16) {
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
        while self.packets.len() > LIMIT {
            self.packets.pop_first();
        }
    }

    /// Keeps the score by sequence number, as opposed to by what was audible.
    fn count(&mut self, at: i64) {
        self.received += 1;
        match self.newest.map(|n| at - n) {
            Some(ahead @ 1..=PLAUSIBLE) => self.lost += ahead - 1,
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
                let ready = self.packets.len() >= TARGET
                    || self.packets.values().any(|p| p.last)
                    || (!self.packets.is_empty()
                        && self.waiting_since.elapsed() > Duration::from_millis(20 * TARGET as u64));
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
        if let Some((&first, _)) = self.packets.first_key_value() {
            if first - self.next > CONCEAL as i64 {
                self.next = first;
            }
        }
        let block = if let Some(p) = self.packets.remove(&self.next) {
            self.missing = 0;
            self.playing = !p.last;
            self.decoder.decode(Some(&p.opus), false)
        } else if let Some(p) = self.packets.get(&(self.next + 1)) {
            self.decoder.decode(Some(&p.opus), true)
        } else {
            self.missing += 1;
            // Whoever this was has stopped, or the connection has: wait afresh.
            self.playing = self.missing < CONCEAL || !self.packets.is_empty();
            self.decoder.decode(None, false)
        };
        self.next += 1;
        self.pcm.extend(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Encoder, PACKET};
    use bytes::Bytes;

    /// Found by fuzzing: they stayed silent until they had caught up, for minutes.
    #[test]
    fn whoever_counts_anew_is_heard() {
        for start in [0, 100, 40_000, 65_000] {
            let mut s = Stream::new().unwrap();
            packets(10, 200).into_iter().for_each(|p| s.push(p));
            while s.pull().is_some() {}
            packets(10, start).into_iter().for_each(|p| s.push(p));
            assert!((0..20).all(|_| s.pull().is_some()), "from {start}");
            assert_eq!(s.score(), (20, 0));
        }
    }

    fn packets(n: usize, start: u16) -> Vec<Voice> {
        let mut e = Encoder::new().unwrap();
        (0..n)
            .map(|p| {
                let pcm: [i16; PACKET] =
                    std::array::from_fn(|i| (((p * PACKET + i) as f32 * 0.03).sin() * 9000.0) as i16);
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
        let mut s = Stream::new().unwrap();
        let mut p = packets(9, 65_533);
        p.remove(4); // lost
        p.swap(1, 2);
        p.push(p[0].clone()); // duplicate
        p.into_iter().for_each(|p| s.push(p));
        let out = drain(&mut s);
        assert_eq!(out.len(), 18);
        assert!(out[1..].iter().all(loud), "the gap is concealed");
        assert!(s.is_idle());
        assert_eq!(s.score(), (8, 1), "reordered and repeated packets are not losses");
        // The next sentence continues the numbering.
        packets(4, 65_533u16.wrapping_add(9)).into_iter().for_each(|p| s.push(p));
        assert_eq!(drain(&mut s).len(), 8);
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
        let mut s = Stream::new().unwrap();
        let mut p = packets(5, 0);
        p[4].last = false;
        let mut p = p.into_iter();
        s.push(p.next().unwrap());
        assert!(s.pull().is_none());
        p.for_each(|p| s.push(p));
        assert_eq!(drain(&mut s).len(), 10 + 2 * CONCEAL as usize);
        assert!(s.is_idle());
    }

    #[test]
    fn garbage_is_harmless_and_backlog_is_bounded() {
        let mut s = Stream::new().unwrap();
        for i in 0..2000u32 {
            let junk: Vec<u8> =
                (0..i % 90).map(|b| (b.wrapping_mul(i).wrapping_mul(2_654_435_761) >> 13) as u8).collect();
            s.push(Voice { sequence: (i * 7) as u16, last: i % 50 == 0, opus: junk.into() });
            assert!(s.packets.len() <= LIMIT);
            if i % 2 == 0 {
                s.pull();
            }
        }
    }
}
