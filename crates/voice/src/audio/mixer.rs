//! Uzak sesleri kişi başı kazançla karıştırır. Kaynaklar ve karıştırıcı aynı 10 ms
//! ritminde ama farklı fazda çalışır; küçük kuyruk bu titreşimi yutar, fazlası kısılır.

use std::collections::VecDeque;

use super::{FRAME, Frame};

/// Kaynak başına en çok bekleyen kare (60 ms).
const MAX_QUEUE: usize = 6;
/// Kuyrukta sürekli yedek kare varsa bu kadar tık sonra bir kare kısaltılır.
const TRIM_WINDOW: u32 = 200;
const MAX_TRIM_WINDOW: u32 = 6_000;
/// ~ -42 dBFS
const SPEAKING_LEVEL: f32 = 0.008;
const SPEAKING_HANG: u32 = 30;
const FADE: usize = 240;

/// 10 ms'lik karelerin geldiği yer; ses iş parçacığından beklemeden yoklanır.
pub trait FrameSource: Send {
    fn poll_frame(&mut self) -> Option<Frame>;
}

struct Source {
    id: String,
    identity: String,
    input: Box<dyn FrameSource>,
    queue: VecDeque<Frame>,
    gain: f32,
    target: f32,
    playing: bool,
    last: f32,
    spare: usize,
    ticks: u32,
    trim_window: u32,
    speaking: u32,
}

#[derive(Default)]
pub struct Mixer {
    sources: Vec<Source>,
    pub underruns: u64,
    pub trims: u64,
}

impl Mixer {
    /// Aynı kimlikli kaynak varsa yerine geçer.
    pub fn add(&mut self, id: String, identity: String, gain: f32, input: Box<dyn FrameSource>) {
        self.remove(&id);
        self.sources.push(Source {
            id,
            identity,
            input,
            queue: VecDeque::with_capacity(MAX_QUEUE + 2),
            gain,
            target: gain,
            playing: false,
            last: 0.0,
            spare: usize::MAX,
            ticks: 0,
            trim_window: TRIM_WINDOW,
            speaking: 0,
        });
    }

    pub fn remove(&mut self, id: &str) {
        self.sources.retain(|source| source.id != id);
    }

    pub fn clear(&mut self) {
        self.sources.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    pub fn set_gain(&mut self, identity: &str, gain: f32) {
        for source in self.sources.iter_mut().filter(|s| s.identity == identity) {
            source.target = gain;
        }
    }

    pub fn speaking(&self) -> impl Iterator<Item = &str> {
        self.sources
            .iter()
            .filter(|source| source.speaking > 0)
            .map(|source| source.identity.as_str())
    }

    /// Bir kareyi `out` üzerine ekler.
    pub fn mix(&mut self, out: &mut Frame) {
        for source in &mut self.sources {
            if source.pull() {
                self.trims += 1;
            }
            let was_playing = source.playing;
            source.add_to(out);
            if was_playing && !source.playing {
                self.underruns += 1;
            }
        }
    }
}

impl Source {
    /// Gelenleri kuyruğa alır; gecikme birikmişse bir kare kısaltır (`true`).
    fn pull(&mut self) -> bool {
        while let Some(frame) = self.input.poll_frame() {
            if self.queue.len() >= MAX_QUEUE {
                self.queue.pop_front();
            }
            self.queue.push_back(frame);
        }
        self.spare = self.spare.min(self.queue.len().saturating_sub(1));
        self.ticks += 1;
        if self.ticks < self.trim_window {
            return false;
        }
        let trim = self.spare >= 1 && self.queue.len() >= 2;
        self.ticks = 0;
        self.spare = usize::MAX;
        if trim {
            let old = self.queue.pop_front().unwrap_or([0.0; FRAME]);
            if let Some(next) = self.queue.front_mut() {
                crossfade(&old, next);
            }
        }
        trim
    }

