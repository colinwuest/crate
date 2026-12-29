//! Takes out of the microphone's sound what the speakers have just played, for people
//! without a headset. The work is done by a port of WebRTC's echo canceller.

use acre_core::FRAME;
use sonora::config::{EchoCanceller, MaxProcessingRate, Pipeline};
use sonora::{AudioProcessing, Config, StreamConfig};

/// 10 ms of what was played, left and right.
pub type Played = [[f32; FRAME]; 2];

/// Everything on the left or right side goes to that ear, however many speakers there are.
pub fn both_sides(block: &[i16], outputs: usize) -> Played {
    let mut sides = [[0.0; FRAME]; 2];
    for (i, frame) in block.chunks_exact(outputs).enumerate() {
        for (n, s) in frame.iter().enumerate() {
            sides[n % 2][i] += *s as f32 / 32_768.0;
        }
        if outputs == 1 {
            sides[1][i] = sides[0][i];
        }
    }
    sides
}

pub struct Canceller(AudioProcessing);

impl Default for Canceller {
    fn default() -> Self {
        let config = Config {
            pipeline: Pipeline {
                maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
                ..Pipeline::default()
            },
            echo_canceller: Some(EchoCanceller::default()),
            ..Config::default()
        };
        let sound = |channels| StreamConfig::new(acre_core::SAMPLE_RATE, channels);
        Self(AudioProcessing::builder().config(config).capture_config(sound(1)).render_config(sound(2)).build())
    }
}

impl Canceller {
    /// `played` is what has been since the last time.
    pub fn clean(&mut self, played: &[Played], recorded: &[f32]) -> Vec<f32> {
        let fits = "blocks are of the right size";
        for [left, right] in played {
            let mut ignored = [[0.0; FRAME]; 2];
            let [l, r] = &mut ignored;
            self.0.process_render_f32(&[left, right], &mut [l, r]).expect(fits);
        }
        let mut clean = vec![0.0; FRAME];
        self.0.process_capture_f32(&[recorded], &mut [&mut clean]).expect(fits);
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;

    #[test]
    fn what_nobody_asks_for_does_not_pile_up() {
        let mut s = State::new(crate::config::Config { echo_cancellation: true, ..Default::default() }, None);
        let play = |s: &mut State, n| (0..n).for_each(|_| s.render(&mut [0; FRAME * 2], 2));
        play(&mut s, 3);
        assert_eq!(s.take_played().unwrap().len(), 3);
        play(&mut s, 1000);
        assert_eq!(s.take_played().unwrap().len(), 50);
        assert_eq!(s.take_played().unwrap().len(), 0);
        play(&mut s, 3);
        s.config.echo_cancellation = false;
        play(&mut s, 3);
        assert!(s.take_played().is_none());
    }

    #[test]
    fn sides() {
        let block = |frame: &[i16]| frame.repeat(FRAME);
        let first = |p: Played| (p[0][FRAME - 1], p[1][FRAME - 1]);
        assert_eq!(first(both_sides(&block(&[8192]), 1)), (0.25, 0.25));
        assert_eq!(first(both_sides(&block(&[8192, 0]), 2)), (0.25, 0.0));
        assert_eq!(first(both_sides(&block(&[8192, 0, 0, 0, 0, 8192, 8192, 0]), 8)), (0.5, 0.25));
    }
}
