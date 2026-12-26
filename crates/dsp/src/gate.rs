//! Konuşma kapısı (Strong) ve hafif genişletici (Standard).

use crate::FRAME_SIZE;
use crate::analysis::Features;

/// Kapalıyken kalan kazanç (-70 dB).
const FLOOR_GAIN: f32 = 0.000_316;
const HOLD_FRAMES: u32 = 25;
const ATTACK_SAMPLES: f32 = 240.0; // 5 ms
/// Örnek başına çarpan: 150 ms'de yaklaşık -60 dB.
const RELEASE: f32 = 0.999_04;

pub struct Gate {
    hold: u32,
    gain: f32,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            hold: 0,
            gain: FLOOR_GAIN,
        }
    }

    /// `f[0]` çıkış karesi, `f[1..]` ön bakış.
    pub fn apply(
        &mut self,
        f: &[Features; 3],
        transient: bool,
        sensitivity: f32,
        frame: &mut [f32; FRAME_SIZE],
    ) -> bool {
        let open_p = 0.85 - 0.5 * sensitivity;
        let close_p = open_p * 0.45;
        let floor_db = -40.0 - 25.0 * sensitivity;

        let speech = |x: &Features| x.vad > open_p && x.level_db > floor_db;
        let voiced = |x: &Features| speech(x) && x.voicing > 0.55;
        let voiced_run = (voiced(&f[0]) && voiced(&f[1])) || (voiced(&f[1]) && voiced(&f[2]));
        // Ötümsüz başlangıç (s, ş, f): VAD geç uyanır; sönmeden süren ses yeterlidir.
        // Tuş vuruşu 30 ms boyunca bu düzeyde kalmaz.
        let loudest = f.iter().fold(-120.0f32, |m, x| m.max(x.level_db));
        let sustained = !transient
            && f.iter()
                .all(|x| x.level_db > floor_db + 4.0 && x.level_db > loudest - 12.0);

        if voiced_run || sustained {
            self.hold = HOLD_FRAMES;
        } else if self.hold > 0 {
            let still = !transient
                && f.iter()
                    .any(|x| x.vad > close_p && x.level_db > floor_db - 8.0);
            if still {
                self.hold = HOLD_FRAMES;
            } else {
                self.hold -= 1;
            }
        }

        let open = self.hold > 0;
        for s in frame.iter_mut() {
            self.gain = if open {
                (self.gain + 1.0 / ATTACK_SAMPLES).min(1.0)
            } else {
                (self.gain * RELEASE).max(FLOOR_GAIN)
            };
            *s *= self.gain;
        }
        open
    }
}

/// Uzun süre konuşma yoksa artık gürültüyü yaklaşık 9 dB kısar.
pub struct LightExpander {
    quiet: u32,
    gain: f32,
}

impl LightExpander {
    pub fn new() -> Self {
        Self {
            quiet: 0,
            gain: 1.0,
        }
    }

    pub fn apply(&mut self, vad: f32, frame: &mut [f32; FRAME_SIZE]) {
        self.quiet = if vad < 0.15 {
            self.quiet.saturating_add(1)
        } else {
            0
        };
        let target = if self.quiet > 30 { 0.35 } else { 1.0 };
        for s in frame.iter_mut() {
            let coeff = if target > self.gain { 0.01 } else { 0.000_2 };
            self.gain += (target - self.gain) * coeff;
            *s *= self.gain;
        }
    }
}
