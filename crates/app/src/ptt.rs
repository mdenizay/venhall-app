//! Bas-konuş: tuş bırakıldıktan kısa süre sonra kapanır ki sözcük sonları kesilmesin.

use std::time::Duration;

pub const RELEASE_DELAY: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Ptt {
    open: bool,
    generation: u64,
}

impl Ptt {
    pub fn open(&self) -> bool {
        self.open
    }

    /// Kapalıyken basıldıysa `true`: mikrofon açılmalı.
    pub fn press(&mut self) -> bool {
        self.generation += 1;
        !std::mem::replace(&mut self.open, true)
    }

    /// Bekleme sonunda `expire`'a verilecek anahtar.
    pub fn release(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// Arada yeniden basılmadıysa kapanır ve `true` döner.
    pub fn expire(&mut self, generation: u64) -> bool {
        let close = self.open && generation == self.generation;
        if close {
            self.open = false;
        }
        close
    }

    pub fn reset(&mut self) {
        self.generation += 1;
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressing_again_cancels_the_pending_release() {
        let mut p = Ptt::default();
        assert!(p.press());
        let first = p.release();
        assert!(!p.press(), "zaten açık");
        assert!(!p.expire(first));
        assert!(p.open());
        let second = p.release();
        assert!(p.expire(second));
        assert!(!p.open());
    }
}
