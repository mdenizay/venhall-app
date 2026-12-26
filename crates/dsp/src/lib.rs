//! Venhall mikrofon filtresi: 48 kHz mono, 480 örneklik (10 ms) kareler, [-1, 1] aralığı.

mod analysis;
mod gain;
mod gate;
mod transient;

pub use gain::AutoGain;

use nnnoiseless::DenoiseState;

pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SIZE: usize = 480;
pub const DEFAULT_SENSITIVITY: f32 = 0.5;

const I16_SCALE: f32 = 32_768.0;
/// Güçlü modun RNNoise üstüne eklediği ön bakış (kare).
const LOOKAHEAD: usize = 2;
/// Mod değişiminde geçiş uzunluğu (örnek).
const SWITCH_FADE: usize = 240;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Off,
    #[default]
    Standard,
    Strong,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameInfo {
    /// RNNoise konuşma olasılığı, 0..1 (Off modunda 0).
    pub vad: f32,
    /// Giriş karesinin RMS değeri, doğrusal 0..1.
    pub level: f32,
    /// Kapı açık mı (yalnızca Strong kapatır).
    pub open: bool,
}

pub struct Processor {
    mode: Mode,
    sensitivity: f32,
    denoiser: Box<DenoiseState<'static>>,
    /// Gürültüsü alınmış son üç kare, en eskisi başta.
    clean: [[f32; FRAME_SIZE]; LOOKAHEAD + 1],
    features: [analysis::Features; LOOKAHEAD + 1],
    voicing: analysis::Voicing,
    transient: transient::Suppressor,
    gate: gate::Gate,
    light: gate::LightExpander,
    last_out: f32,
    switched: bool,
}

impl Default for Processor {
    fn default() -> Self {
        Self::new()
    }
}

impl Processor {
    /// Ayırma yapar; ses iş parçacığının dışında çağırın.
    pub fn new() -> Self {
        let mut p = Self {
            mode: Mode::default(),
            sensitivity: DEFAULT_SENSITIVITY,
            denoiser: DenoiseState::new(),
            clean: [[0.0; FRAME_SIZE]; LOOKAHEAD + 1],
            features: Default::default(),
            voicing: analysis::Voicing::new(),
            transient: transient::Suppressor::new(),
            gate: gate::Gate::new(),
            light: gate::LightExpander::new(),
            last_out: 0.0,
            switched: false,
        };
        p.warm_up();
        p.reset();
        p
    }

    /// FFT ara bellekleri iş parçacığına özeldir ve ilk kullanımda ayrılır.
    /// `process` başka bir iş parçacığında çalışacaksa orada bir kez çağırın.
    pub fn warm_up(&mut self) {
        let mut input = [0.0; FRAME_SIZE];
        for (i, s) in input.iter_mut().enumerate() {
            *s = ((i * 7919 % 1009) as f32 - 504.0) * 8.0;
        }
        let mut out = [0.0; FRAME_SIZE];
        let mut scratch = DenoiseState::new();
        for _ in 0..3 {
            scratch.process_frame(&mut out, &input);
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Gerçek zamanlı güvenli; geçiş ilk karede yumuşatılır.
    pub fn set_mode(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        if self.mode == Mode::Off {
            // Off sırasında güncellenmeyen tamponlar bayattır.
            self.clear_buffers();
        }
        self.mode = mode;
        self.switched = true;
    }

    pub fn sensitivity(&self) -> f32 {
        self.sensitivity
    }

    /// 0 = en sıkı kapı, 1 = en kolay açılan kapı. Geçersiz değer yok sayılır.
    pub fn set_sensitivity(&mut self, value: f32) {
        if value.is_finite() {
            self.sensitivity = value.clamp(0.0, 1.0);
        }
    }

    /// Modun eklediği gecikme (örnek).
    pub fn latency_samples(&self) -> usize {
        match self.mode {
            Mode::Off => 0,
            Mode::Standard => FRAME_SIZE,
            Mode::Strong => FRAME_SIZE * (1 + LOOKAHEAD),
        }
    }

    /// Tüm durumu sıfırlar (mod ve hassasiyet kalır). Ayırma yapar.
    pub fn reset(&mut self) {
        self.denoiser = DenoiseState::new();
        self.clear_buffers();
        self.last_out = 0.0;
        self.switched = false;
    }

    fn clear_buffers(&mut self) {
        self.clean = [[0.0; FRAME_SIZE]; LOOKAHEAD + 1];
        self.features = Default::default();
        self.voicing = analysis::Voicing::new();
        self.transient = transient::Suppressor::new();
        self.gate = gate::Gate::new();
        self.light = gate::LightExpander::new();
    }

    pub fn process(&mut self, frame: &mut [f32; FRAME_SIZE]) -> FrameInfo {
        let level = rms(frame);
        let mut info = FrameInfo {
            vad: 0.0,
            level,
            open: true,
        };

        if self.mode != Mode::Off {
            let mut input = [0.0; FRAME_SIZE];
            for (d, &s) in input.iter_mut().zip(frame.iter()) {
                *d = sanitize(s);
            }
            self.transient.push(&input);

            let mut scaled = [0.0; FRAME_SIZE];
            for (d, &s) in scaled.iter_mut().zip(&input) {
                *d = s * I16_SCALE;
            }
            let mut denoised = [0.0; FRAME_SIZE];
            let vad = sanitize(self.denoiser.process_frame(&mut denoised, &scaled));
            for s in &mut denoised {
                *s = sanitize(*s / I16_SCALE);
            }
            info.vad = vad;

            self.clean.rotate_left(1);
            self.clean[LOOKAHEAD] = denoised;
            self.features.rotate_left(1);
            self.features[LOOKAHEAD] = analysis::Features {
                vad,
                level_db: analysis::db(rms(&denoised)),
                voicing: self.voicing.push(&denoised),
            };

            match self.mode {
                Mode::Standard => {
                    *frame = self.clean[LOOKAHEAD];
                    self.light.apply(vad, frame);
                }
                _ => {
                    *frame = self.clean[0];
                    let onset = self.transient.apply(&self.features, frame);
                    info.open = self
                        .gate
                        .apply(&self.features, onset, self.sensitivity, frame);
                }
            }
            for s in frame.iter_mut() {
                *s = s.clamp(-1.0, 1.0);
            }
        }

        if self.switched {
            self.switched = false;
            let from = self.last_out;
            for (i, s) in frame.iter_mut().take(SWITCH_FADE).enumerate() {
                let w = i as f32 / SWITCH_FADE as f32;
                *s = from + (sanitize(*s) - from) * w;
            }
        }
        self.last_out = sanitize(frame[FRAME_SIZE - 1]);
        info
    }
}

fn sanitize(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-4.0, 4.0)
    } else {
        0.0
    }
}

fn rms(x: &[f32]) -> f32 {
    let sum: f32 = x.iter().map(|&s| sanitize(s) * sanitize(s)).sum();
    (sum / x.len() as f32).sqrt()
}
