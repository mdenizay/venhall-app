//! Süzgeç sonrası otomatik kazanç. Tarayıcının ve WebRTC'nin kazancı süzgeçten önce durur,
//! +15 dB dolayında başlar ve tuş seslerini süzgeci aşacak kadar yükseltir. Bu, düzeyi yalnızca
//! süren konuşmadan öğrenir ve yalnızca konuşmaya uygular.

use crate::{FRAME_SIZE, FrameInfo, Mode};

/// Hedef konuşma düzeyi (dBFS RMS).
const TARGET: f32 = -18.0;
const MAX_GAIN: f32 = 18.0;
/// Konuşma sayılan olasılık.
const SPEECH_VAD: f32 = 0.8;
/// Süzgeç kapalıyken olasılık yok; bu düzeyin üstü konuşma sayılır.
const PLAIN_SPEECH: f32 = 0.006;
/// Düzey öğrenilmeden önce kesintisiz geçen konuşma karesi; tuş sesi bu kadar sürmez.
const SUSTAINED: u32 = 10;
/// Kazanç değişmeden önce dinlenen konuşma karesi (0,5 s).
const LISTEN: u32 = 50;
/// Düzey ortalamasının uzunluğu (kare).
const MEMORY: u32 = 200;
/// Kare başına en çok değişim (dB).
const RISE: f32 = 0.06;
const FALL: f32 = 0.3;
/// Kazancın uygulanması için art arda gereken konuşma karesi. Olasılık Güçlü modda çıkıştan
/// iki kare önde olduğundan sözcük başına geç kalması bundan kısadır. Tok tuşlar 7 kareye kadar
/// konuşma sanılabiliyor.
const CONFIRM: u32 = 8;
/// Tepesinin bu kadar altına inen (10 dB) ses sönen bir vuruştur; sayım baştan başlar.
const DECAY: f32 = 0.1;
/// Konuşma bitince kazancın sürdüğü kare; sözcük sonundaki ünsüzler kısılmasın.
const HOLD: u32 = 15;
const HOLD_VAD: f32 = 0.5;
/// Kazancın kare başına geri çekilme payı (100 ms'de biter).
const RELEASE: f32 = 0.1;
/// Bunun üstü yumuşak sıkıştırılır.
const KNEE: f32 = 0.7;

/// `Processor::process` çıktısına uygulanır; ayırma yapmaz. Kapalı başlar.
#[derive(Default)]
pub struct AutoGain {
    enabled: bool,
    run: u32,
    heard: u32,
    power: f32,
    gain_db: f32,
    /// Art arda gelen, sönmeyen konuşma karesi ve bu dizinin tepe gücü.
    steady: u32,
    peak: f32,
    hold: u32,
    /// `gain_db`'nin uygulanan payı, 0..1.
    share: f32,
    applied_db: f32,
}

impl AutoGain {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    /// Kapanış yumuşaktır; öğrenilen düzey unutulur.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.enabled);
    }

    /// `info` ve `mode`, bu kareyi üreten `Processor`'dan gelir.
    pub fn process(&mut self, frame: &mut [f32; FRAME_SIZE], info: &FrameInfo, mode: Mode) {
        let before = self.applied_db;
        if self.enabled {
            let speech = match mode {
                Mode::Off => info.level > PLAIN_SPEECH,
                _ => info.open && info.vad > SPEECH_VAD,
            };
            self.run = if speech {
                self.run.saturating_add(1)
            } else {
                0
            };
            let power = frame.iter().map(|x| x * x).sum::<f32>() / FRAME_SIZE as f32;
            self.confirm(speech, power);
            if self.run > SUSTAINED && power.is_finite() {
                self.learn(power);
            }
        }
        self.follow(info, mode);
        self.applied_db = self.gain_db * self.share;
        if !self.enabled && self.share == 0.0 {
            self.reset();
        }

        if before == 0.0 && self.applied_db == 0.0 {
            return;
        }
        let from = linear(before);
        let step = (linear(self.applied_db) - from) / FRAME_SIZE as f32;
        for (i, x) in frame.iter_mut().enumerate() {
            *x = soften(*x * (from + step * (i + 1) as f32));
        }
    }

    fn confirm(&mut self, speech: bool, power: f32) {
        self.peak = if self.steady == 0 {
            power
        } else {
            self.peak.max(power)
        };
        if speech && power >= self.peak * DECAY {
            self.steady = self.steady.saturating_add(1);
        } else {
            self.steady = 0;
        }
    }

    fn learn(&mut self, power: f32) {
        self.heard = (self.heard + 1).min(MEMORY);
        self.power += (power - self.power) / self.heard as f32;
        if self.heard >= LISTEN {
            let level = 10.0 * self.power.max(1e-9).log10();
            let wanted = (TARGET - level).clamp(0.0, MAX_GAIN);
            self.gain_db += (wanted - self.gain_db).clamp(-FALL, RISE);
        }
    }

    fn follow(&mut self, info: &FrameInfo, mode: Mode) {
        if self.steady >= CONFIRM {
            self.hold = HOLD;
        } else if !info.open || info.vad < HOLD_VAD {
            self.hold = self.hold.saturating_sub(1);
        }
        // Süzgeç kapalıyken tuş ayırt edilemez; kazanç dalgalanmasın diye sabit kalır.
        let apply = self.enabled && (mode == Mode::Off || self.hold > 0);
        self.share = if apply {
            1.0
        } else {
            (self.share - RELEASE).max(0.0)
        };
    }
}

fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn soften(x: f32) -> f32 {
    let size = x.abs();
    if size <= KNEE {
        return x;
    }
    let room = 1.0 - KNEE;
    (KNEE + room * ((size - KNEE) / room).tanh()).copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEECH: FrameInfo = FrameInfo {
        vad: 0.95,
        level: 0.02,
        open: true,
    };
    const KEYS: FrameInfo = FrameInfo {
        vad: 0.3,
        level: 0.02,
        open: true,
    };

    fn run(gain: &mut AutoGain, level: f32, frames: usize, info: FrameInfo) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..frames {
            let mut frame = [level; FRAME_SIZE];
            gain.process(&mut frame, &info, Mode::Strong);
            out.extend(frame);
        }
        out
    }

    fn last(x: &[f32]) -> f32 {
        x[x.len() - 1]
    }

    #[test]
    fn only_sustained_speech_raises_the_gain() {
        let mut gain = AutoGain::new(true);
        for _ in 0..200 {
            let out = run(&mut gain, 0.02, SUSTAINED as usize, SPEECH);
            assert_eq!(last(&out), 0.02);
            assert_eq!(last(&run(&mut gain, 0.02, 1, KEYS)), 0.02);
        }
        assert!(last(&run(&mut gain, 0.02, 600, SPEECH)) > 0.1);
        assert!(last(&run(&mut gain, 1.0, 1, SPEECH)) <= 1.0);
        // Yüksek konuşana dokunulmaz.
        assert!(last(&run(&mut gain, 0.2, 600, SPEECH)) < 0.21);
    }

    #[test]
    fn only_speech_is_boosted() {
        let mut gain = AutoGain::new(true);
        run(&mut gain, 0.02, 600, SPEECH);
        let after = run(&mut gain, 0.02, 40, KEYS);
        // Sözcük sonu korunur, sonra kazanç çekilir.
        assert!(after[FRAME_SIZE * (HOLD as usize - 2)] > 0.1);
        assert_eq!(last(&after), 0.02);
        // Kısa yanlış alarm yükseltilmez; konuşma öğrenilmiş kazançla döner.
        let blip = run(&mut gain, 0.02, CONFIRM as usize - 1, SPEECH);
        assert_eq!(last(&blip), 0.02);
        assert!(last(&run(&mut gain, 0.02, 1, SPEECH)) > 0.1);
    }

    #[test]
    fn decaying_strokes_are_not_boosted() {
        let mut gain = AutoGain::new(true);
        run(&mut gain, 0.02, 600, SPEECH);
        run(&mut gain, 0.02, 40, KEYS);
        // Olasılık yanılsa bile sönen vuruş dizisi konuşma sayılmaz.
        for i in 0..60 {
            let level = 0.05 * 0.6f32.powi(i % 6);
            assert_eq!(last(&run(&mut gain, level, 1, SPEECH)), level);
        }
    }

    #[test]
    fn disabling_is_click_free_and_exact() {
        let mut gain = AutoGain::new(true);
        run(&mut gain, 0.02, 600, SPEECH);
        gain.set_enabled(false);
        let out = run(&mut gain, 0.02, 20, SPEECH);
        let step = out
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(step < 0.001, "{step}");
        assert_eq!(last(&out), 0.02);
    }
}