    fn add_to(&mut self, out: &mut Frame) {
        let Some(mut frame) = self.queue.pop_front() else {
            if self.playing {
                // Kaynak kesildi: son değerden sıfıra in, tıkırdama.
                for (i, x) in out.iter_mut().take(FADE).enumerate() {
                    *x += self.last * (1.0 - (i + 1) as f32 / FADE as f32);
                }
                self.playing = false;
                self.trim_window = (self.trim_window * 2).min(MAX_TRIM_WINDOW);
            }
            self.speaking = self.speaking.saturating_sub(1);
            return;
        };
        if !self.playing {
            for (i, x) in frame.iter_mut().take(FADE).enumerate() {
                *x *= (i + 1) as f32 / FADE as f32;
            }
            self.playing = true;
        }
        let energy = frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32;
        self.speaking = if energy.sqrt() > SPEAKING_LEVEL {
            SPEAKING_HANG
        } else {
            self.speaking.saturating_sub(1)
        };
        let step = (self.target - self.gain) / FRAME as f32;
        if energy > 0.0 && (self.gain > 0.0 || self.target > 0.0) {
            for (i, (x, sample)) in out.iter_mut().zip(&frame).enumerate() {
                *x += sample * (self.gain + step * (i + 1) as f32);
            }
        }
        self.gain = self.target;
        self.last = frame[FRAME - 1] * self.gain;
    }
}

/// `next`, `old`dan başlayıp kendine döner; ikisinden tek kare kalır.
pub fn crossfade(old: &Frame, next: &mut Frame) {
    for (i, (x, old)) in next.iter_mut().zip(old).enumerate() {
        let t = (i + 1) as f32 / FRAME as f32;
        *x = old * (1.0 - t) + *x * t;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;

    impl FrameSource for Receiver<Frame> {
        fn poll_frame(&mut self) -> Option<Frame> {
            self.try_recv().ok()
        }
    }

    fn mixer(ids: &[(&str, f32)]) -> (Mixer, Vec<Sender<Frame>>) {
        let mut mixer = Mixer::default();
        let senders = ids
            .iter()
            .map(|(id, gain)| {
                let (tx, rx) = channel();
                mixer.add(id.to_string(), id.to_string(), *gain, Box::new(rx));
                tx
            })
            .collect();
        (mixer, senders)
    }

    fn tick(mixer: &mut Mixer) -> Frame {
        let mut out = [0.0; FRAME];
        mixer.mix(&mut out);
        out
    }

    #[test]
    fn sums_with_gains_and_ramps_changes() {
        let (mut mixer, tx) = mixer(&[("a", 1.0), ("b", 2.0)]);
        for _ in 0..4 {
            tx[0].send([0.1; FRAME]).unwrap();
            tx[1].send([0.1; FRAME]).unwrap();
        }
        assert!(tick(&mut mixer)[0] < 0.01, "ilk kare yumuşak girer");
        assert!((tick(&mut mixer)[10] - 0.3).abs() < 1e-6);
        mixer.set_gain("b", 0.0);
        let ramp = tick(&mut mixer);
        assert!((ramp[0] - 0.3).abs() < 0.001 && (ramp[FRAME - 1] - 0.1).abs() < 1e-6);
        assert!(ramp.windows(2).all(|w| (w[1] - w[0]).abs() < 0.001));
        assert!((tick(&mut mixer)[0] - 0.1).abs() < 1e-6);
        assert_eq!(mixer.speaking().collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn a_missing_frame_fades_instead_of_clicking() {
        let (mut mixer, tx) = mixer(&[("a", 1.0)]);
        tx[0].send([0.5; FRAME]).unwrap();
        let mut out = tick(&mut mixer).to_vec();
        out.extend(tick(&mut mixer));
        tx[0].send([0.5; FRAME]).unwrap();
        out.extend(tick(&mut mixer));
        assert!(out.windows(2).all(|w| (w[1] - w[0]).abs() < 0.01));
        assert_eq!(mixer.underruns, 1);
    }

    #[test]
    fn piled_up_latency_is_trimmed() {
        let (mut mixer, tx) = mixer(&[("a", 1.0)]);
        for _ in 0..40 {
            tx[0].send([0.1; FRAME]).unwrap();
        }
        tick(&mut mixer);
        assert!(mixer.sources[0].queue.len() < MAX_QUEUE);
        for _ in 0..TRIM_WINDOW * 8 {
            tx[0].send([0.1; FRAME]).unwrap();
            tick(&mut mixer);
        }
        assert_eq!(mixer.sources[0].queue.len(), 0, "yedek kare kalmadı");
        assert_eq!(mixer.underruns, 0);
    }

    #[test]
    fn replacing_and_removing_sources() {
        let (mut mixer, tx) = mixer(&[("a", 1.0)]);
        let (tx2, rx2) = channel();
        mixer.add("a".into(), "a".into(), 1.0, Box::new(rx2));
        assert!(tx[0].send([0.1; FRAME]).is_err(), "eski kaynak bırakıldı");
        tx2.send([0.1; FRAME]).unwrap();
        assert!(tick(&mut mixer)[FRAME - 1] > 0.09);
        mixer.remove("a");
        assert!(mixer.is_empty());
    }
}
