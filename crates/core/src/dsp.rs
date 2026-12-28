//! ACRE2's voice colouring: volume ramps, radio distortion and the "babel"
//! scrambling of languages the listener does not understand. Constants and
//! rounding follow ACRE2 2.9.0 so radios sound the way players expect.

use std::f64::consts::PI;

const RATE: f64 = 48_000.0;

#[derive(Clone, Copy)]
struct Biquad {
    a1: f64,
    a2: f64,
    b0: f64,
    b1: f64,
    b2: f64,
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    v1: f64,
    v2: f64,
}

impl BiquadState {
    fn run(&mut self, x: f64, c: &Biquad, bias: f64) -> f64 {
        let w = x - c.a1 * self.v1 - c.a2 * self.v2 + bias;
        let y = c.b0 * w + c.b1 * self.v1 + c.b2 * self.v2;
        self.v2 = self.v1;
        self.v1 = w;
        y
    }
}

/// Cascade of second-order sections.
struct Filter {
    sections: Vec<(Biquad, BiquadState)>,
    /// Tiny alternating offset that keeps the state out of denormals.
    bias: f64,
}

impl Filter {
    fn new(sections: Vec<Biquad>) -> Self {
        Self { sections: sections.into_iter().map(|s| (s, BiquadState::default())).collect(), bias: 1e-8 }
    }

    fn resonant(cutoff: f64, q: f64, high: bool) -> Self {
        let (sn, cs) = (2.0 * PI * cutoff / RATE).sin_cos();
        let alpha = sn / (2.0 * q);
        let a0 = 1.0 + alpha;
        let (edge, mid) = if high { ((1.0 + cs) / 2.0, -(1.0 + cs)) } else { ((1.0 - cs) / 2.0, 1.0 - cs) };
        Self::new(vec![Biquad {
            a1: -2.0 * cs / a0,
            a2: (1.0 - alpha) / a0,
            b0: edge / a0,
            b1: mid / a0,
            b2: edge / a0,
        }])
    }

    /// Changes everything below `cutoff` by `decibels`.
    fn low_shelf(cutoff: f64, decibels: f64) -> Self {
        let a = 10f64.powf(decibels / 40.0);
        let (sn, cs) = (2.0 * PI * cutoff / RATE).sin_cos();
        let slope = 2.0 * a.sqrt() * (sn / 2.0 * 2f64.sqrt());
        let (up, down) = (a + 1.0, a - 1.0);
        let a0 = up + down * cs + slope;
        Self::new(vec![Biquad {
            a1: -2.0 * (down + up * cs) / a0,
            a2: (up + down * cs - slope) / a0,
            b0: a * (up - down * cs + slope) / a0,
            b1: 2.0 * a * (down - up * cs) / a0,
            b2: a * (up - down * cs - slope) / a0,
        }])
    }

    /// Fourth-order Butterworth low-pass via the bilinear transform.
    fn butterworth4(cutoff: f64) -> Self {
        let f = (PI * cutoff / RATE).tan();
        let mut sections: Vec<Biquad> = (0..2)
            .map(|i| {
                let theta = PI / 2.0 + (2 * i + 1) as f64 * PI / 8.0;
                let (im, re) = theta.sin_cos();
                let (re, im) = (f * re, f * im);
                // pole = (1 + c) / (1 - c)
                let d = (1.0 - re) * (1.0 - re) + im * im;
                let pr = ((1.0 + re) * (1.0 - re) - im * im) / d;
                let pi = 2.0 * im / d;
                Biquad { a1: -2.0 * pr, a2: pr * pr + pi * pi, b0: 1.0, b1: 2.0, b2: 1.0 }
            })
            .collect();
        let dc: f64 = sections.iter().map(|s| (s.b0 + s.b1 + s.b2) / (1.0 + s.a1 + s.a2)).product();
        let first = &mut sections[0];
        first.b0 /= dc;
        first.b1 /= dc;
        first.b2 /= dc;
        Self::new(sections)
    }

    fn process(&mut self, samples: &mut [f32]) {
        for s in samples {
            self.bias = -self.bias;
            let mut bias = self.bias;
            let mut x = *s as f64;
            for (c, st) in &mut self.sections {
                x = st.run(x, c, bias);
                bias = 0.0;
            }
            *s = x as f32;
        }
    }
}

/// 15-bit linear congruential generator; the noise shaping is tuned to its range.
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
        ((self.0 >> 16) & 0x7fff) as f32
    }
}

/// Scale by a gain that ramps from the previous block's gain to this one's.
pub fn volume(samples: &mut [i16], from: f32, to: f32) {
    if to.is_nan() || to <= 0.001 {
        samples.fill(0);
        return;
    }
    let n = samples.len() as f32;
    let dif = to - from;
    for (i, s) in samples.iter_mut().enumerate() {
        let v = from + dif * (i as f32 / n);
        *s = (*s as f32 * v) as i16; // float-to-int casts saturate
    }
}

