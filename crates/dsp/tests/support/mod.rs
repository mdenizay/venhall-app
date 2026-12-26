//! Testler ve ölçüm için sentetik sinyaller (mikrofon kaydı yok).
#![allow(dead_code)]

use std::f32::consts::PI;

pub const SR: usize = 48_000;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    /// 0..1
    pub fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.unit()
    }
}

/// Fan benzeri durağan gürültü ve hafif şebeke uğultusu.
pub fn noise(len: usize, rms: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut lp = 0.0;
    let mut v: Vec<f32> = (0..len)
        .map(|i| {
            let w = rng.signed();
            lp += 0.05 * (w - lp);
            lp * 3.0 + w * 0.25 + 0.08 * (2.0 * PI * 100.0 * i as f32 / SR as f32).sin()
        })
        .collect();
    let now = (v.iter().map(|x| x * x).sum::<f32>() / len.max(1) as f32).sqrt();
    v.iter_mut().for_each(|x| *x *= rms / now);
    v
}

fn add_stroke(out: &mut [f32], at: usize, peak: f32, stretch: f32, rng: &mut Rng) {
    let tau = rng.range(0.001, 0.004) * stretch * SR as f32;
    let thock_hz = rng.range(120.0, 450.0);
    let thock_tau = rng.range(0.003, 0.008) * stretch * SR as f32;
    let ring_hz = rng.range(2_000.0, 5_500.0);
    let thock = rng.range(0.15, 0.5);
    let mut prev = 0.0;
    let mut burst = vec![0.0; (SR as f32 * 0.03 * stretch) as usize];
    for (i, s) in burst.iter_mut().enumerate() {
        let w = rng.signed();
        let bright = w - 0.6 * prev;
        prev = w;
        let t = i as f32;
        *s = (bright * 0.6 + 0.5 * (2.0 * PI * ring_hz * t / SR as f32).sin()) * (-t / tau).exp()
            + thock * (2.0 * PI * thock_hz * t / SR as f32).sin() * (-t / thock_tau).exp();
    }
    let max = burst.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    for (o, s) in out.iter_mut().skip(at).zip(&burst) {
        *o += s * peak / max;
    }
}

/// Basış ve daha zayıf bırakış sesleri; dönen zamanlar her darbenin başlangıcıdır.
pub fn keystrokes(len: usize, peak: f32, seed: u64) -> (Vec<f32>, Vec<usize>) {
    strokes(len, peak, 1.0, seed)
}

/// `stretch` sönüm süresini uzatır (daha tok, yankılı klavye).
pub fn strokes(len: usize, peak: f32, stretch: f32, seed: u64) -> (Vec<f32>, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let mut out = vec![0.0; len];
    let mut times = Vec::new();
    let mut at = (rng.range(0.1, 0.4) * SR as f32) as usize;
    while at + SR / 5 < len {
        let level = peak * rng.range(0.5, 1.0);
        add_stroke(&mut out, at, level, stretch, &mut rng);
        times.push(at);
        let release = at + (rng.range(0.06, 0.11) * SR as f32) as usize;
        let soft = level * rng.range(0.25, 0.5);
        add_stroke(&mut out, release, soft, stretch, &mut rng);
        times.push(release);
        at += (rng.range(0.14, 0.45) * SR as f32) as usize;
    }
    (out, times)
}

/// Formantlı harmoniklerden ünlü benzeri yapay konuşma.
pub fn vowels(len: usize, amplitude: f32) -> Vec<f32> {
    let formants = [
        [700.0, 1220.0, 2600.0],
        [300.0, 2300.0, 3000.0],
        [500.0, 900.0, 2400.0],
    ];
    let syllable = SR / 4;
    let mut phase = 0.0f32;
    let mut v: Vec<f32> = (0..len)
        .map(|i| {
            let t = i as f32 / SR as f32;
            let f0 = 125.0 + 20.0 * (2.0 * PI * 1.3 * t).sin() + 3.0 * (2.0 * PI * 5.0 * t).sin();
            phase = (phase + f0 / SR as f32).fract();
            let f = formants[(i / syllable) % formants.len()];
            let mut s = 0.0;
            for h in 1..32 {
                let hz = f0 * h as f32;
                let mut g = 0.02;
                for (k, &c) in f.iter().enumerate() {
                    g += (1.0 / (1.0 + ((hz - c) / 90.0).powi(2))) / (k + 1) as f32;
                }
                s += g / (h as f32).sqrt() * (2.0 * PI * h as f32 * phase).sin();
            }
            let env = (PI * (i % syllable) as f32 / syllable as f32)
                .sin()
                .powf(0.3);
            s * env
        })
        .collect();
    let max = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    v.iter_mut().for_each(|x| *x *= amplitude / max);
    v
}
