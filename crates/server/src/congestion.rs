//! How much may be under way to one player at a time.

use quinn::congestion::{Controller, ControllerFactory, ControllerMetrics, CubicConfig};
use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

/// Enough for some 50 voices at once with a ping of 100 ms.
const FLOOR: u64 = 64 * 1024;

/// The usual control, except that it never goes below what voices need. It takes loss as a
/// sign to slow down, but voices cannot slow down: they would only be late as well.
#[derive(Default)]
pub struct RoomForVoices(Arc<CubicConfig>);

impl ControllerFactory for RoomForVoices {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        Box::new(Floored(self.0.clone().build(now, mtu)))
    }
}

struct Floored(Box<dyn Controller>);

impl Controller for Floored {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet: u64) {
        self.0.on_sent(now, bytes, last_packet);
    }

    fn on_ack(&mut self, now: Instant, sent: Instant, bytes: u64, app_limited: bool, rtt: &quinn_proto::RttEstimator) {
        self.0.on_ack(now, sent, bytes, app_limited, rtt);
    }

    fn on_end_acks(&mut self, now: Instant, in_flight: u64, app_limited: bool, largest: Option<u64>) {
        self.0.on_end_acks(now, in_flight, app_limited, largest);
    }

    fn on_congestion_event(&mut self, now: Instant, sent: Instant, persistent: bool, lost: u64) {
        self.0.on_congestion_event(now, sent, persistent, lost);
    }

    fn on_mtu_update(&mut self, mtu: u16) {
        self.0.on_mtu_update(mtu);
    }

    fn window(&self) -> u64 {
        self.0.window().max(FLOOR)
    }

    fn metrics(&self) -> ControllerMetrics {
        let mut metrics = self.0.metrics();
        metrics.congestion_window = self.window();
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self(self.0.clone_box()))
    }

    fn initial_window(&self) -> u64 {
        self.0.initial_window().max(FLOOR)
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losses_never_leave_less_than_voices_need() {
        let now = Instant::now();
        let mut c = Arc::new(RoomForVoices::default()).build(now, 1200);
        assert!(c.initial_window() >= FLOOR);
        for _ in 0..100 {
            c.on_congestion_event(now, now, true, 1200);
        }
        c.on_mtu_update(1400);
        assert_eq!((c.window(), c.clone_box().window(), c.metrics().congestion_window), (FLOOR, FLOOR, FLOOR));
        assert!(c.into_any().is::<Floored>());
    }
}
