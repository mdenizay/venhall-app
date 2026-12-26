//! Tuş vuruşu gibi kısa darbeleri bastırır.
//!
//! Ham girişin yüksek frekans enerjisi 2,5 ms'lik bloklarda izlenir. Öncesine ve
//! sonrasına göre çok yükselip hemen sönen blok darbe sayılır.

use crate::FRAME_SIZE;
use crate::analysis::Features;

const BLOCK: usize = 120;
const PER_FRAME: usize = FRAME_SIZE / BLOCK;
const FRAMES: usize = 6; // çıkış karesinden 2 önce, 3 sonra
const BLOCKS: usize = FRAMES * PER_FRAME;
const CURRENT: usize = 2 * PER_FRAME;
/// Darbe sayılmak için çevresine göre enerji oranı (8,5 dB).
const RATIO: f32 = 7.0;
const ABS_FLOOR: f32 = 2e-7;

pub struct Suppressor {
    high: [f32; BLOCKS],
    full: [f32; BLOCKS],
    detect_lp: [f32; 2],
    split_lp: [f32; 2],
    gain_high: f32,
    gain_low: f32,
}

impl Suppressor {
    pub fn new() -> Self {
        Self {
            high: [0.0; BLOCKS],
            full: [0.0; BLOCKS],
            detect_lp: [0.0; 2],
            split_lp: [0.0; 2],
            gain_high: 1.0,
            gain_low: 1.0,
        }
    }

    /// En yeni ham kareyi kaydeder.
    pub fn push(&mut self, raw: &[f32; FRAME_SIZE]) {
        self.high.copy_within(PER_FRAME.., 0);
        self.full.copy_within(PER_FRAME.., 0);
        for (b, block) in raw.as_chunks::<BLOCK>().0.iter().enumerate() {
            let mut high = 0.0;
            let mut full = 0.0;
            for &s in block {
                // İki kademeli yüksek geçiren (~4 kHz): ünlüler burada zayıftır.
                self.detect_lp[0] += 0.4 * (s - self.detect_lp[0]);
                let first = s - self.detect_lp[0];
                self.detect_lp[1] += 0.4 * (first - self.detect_lp[1]);
                let h = first - self.detect_lp[1];
                high += h * h;
                full += s * s;
            }
            let i = BLOCKS - PER_FRAME + b;
            self.high[i] = high / BLOCK as f32;
            self.full[i] = full / BLOCK as f32;
        }
    }

    /// `frame` (gecikmeli temiz kare) içindeki darbeleri kısar.
    /// Karede darbe bulunduysa `true` döner.
    pub fn apply(&mut self, f: &[Features; 3], frame: &mut [f32; FRAME_SIZE]) -> bool {
        let voiced_now = f[0].voicing > 0.6 && f[0].vad > 0.5;
        let voiced_ahead = f[1..].iter().any(|x| x.voicing > 0.55 && x.vad > 0.4);

        // Bir sonraki karenin ilk bloğu da hesaplanır; kazanç darbeden önce inebilsin.
        let mut gains = [1.0f32; PER_FRAME + 1];
        for (n, g) in gains.iter_mut().enumerate() {
            let j = CURRENT + n;
            let before = median(&self.high[j - 8..j]);
            let after = median(&self.high[j + 5..j + 12]);
            let reference = before.max(after).max(ABS_FLOOR);
            if self.high[j] <= RATIO * reference {
                continue;
            }
            // Patlamalı ünsüz: sessizlikten sonra gelip güçlü ötümlü sese bağlanır.
            let quiet = median(&self.full[j - 8..j]);
            let next = median(&self.full[j + 5..j + 12]);
            if voiced_ahead && next > 8.0 * quiet && next > 0.25 * self.full[j] {
                continue;
            }
            *g = (2.0 * reference / self.high[j]).sqrt().clamp(0.03, 1.0);
        }

        let found = gains[..PER_FRAME].iter().any(|&g| g < 0.6);
        for (n, block) in frame.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
            let high_target = gains[n].min(gains[n + 1]);
            // Ötümlü konuşmada alçak bant korunur.
            let low_target = if voiced_now { 1.0 } else { high_target };
            for s in block {
                self.gain_high += step(self.gain_high, high_target);
                self.gain_low += step(self.gain_low, low_target);
                // ~1,5 kHz bölme; kazançlar 1 iken toplam girişe eşittir.
                self.split_lp[0] += 0.18 * (*s - self.split_lp[0]);
                self.split_lp[1] += 0.18 * (self.split_lp[0] - self.split_lp[1]);
                let low = self.split_lp[1];
                *s = low * self.gain_low + (*s - low) * self.gain_high;
            }
        }
        found
    }
}

/// Hızlı kısılma (~0,7 ms), daha yavaş toparlanma (~5 ms).
fn step(gain: f32, target: f32) -> f32 {
    let coeff = if target < gain { 0.03 } else { 0.004 };
    (target - gain) * coeff
}

fn median(x: &[f32]) -> f32 {
    let mut tmp = [0.0f32; 8];
    let tmp = &mut tmp[..x.len()];
    tmp.copy_from_slice(x);
    tmp.sort_unstable_by(f32::total_cmp);
    tmp[tmp.len() / 2]
}
