//! Streaming sample-rate conversion with a windowed-sinc filter bank.

pub struct Resampler {
    channels: usize,
    /// Output rate : input rate, in lowest terms.
    up: usize,
    down: usize,
    half: usize,
    /// `up` filters of `2 * half` taps.
    bank: Vec<f32>,
    input: Vec<f32>,
    /// Position of the next output, in 1/`up` input frames from the buffer start.
    at: usize,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        let gcd = |mut a: u32, mut b: u32| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let g = gcd(from, to);
        let (up, down) = ((to / g) as usize, (from / g) as usize);
        let cutoff = (to as f64 / from as f64).min(1.0);
        let half = (16.0 / cutoff).ceil() as usize;
        let mut bank = Vec::with_capacity(up * half * 2);
        for phase in 0..up {
            let taps: Vec<f64> = (0..2 * half)
                .map(|t| {
                    let x = (t + 1) as f64 - half as f64 - phase as f64 / up as f64;
                    let p = std::f64::consts::PI * x;
                    let sinc = if x == 0.0 { cutoff } else { (p * cutoff).sin() / p };
                    let w = p / half as f64;
                    sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
                })
                .collect();
            let sum: f64 = taps.iter().sum();
            bank.extend(taps.iter().map(|t| (t / sum) as f32));
        }
        Self { channels, up, down, half, bank, input: vec![0.0; half * channels], at: half * up }
    }

    /// Appends the converted version of `samples` (interleaved) to `out`.
    pub fn process(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        if self.up == self.down {
            out.extend_from_slice(samples);
            return;
        }
        self.input.extend_from_slice(samples);
        let frames = self.input.len() / self.channels;
        while self.at / self.up + self.half < frames {
            let (whole, phase) = (self.at / self.up, self.at % self.up);
            let taps = &self.bank[phase * 2 * self.half..][..2 * self.half];
            let first = whole + 1 - self.half;
            for c in 0..self.channels {
                let input = self.input[first * self.channels + c..].iter().step_by(self.channels);
                out.push(taps.iter().zip(input).map(|(t, s)| t * s).sum());
            }
            self.at += self.down;
        }
        let done = (self.at / self.up + 1 - self.half).min(frames);
        self.input.drain(..done * self.channels);
        self.at -= done * self.up;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_survives_common_rates() {
        for (from, to) in [
            (44_100u32, 48_000u32),
            (48_000, 44_100),
            (96_000, 48_000),
            (16_000, 48_000),
            (192_000, 48_000),
            (48_000, 48_000),
        ] {
            let tone = |rate: u32, i: usize| (i as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            let mut r = Resampler::new(from, to, 2);
            let mut out = Vec::new();
            let input: Vec<f32> = (0..from as usize / 5).flat_map(|i| [tone(from, i), -tone(from, i)]).collect();
            // Uneven pieces must not matter.
            input.chunks(2 * 337).for_each(|c| r.process(c, &mut out));
            assert!((out.len() as i64 / 2 - to as i64 / 5).abs() < 80, "{from}->{to}: {}", out.len() / 2);
            let worst = (100..out.len() / 2)
                .map(|i| (out[2 * i] - tone(to, i)).abs().max((out[2 * i + 1] + tone(to, i)).abs()))
                .fold(0.0, f32::max);
            assert!(worst < 0.002, "{from}->{to}: off by {worst}");
        }
    }
}
