//! Oranı akarken değişebilen çok fazlı (polyphase) örnekleme dönüştürücü.

use std::f64::consts::PI;

const PHASES: usize = 256;
const BASE_TAPS: usize = 64;
const KAISER_BETA: f64 = 8.5;

/// Pencereli sinc; ses saati kaymasını düzeltmek için oran her çağrıda ince ayarlanabilir.
pub struct Resampler {
    /// Çıkış örneği başına ilerlenen giriş örneği (nominal).
    step: f64,
    taps: usize,
    /// `(PHASES + 1) * taps` katsayı.
    table: Vec<f32>,
    /// Son `taps - 1` giriş örneği ve yeni gelenler.
    history: Vec<f32>,
    /// `history` içindeki kesirli okuma konumu.
    pos: f64,
    passthrough: bool,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    /// Sabit oran; hızlar eşitse örnekler dokunulmadan geçer.
    pub fn new(from: u32, to: u32) -> Self {
        let mut resampler = Self::adjustable(from, to);
        resampler.passthrough = from == to;
        resampler
    }

    /// Oranı `process` sırasında ayarlanabilen sürüm.
    pub fn adjustable(from: u32, to: u32) -> Self {
        let step = f64::from(from.max(1)) / f64::from(to.max(1));
        // İnceltirken süzgeç uzar, yoksa örtüşme (aliasing) duyulur.
        let taps = ((BASE_TAPS as f64 * step.max(1.0)).ceil() as usize).next_multiple_of(8);
        let cutoff = 0.94 / step.max(1.0);
        let half = taps as f64 / 2.0;
        let norm = bessel_i0(KAISER_BETA);
        let mut table = vec![0.0f32; (PHASES + 1) * taps];
        for (phase, row) in table.chunks_exact_mut(taps).enumerate() {
            let frac = phase as f64 / PHASES as f64;
            let mut sum = 0.0;
            let mut coefs = vec![0.0f64; taps];
            for (i, coef) in coefs.iter_mut().enumerate() {
                let t = i as f64 - (half - 1.0) - frac;
                let sinc = if t.abs() < 1e-9 {
                    cutoff
                } else {
                    (PI * t * cutoff).sin() / (PI * t)
                };
                let x = t / half;
                let window = if x.abs() >= 1.0 {
                    0.0
                } else {
                    bessel_i0(KAISER_BETA * (1.0 - x * x).sqrt()) / norm
                };
                *coef = sinc * window;
                sum += *coef;
            }
            for (out, coef) in row.iter_mut().zip(&coefs) {
                *out = (coef / sum) as f32;
            }
        }
        let mut history = Vec::with_capacity(taps + 16_384);
        history.resize(taps - 1, 0.0);
        Self {
            step,
            taps,
            table,
            history,
            pos: 0.0,
            passthrough: false,
        }
    }

    /// `speed` 1'den büyükse girişi o oranda hızlı tüketir (daha az çıkış üretir).
    pub fn process(&mut self, input: &[f32], speed: f64, out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        let step = self.step * speed;
        let taps = self.taps;
        loop {
            let index = self.pos as usize;
            if index + taps > self.history.len() {
                break;
            }
            let window = &self.history[index..index + taps];
            let phase = (self.pos - index as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let mix = (phase - row as f64) as f32;
            let a = &self.table[row * taps..(row + 1) * taps];
            let b = &self.table[(row + 1) * taps..(row + 2) * taps];
            out.push(dot(window, a, b, mix));
            self.pos += step;
        }
        let used = (self.pos as usize).min(self.history.len());
        self.history.copy_within(used.., 0);
        self.history.truncate(self.history.len() - used);
        self.pos -= used as f64;
    }
}

/// Komşu iki faz satırının aradeğerlenmiş çarpım toplamı; sekizli gruplar vektörleşsin diye.
#[inline]
fn dot(x: &[f32], a: &[f32], b: &[f32], mix: f32) -> f32 {
    let mut lanes_a = [0.0f32; 8];
    let mut lanes_b = [0.0f32; 8];
    for ((x, a), b) in x
        .as_chunks::<8>()
        .0
        .iter()
        .zip(a.as_chunks::<8>().0)
        .zip(b.as_chunks::<8>().0)
    {
        for i in 0..8 {
            lanes_a[i] += x[i] * a[i];
            lanes_b[i] += x[i] * b[i];
        }
    }
    let a: f32 = lanes_a.iter().sum();
    let b: f32 = lanes_b.iter().sum();
    a + (b - a) * mix
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * PI * freq * i as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// Verilen frekanstaki en iyi sinüsü çıkarınca kalan bozulma (dB).
    fn residual_db(x: &[f32], freq: f64, rate: u32) -> f64 {
        let (mut s, mut c) = (0.0, 0.0);
        let w = 2.0 * PI * freq / f64::from(rate);
        for (i, v) in x.iter().enumerate() {
            s += f64::from(*v) * (w * i as f64).sin();
            c += f64::from(*v) * (w * i as f64).cos();
        }
        let n = x.len() as f64 / 2.0;
        let (s, c) = (s / n, c / n);
        let rest: Vec<f32> = x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                (f64::from(*v) - s * (w * i as f64).sin() - c * (w * i as f64).cos()) as f32
            })
            .collect();
        20.0 * (rms(&rest) / rms(x)).log10()
    }

    #[test]
    fn keeps_tones_clean_across_rates() {
        for rate in [8_000, 16_000, 24_000, 44_100, 88_200, 96_000, 192_000] {
            for (from, to) in [(rate, 48_000), (48_000, rate)] {
                let mut resampler = Resampler::new(from, to);
                let mut out = Vec::new();
                // Tam sayıda periyot için 1 sn
                for chunk in sine(1_000.0, from, from as usize * 2).chunks(137) {
                    resampler.process(chunk, 1.0, &mut out);
                }
                let expected = to as usize * 2;
                assert!(
                    out.len().abs_diff(expected) <= 8,
                    "{from}->{to}: {}",
                    out.len()
                );
                let tail = &out[to as usize / 2..to as usize * 3 / 2];
                assert!(
                    (rms(tail) - 0.5 / 2f64.sqrt()).abs() < 0.002,
                    "{from}->{to}"
                );
                let residual = residual_db(tail, 1_000.0, to);
                assert!(residual < -70.0, "{from}->{to}: {residual:.1} dB");
            }
        }
    }

    #[test]
    fn rejects_aliases_when_downsampling() {
        let mut resampler = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        resampler.process(&sine(11_000.0, 48_000, 48_000), 1.0, &mut out);
        let level = 20.0 * (rms(&out[2_000..]) / 0.3535).log10();
        assert!(level < -60.0, "{level:.1} dB");
    }

    #[test]
    fn speed_changes_the_length() {
        let mut resampler = Resampler::adjustable(48_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&sine(440.0, 48_000, 480_000), 1.001, &mut out);
        assert!(out.len().abs_diff(479_520) < 4, "{}", out.len());
    }

    #[test]
    fn equal_rates_pass_untouched() {
        let input = sine(440.0, 48_000, 960);
        let mut out = Vec::new();
        Resampler::new(48_000, 48_000).process(&input, 1.0, &mut out);
        assert_eq!(out, input);
    }
}
