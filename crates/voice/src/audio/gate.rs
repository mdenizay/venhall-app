//! Tıkırtısız mikrofon kapısı. Karar süzgecin gecikmesi kadar bekletilir; böylece
//! kapanmadan önce söylenen son hece gider, açılmadan önceki ses gitmez.

use super::{FRAME, Frame};

/// 5 ms
const RAMP: usize = 240;
const MAX_DELAY: usize = 8;

pub struct Gate {
    wanted: bool,
    /// Son karelerdeki istekler; `[0]` en yenisi.
    past: [bool; MAX_DELAY],
    gain: f32,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            wanted: false,
            past: [false; MAX_DELAY],
            gain: 0.0,
        }
    }
}

impl Gate {
    pub fn set(&mut self, open: bool) {
        self.wanted = open;
    }

    /// Mikrofon yeniden açıldığında: süzgeçte kalan eski sesi geçirmemek için kapalı başlar.
    pub fn restart(&mut self) {
        self.past = [false; MAX_DELAY];
        self.gain = 0.0;
    }

    /// Kareyi kapıdan geçirir; bütünüyle sessizse `false` döner.
    pub fn process(&mut self, frame: &mut Frame, delay_frames: usize) -> bool {
        self.past.copy_within(..MAX_DELAY - 1, 1);
        self.past[0] = self.wanted;
        let open = self.past[delay_frames.min(MAX_DELAY - 1)];
        let target = if open { 1.0 } else { 0.0 };
        if self.gain == target {
            if !open {
                frame.fill(0.0);
            }
            return open;
        }
        let step = if open { 1.0 } else { -1.0 } / RAMP as f32;
        for x in frame.iter_mut() {
            self.gain = (self.gain + step).clamp(0.0, 1.0);
            // Yumuşak S eğrisi: köşesiz başlar ve biter.
            *x *= self.gain * self.gain * (3.0 - 2.0 * self.gain);
        }
        const { assert!(RAMP <= FRAME) }
        self.gain = target;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(gate: &mut Gate, delay: usize) -> Frame {
        let mut frame = [0.5; FRAME];
        gate.process(&mut frame, delay);
        frame
    }

    #[test]
    fn opens_and_closes_without_clicks() {
        let mut gate = Gate::default();
        let mut out = vec![];
        for open in [false, true, true, false, false, true] {
            gate.set(open);
            out.extend(step(&mut gate, 0));
        }
        let jump = out
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.005, "{jump}");
        assert!(out[..FRAME].iter().all(|x| *x == 0.0));
        assert_eq!(out[FRAME * 3 - 1], 0.5);
        assert_eq!(out[FRAME * 5 - 1], 0.0);
    }

    #[test]
    fn waits_for_the_filter_delay() {
        let mut gate = Gate::default();
        gate.set(true);
        for _ in 0..3 {
            assert_eq!(step(&mut gate, 3), [0.0; FRAME]);
        }
        assert!(step(&mut gate, 3)[FRAME - 1] > 0.49);
        gate.set(false);
        for _ in 0..3 {
            assert_eq!(step(&mut gate, 3), [0.5; FRAME]);
        }
        step(&mut gate, 3);
        assert_eq!(step(&mut gate, 3), [0.0; FRAME]);
    }
}
