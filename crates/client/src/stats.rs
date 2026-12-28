//! How well the connection is doing.

use acre_proto::Quality;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Loss is reported over this long, so that it reflects the present.
const WINDOW: usize = 30;

/// The grade others see looks back further when little was sent, or one lost packet
/// out of a quiet player's few would already count as a bad line.
const LONGEST: usize = 300;
const ENOUGH: u64 = 500;

/// Running totals since connecting.
#[derive(Clone, Copy, Default)]
pub struct Totals {
    pub sent: u64,
    pub sent_lost: u64,
    pub heard: u64,
    pub heard_lost: u64,
}

pub struct Stats {
    since: Instant,
    sampled: Instant,
    /// One entry per second, oldest first.
    samples: VecDeque<Totals>,
    ping: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    pub connected: Duration,
    pub ping: Duration,
    /// Share of our packets that did not arrive, 0 to 1.
    pub loss_out: f32,
    /// Share of other people's voice missing; `None` if nobody talked lately.
    pub loss_in: Option<f32>,
}

impl Default for Stats {
    fn default() -> Self {
        let now = Instant::now();
        Self { since: now, sampled: now, samples: VecDeque::from([Totals::default()]), ping: Duration::ZERO }
    }
}

impl Stats {
    pub fn is_due(&self) -> bool {
        self.sampled.elapsed() >= Duration::from_secs(1)
    }

    pub fn sample(&mut self, totals: Totals, ping: Duration) {
        self.sampled = Instant::now();
        self.ping = ping;
        self.samples.push_back(totals);
        while self.samples.len() > LONGEST + 1 {
            self.samples.pop_front();
        }
    }

    pub fn report(&self) -> Report {
        let b = self.samples.back().unwrap();
        let a = &self.samples[self.samples.len().saturating_sub(WINDOW + 1)];
        // Totals can dip: a packet given up as lost may still turn up.
        let share = |lost: u64, all: u64| (all > 0).then(|| (lost as f32 / all as f32).min(1.0));
        let heard_lost = b.heard_lost.saturating_sub(a.heard_lost);
        Report {
            connected: self.since.elapsed(),
            ping: self.ping,
            loss_out: share(b.sent_lost.saturating_sub(a.sent_lost), b.sent.saturating_sub(a.sent)).unwrap_or(0.0),
            loss_in: share(heard_lost, b.heard.saturating_sub(a.heard) + heard_lost),
        }
    }
}

impl Stats {
    pub fn quality(&self) -> Quality {
        let end = self.samples.back().unwrap();
        // Hundredths of a percent; `packets` gives lost and total since the start.
        let share = |packets: fn(&Totals) -> (u64, u64)| {
            let since =
                |a: &Totals| (packets(end).0.saturating_sub(packets(a).0), packets(end).1.saturating_sub(packets(a).1));
            let recent = self.samples.iter().rev().skip(WINDOW.min(self.samples.len() - 1));
            let (lost, all) =
                recent.map(since).find(|(_, all)| *all >= ENOUGH).unwrap_or_else(|| since(&self.samples[0]));
            // A single packet proves nothing.
            (all > 0).then(|| if lost < 2 { 0 } else { (lost * 10_000 / all).min(10_000) as u16 })
        };
        Quality {
            ping_ms: self.ping.as_millis().min(u16::MAX as u128) as u16,
            loss_out: share(|t| (t.sent_lost, t.sent)).unwrap_or(0),
            loss_in: share(|t| (t.heard_lost, t.heard + t.heard_lost)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_evening_takes_no_more_memory() {
        let mut s = Stats::default();
        (0..1000).for_each(|sent| s.sample(Totals { sent, ..Totals::default() }, Duration::ZERO));
        assert_eq!((s.samples.len(), s.samples[0].sent), (LONGEST + 1, 1000 - LONGEST as u64 - 1));
    }

    #[test]
    fn loss_covers_only_the_recent_past() {
        let mut s = Stats::default();
        assert_eq!((s.report().loss_out, s.report().loss_in), (0.0, None));
        let ping = Duration::from_millis(20);
        s.sample(Totals { sent: 100, sent_lost: 10, heard: 75, heard_lost: 25 }, ping);
        assert_eq!((s.report().loss_out, s.report().loss_in), (0.1, Some(0.25)));
        for i in 1..=WINDOW as u64 {
            s.sample(Totals { sent: 100 + i, sent_lost: 10, heard: 75, heard_lost: 25 }, ping);
        }
        assert_eq!((s.report().loss_out, s.report().loss_in), (0.0, None));
    }

    #[test]
    fn quality_is_fair_to_the_quiet() {
        let mut s = Stats::default();
        assert_eq!(s.quality(), Quality { ping_ms: 0, loss_out: 0, loss_in: None });
        // One keep-alive every other second, one of which got lost.
        (0..60).for_each(|i| {
            s.sample(Totals { sent: i / 2, sent_lost: 1, heard: 0, heard_lost: 0 }, Duration::from_millis(7))
        });
        assert_eq!(s.quality(), Quality { ping_ms: 7, loss_out: 0, loss_in: None });
        // Talking on a line that drops one in fifty, then on a clean one.
        let mut t = *s.samples.back().unwrap();
        for _ in 0..40 {
            t = Totals {
                sent: t.sent + 50,
                sent_lost: t.sent_lost + 1,
                heard: t.heard + 45,
                heard_lost: t.heard_lost + 5,
            };
            s.sample(t, Duration::ZERO);
        }
        assert_eq!((s.quality().loss_out, s.quality().loss_in), (200, Some(1000)));
        for _ in 0..WINDOW {
            t = Totals { sent: t.sent + 50, heard: t.heard + 50, ..t };
            s.sample(t, Duration::ZERO);
        }
        assert_eq!((s.quality().loss_out, s.quality().loss_in), (0, Some(0)));
    }
}
