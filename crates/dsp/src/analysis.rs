//! Kare başına öznitelikler: düzey ve periyodiklik (ötümlülük).

use crate::FRAME_SIZE;

const DECIM: usize = 6; // 8 kHz
const HOP: usize = FRAME_SIZE / DECIM;
const WINDOW: usize = 240; // 30 ms
const MIN_LAG: usize = 20; // 400 Hz
const MAX_LAG: usize = 114; // 70 Hz
const LEN: usize = WINDOW + MAX_LAG;

#[derive(Clone, Copy)]
pub struct Features {
    pub vad: f32,
    pub level_db: f32,
    pub voicing: f32,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            vad: 0.0,
            level_db: -120.0,
            voicing: 0.0,
        }
    }
}

pub fn db(rms: f32) -> f32 {
    20.0 * rms.max(1e-6).log10()
}

pub struct Voicing {
    buf: [f32; LEN],
    lp: [f32; 2],
}

impl Voicing {
    pub fn new() -> Self {
        Self {
            buf: [0.0; LEN],
            lp: [0.0; 2],
        }
    }

    /// Normalize özilişkinin tepe değeri (0..1).
    pub fn push(&mut self, frame: &[f32; FRAME_SIZE]) -> f32 {
        self.buf.copy_within(HOP.., 0);
        // Yaklaşık 900 Hz iki kademeli alçak geçiren, sonra seyreltme.
        for (i, &s) in frame.iter().enumerate() {
            self.lp[0] += 0.11 * (s - self.lp[0]);
            self.lp[1] += 0.11 * (self.lp[0] - self.lp[1]);
            if i % DECIM == DECIM - 1 {
                self.buf[LEN - HOP + i / DECIM] = self.lp[1];
            }
        }
        let x = &self.buf[MAX_LAG..];
        let ex: f32 = x.iter().map(|v| v * v).sum();
        if ex < 1e-7 {
            return 0.0;
        }
        let mut best = 0.0f32;
        let mut prev = 1.0f32;
        let mut dipped = false;
        for lag in 1..=MAX_LAG {
            let y = &self.buf[MAX_LAG - lag..LEN - lag];
            let mut xy = 0.0;
            let mut ey = 0.0;
            for (a, b) in x.iter().zip(y) {
                xy += a * b;
                ey += b * b;
            }
            let c = xy / (ex * ey).sqrt().max(1e-9);
            // Sıfır gecikmenin yamacını periyot sanmamak için önce bir çukur beklenir.
            dipped |= c < prev && c < 0.5;
            prev = c;
            if dipped && lag >= MIN_LAG {
                best = best.max(c);
            }
        }
        best.clamp(0.0, 1.0)
    }
}