/// Constant gain, saturating.
pub fn gain(samples: &mut [i16], gain: f32) {
    if gain != 1.0 {
        for s in samples {
            *s = (*s as f32 * gain) as i16;
        }
    }
}

pub struct Radio {
    high: Filter,
    low: Filter,
    /// Takes the bass out of small loudspeakers; since ACRE2 2.9.1.
    thin: Option<Filter>,
    pink: [f32; 3],
    ring_phase: f32,
    scratch: Vec<f32>,
}

impl Default for Radio {
    fn default() -> Self {
        Self {
            high: Filter::resonant(750.0, 0.97, true),
            low: Filter::resonant(4000.0, 2.0, false),
            thin: None,
            pink: [0.0; 3],
            ring_phase: 0.0,
            scratch: Vec::new(),
        }
    }
}

impl Radio {
    pub fn loudspeaker() -> Self {
        Self { thin: Some(Filter::low_shelf(1000.0, -10.0)), ..Self::default() }
    }

    /// `quality` is the received signal quality, 0 (nothing) to 1 (clear).
    pub fn process(&mut self, samples: &mut [i16], quality: f32, noise: bool, rng: &mut Rng) {
        if quality.is_nan() || quality <= 0.0 {
            samples.fill(0);
            return;
        }
        let mut buf = std::mem::take(&mut self.scratch);
        buf.clear();
        buf.extend(samples.iter().map(|&s| s as f32 * (1.0 / 32768.0) * 3.0));
        if noise {
            self.static_noise(&mut buf, quality, rng);
        }
        self.ring_modulate(&mut buf, quality);
        hold(&mut buf, quality);
        self.low.process(&mut buf);
        self.high.process(&mut buf);
        if let Some(thin) = &mut self.thin {
            thin.process(&mut buf);
        }
        for (s, b) in samples.iter_mut().zip(&buf) {
            *s = (b.clamp(-1.0, 1.0) * 32767.0).floor() as i16;
        }
        self.scratch = buf;
    }

    fn static_noise(&mut self, buf: &mut [f32], quality: f32, rng: &mut Rng) {
        const AMP: [f32; 3] = [0.021_092_38, 0.071_134_78, 0.688_735_6];
        const POLE: [f32; 3] = [0.3190, 0.7756, 0.9613];
        let level = 1.25 - quality;
        let offset = AMP[0] + AMP[1] + AMP[2];
        for b in buf.iter_mut() {
            let mut sum = 0.0;
            for i in 0..3 {
                let r = rng.next();
                self.pink[i] = POLE[i] * (self.pink[i] - r) + r;
                sum += AMP[i] * self.pink[i];
            }
            let n = (sum * (2.0 / 32767.0) - offset) * (0.35 * level);
            *b = (*b + n) - n * *b;
        }
        for b in buf.iter_mut() {
            let r = rng.next() / 32768.0 * 10_923.0;
            let white = (2.0 * (r + r + r) - 3.0 * 10_922.0) * (1.0 / 32767.0);
            *b += white * (0.001 * level);
        }
    }

    fn ring_modulate(&mut self, buf: &mut [f32], quality: f32) {
        let wet = (1.0 - quality) * 0.20;
        for b in buf {
            let m = *b * (self.ring_phase * std::f32::consts::FRAC_PI_2).sin();
            self.ring_phase += 90.0 / 48_000.0;
            if self.ring_phase > 1.0 {
                self.ring_phase = 0.0;
            }
            *b = *b * (1.0 - wet) + m * wet;
        }
    }
}

/// Sample-and-hold decimation; the hold length depends on signal quality.
fn hold(buf: &mut [f32], v: f32) {
    let len = 256.0 * v.powi(4) - 693.33 * v.powi(3) + 648.0 * v.powi(2) - 250.67 * v + 40.0;
    let len = (len as i32).max(5) as usize;
    for block in buf.chunks_mut(len) {
        let first = block[0];
        block.fill(first);
    }
}

pub struct Babel {
    first: Filter,
    second: Filter,
}

impl Default for Babel {
    fn default() -> Self {
        Self { first: Filter::butterworth4(5200.0 * 0.3), second: Filter::butterworth4(5200.0 * 0.5) }
    }
}

impl Babel {
    pub fn process(&mut self, samples: &mut [i16]) {
        const MAX: f32 = 32767.0;
        let ratio = 48_000.0f32 / 5200.0;
        let mut buf: Vec<f32> = samples
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let carrier = ((i as f32 / ratio) as f64 * 1.4 * PI).cos();
                (s as f64 * carrier) as i16 as f32 / MAX
            })
            .collect();
        self.first.process(&mut buf);
        for b in &mut buf {
            *b = (*b * MAX) as i16 as f32 / MAX;
        }
        self.second.process(&mut buf);
        for (s, b) in samples.iter_mut().zip(&buf) {
            *s = (b * MAX * 6.0) as i16;
        }
    }
}
