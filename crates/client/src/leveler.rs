//! Automatic microphone volume: brings every voice to the same loudness, slowly
//! enough that a raised voice within a sentence still sounds raised.

/// Loudness aimed for, relative to full scale (-18 dB).
const TARGET: f32 = 0.126;
/// Never amplify beyond +24 dB, nor reduce beyond -18 dB.
const LARGEST: f32 = 15.8;
const SMALLEST: f32 = 0.126;
/// Speech frames (10 ms) during which it settles quickly on a new voice.
const SETTLING: u32 = 100;
/// Peaks above this are rounded off instead of clipped.
const KNEE: f32 = 0.7;

pub struct Leveler {
    gain: f32,
    /// Mean power of recent speech, before gain.
    power: f32,
    frames: u32,
}

impl Default for Leveler {
    fn default() -> Self {
        Self { gain: 1.0, power: 0.0, frames: 0 }
    }
}

impl Leveler {
    /// Processes 10 ms of samples (-1 to 1). `learn` says that this is the user
    /// speaking; anything else, such as noise or silence, must not move the volume.
    pub fn process(&mut self, samples: &mut [f32], learn: bool) {
        let before = self.gain;
        if learn {
            let now = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
            self.frames += 1;
            let settling = self.frames <= SETTLING;
            // A plain average at first, then one over the last 1.5 seconds or so.
            self.power += (now - self.power) / self.frames.min(if settling { SETTLING } else { 150 }) as f32;
            let wanted = (TARGET / self.power.sqrt().max(1e-6)).clamp(SMALLEST, LARGEST);
            // Per frame: 1.5 dB while settling; later 0.2 dB down and 0.05 dB up.
            let (up, down) = if settling { (1.19, 0.84) } else { (1.006, 0.977) };
            self.gain = wanted.clamp(self.gain * down, self.gain * up);
        }
        let step = (self.gain - before) / samples.len() as f32;
        for (i, s) in samples.iter_mut().enumerate() {
            *s = round_off(*s * (before + step * (i + 1) as f32));
        }
    }
}

fn round_off(s: f32) -> f32 {
    let over = s.abs() - KNEE;
    if over <= 0.0 {
        return s;
    }
    let room = 1.0 - KNEE;
    (KNEE + room * (over / room).tanh()).copysign(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(n: usize, loudness: f32) -> Vec<f32> {
        (0..480)
            .map(|i| {
                let t = (n * 480 + i) as f32 / 48_000.0;
                let syllables = 0.6 + 0.4 * (t * 25.0).sin();
                (t * 900.0).sin() * syllables * loudness
            })
            .collect()
    }

    fn decibels(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).log10()
    }

    #[test]
    fn quiet_and_loud_voices_end_up_alike() {
        for loudness in [0.02, 0.1, 0.5, 1.0] {
            let mut l = Leveler::default();
            let out: Vec<f32> = (0..300)
                .flat_map(|n| {
                    let mut f = voice(n, loudness);
                    l.process(&mut f, true);
                    f
                })
                .collect();
            let half_second = decibels(&out[24_000..48_000]);
            let settled = decibels(&out[96_000..]);
            assert!((settled + 18.0).abs() < 1.0, "{loudness}: {settled}");
            assert!((half_second + 18.0).abs() < 3.0, "{loudness}: {half_second} early on");
            assert!(out.iter().all(|s| s.abs() <= 1.0));
        }
    }

    #[test]
    fn noise_is_not_pumped_up_and_shouting_stays_louder() {
        let mut l = Leveler::default();
        (0..200).for_each(|n| l.process(&mut voice(n, 0.2), true));
        let gain = l.gain;
        (0..1000).for_each(|n| l.process(&mut voice(n, 0.001), false));
        assert_eq!(l.gain, gain);
        let mut shout = voice(0, 0.6);
        l.process(&mut shout, true);
        let mut normal = voice(0, 0.2);
        l.process(&mut normal, true);
        assert!(decibels(&shout) > decibels(&normal) + 6.0);
    }
}
