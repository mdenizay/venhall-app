//! 1 ms ileri bakan yumuşak sınırlayıcı: çok kişi aynı anda konuşunca bozulma olmaz.

use super::{FRAME, Frame};

const BLOCK: usize = 48;
/// Yaklaşık -0,4 dBFS.
const CEILING: f32 = 0.955;
/// Blok başına toparlanma: ~100 ms zaman sabiti.
const RELEASE: f32 = 0.01;

pub struct Limiter {
    /// Bir blok geciken örnekler ve onların istediği en yüksek kazanç.
    held: [f32; BLOCK],
    held_gain: f32,
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            held: [0.0; BLOCK],
            held_gain: 1.0,
            gain: 1.0,
        }
    }
}

impl Limiter {
    pub fn process(&mut self, frame: &mut Frame) {
        const { assert!(FRAME.is_multiple_of(BLOCK)) }
        for block in frame.as_chunks_mut::<BLOCK>().0 {
            let peak = block.iter().fold(0.0f32, |p, x| p.max(x.abs()));
            let wanted = if peak > CEILING { CEILING / peak } else { 1.0 };
            // Blok sonundaki kazanç hem bu bloğa hem bir sonrakine yetmeli.
            let released = self.gain + (1.0 - self.gain) * RELEASE;
            let end = released.min(self.held_gain).min(wanted);
            let step = (end - self.gain) / BLOCK as f32;
            for (i, (x, held)) in block.iter_mut().zip(&mut self.held).enumerate() {
                let gain = self.gain + step * (i + 1) as f32;
                let out = (*held * gain).clamp(-1.0, 1.0);
                *held = *x;
                *x = out;
            }
            self.gain = end;
            self.held_gain = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amplitude: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (i as f32 * 0.07).sin() * amplitude)
            .collect()
    }

    fn run(limiter: &mut Limiter, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for chunk in input.as_chunks::<FRAME>().0 {
            let mut frame: Frame = *chunk;
            limiter.process(&mut frame);
            out.extend_from_slice(&frame);
        }
        out
    }

    #[test]
    fn quiet_signal_is_only_delayed() {
        let input = tone(0.8, FRAME * 10);
        let out = run(&mut Limiter::default(), &input);
        assert_eq!(out[BLOCK..], input[..input.len() - BLOCK]);
    }

    #[test]
    fn loud_signal_stays_under_the_ceiling_and_recovers() {
        let mut limiter = Limiter::default();
        let mut input = tone(0.3, FRAME * 125);
        let loud = &mut input[FRAME * 5..FRAME * 25];
        let len = loud.len();
        for (i, x) in loud.iter_mut().enumerate() {
            // 5 ms'de yükselir, 5 ms'de alçalır.
            let edge = (i.min(len - i) as f32 / 240.0).min(1.0);
            *x *= 1.0 + 12.0 * edge;
        }
        let out = run(&mut limiter, &input);
        assert!(out.iter().all(|x| x.abs() <= CEILING + 1e-4));
        assert!(limiter.gain > 0.98);
        // Kazanç sıçramaz: en büyük adım sinüsün kendi eğiminden pek büyük değil.
        let jump = out
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.12, "{jump}");
    }
}
