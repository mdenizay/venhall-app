//! Aygıt geri çağrıları ile ses iş parçacığı arasındaki kilitsiz halkalar.
//! `InputSink` ve `OutputTap` gerçek zamanlı tarafta çalışır: kilit, bellek ayırma, günlük yok.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    thread::Thread,
};

use rtrb::{Consumer, Producer, RingBuffer};

use super::{FRAME, Frame, mixer::crossfade, resample::Resampler};

/// Aygıt tarafının sayaçları.
#[derive(Default)]
pub struct LineStats {
    /// Son geri çağrının kare sayısı.
    pub callback: AtomicU32,
    /// Aygıtın bildirdiği donanım gecikmesi (µs).
    pub latency_us: AtomicU32,
    /// Girişte sığmayan, çıkışta eksik kalan örnekler.
    pub lost: AtomicU64,
    pub gaps: AtomicU32,
}

/// Halka uzunluğu: 250 ms.
fn ring(rate: u32) -> (Producer<f32>, Consumer<f32>) {
    RingBuffer::new(rate as usize / 4)
}

// ---- giriş ----

/// Giriş geri çağrısının ucu.
pub struct InputSink {
    ring: Producer<f32>,
    stats: Arc<LineStats>,
    wake: Thread,
}

/// Giriş halkasının ses iş parçacığındaki ucu; 48 kHz örnek verir.
pub struct InputLine {
    ring: Consumer<f32>,
    pub stats: Arc<LineStats>,
    resampler: Resampler,
    scratch: Vec<f32>,
    /// 48 kHz'e çevrilmiş, kareye tamamlanmayı bekleyenler.
    ready: Vec<f32>,
}

pub fn input_line(rate: u32, wake: Thread) -> (InputSink, InputLine) {
    let (producer, consumer) = ring(rate);
    let stats = Arc::new(LineStats::default());
    let sink = InputSink {
        ring: producer,
        stats: stats.clone(),
        wake,
    };
    let line = InputLine {
        scratch: Vec::with_capacity(rate as usize / 4),
        ready: Vec::with_capacity(48_000 / 2),
        resampler: Resampler::new(rate, 48_000),
        ring: consumer,
        stats,
    };
    (sink, line)
}

impl InputSink {
    /// Tek kanala indirilmiş örnekleri yazar; yer yoksa sayar ve atar.
    pub fn push(&mut self, samples: impl ExactSizeIterator<Item = f32>, latency_us: u32) {
        let len = samples.len();
        self.stats.callback.store(len as u32, Relaxed);
        self.stats.latency_us.store(latency_us, Relaxed);
        let room = self.ring.slots().min(len);
        if let Ok(chunk) = self.ring.write_chunk_uninit(room) {
            chunk.fill_from_iter(samples);
        }
        if room < len {
            self.stats.lost.fetch_add((len - room) as u64, Relaxed);
        }
        self.wake.unpark();
    }
}

impl InputLine {
    /// İş parçacığı bir süre takılırsa en çok bu kadar eski ses tutulur (60 ms).
    const MAX_BACKLOG: usize = FRAME * 6;

    /// Halkayı boşaltıp 48 kHz'e çevirir.
    pub fn fill(&mut self) {
        let available = self.ring.slots();
        if available == 0 {
            return;
        }
        if let Ok(chunk) = self.ring.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            self.scratch.clear();
            self.scratch.extend_from_slice(a);
            self.scratch.extend_from_slice(b);
            chunk.commit_all();
        }
        self.resampler.process(&self.scratch, 1.0, &mut self.ready);
        if self.ready.len() > Self::MAX_BACKLOG {
            let extra = (self.ready.len() - Self::MAX_BACKLOG).next_multiple_of(FRAME);
            self.ready.drain(..extra.min(self.ready.len()));
            self.stats.lost.fetch_add(extra as u64, Relaxed);
        }
    }

    pub fn next_frame(&mut self) -> Option<Frame> {
        let frame = self.ready.get(..FRAME)?.try_into().ok()?;
        self.ready.drain(..FRAME);
        Some(frame)
    }

    /// Yankı gidericiye verilecek giriş gecikmesi.
    pub fn delay_ms(&self) -> f32 {
        self.stats.latency_us.load(Relaxed) as f32 / 1000.0
    }
}

// ---- çıkış ----

/// Çıkış geri çağrısının ucu.
pub struct OutputTap {
    ring: Consumer<f32>,
    stats: Arc<LineStats>,
    gain: f32,
    last: f32,
    fade: f32,
}

/// Çıkış halkasının ses iş parçacığındaki ucu; kayan aygıt saatini oranı ince ayarlayarak izler.
pub struct OutputLine {
    ring: Producer<f32>,
    pub stats: Arc<LineStats>,
    rate: f32,
    resampler: Resampler,
    scratch: Vec<f32>,
    /// Yazmadan önceki doluluğun yumuşatılmış hâli (örnek).
    level: f32,
    margin_ms: f32,
    gaps: u32,
    primed: bool,
    skipped: Option<Frame>,
    calm: u32,
}

pub fn output_line(rate: u32) -> (OutputLine, OutputTap) {
    let (producer, consumer) = ring(rate);
    let stats = Arc::new(LineStats::default());
    let line = OutputLine {
        ring: producer,
        stats: stats.clone(),
        rate: rate as f32,
        resampler: Resampler::adjustable(48_000, rate),
        scratch: Vec::with_capacity(rate as usize / 20),
        level: 0.0,
        margin_ms: OutputLine::MIN_MARGIN_MS,
        gaps: 0,
        primed: false,
        skipped: None,
        calm: 0,
    };
    let tap = OutputTap {
        ring: consumer,
        stats,
        gain: 0.0,
        last: 0.0,
        fade: 200.0 / rate as f32,
    };
    (line, tap)
}

impl OutputTap {
    /// Her geri çağrının başında çağrılır.
    pub fn begin(&mut self, frames: usize, latency_us: u32) {
        self.stats.callback.store(frames as u32, Relaxed);
        self.stats.latency_us.store(latency_us, Relaxed);
        let missing = frames.saturating_sub(self.ring.slots());
        if missing > 0 {
            self.stats.lost.fetch_add(missing as u64, Relaxed);
            if self.gain > 0.0 {
                self.stats.gaps.fetch_add(1, Relaxed);
            }
        }
    }

    /// Sıradaki örnek; halka boşsa son değerden sessizliğe yumuşakça iner.
    pub fn next_sample(&mut self) -> f32 {
        match self.ring.pop() {
            Ok(sample) => {
                self.gain = (self.gain + self.fade).min(1.0);
                self.last = sample;
            }
            Err(_) => self.gain = (self.gain - self.fade).max(0.0),
        }
        self.last * self.gain
    }
}

impl OutputLine {
    const MIN_MARGIN_MS: f32 = 4.0;
    const MAX_MARGIN_MS: f32 = 20.0;
    const MAX_CORRECTION: f32 = 0.005;

    fn target(&self) -> f32 {
        self.stats.callback.load(Relaxed) as f32 + self.margin_ms * self.rate / 1000.0
    }

    fn queued(&self) -> usize {
        self.ring.buffer().capacity() - self.ring.slots()
    }

    /// Çalınacak kareyi 10 ms'de bir yazar.
    pub fn push(&mut self, frame: &Frame) {
        // Aygıt henüz ilk geri çağrısını yapmadıysa biriktirme.
        if self.stats.callback.load(Relaxed) == 0 {
            return;
        }
        let gaps = self.stats.gaps.load(Relaxed);
        if gaps != self.gaps {
            self.gaps = gaps;
            self.margin_ms = (self.margin_ms + 2.0).min(Self::MAX_MARGIN_MS);
            self.primed = false;
            self.calm = 0;
        } else {
            // Uzun süre sorunsuzsa gecikmeyi yavaşça geri al.
            self.calm += 1;
            if self.calm >= 6_000 {
                self.calm = 0;
                self.margin_ms = (self.margin_ms - 1.0).max(Self::MIN_MARGIN_MS);
            }
        }
        let target = self.target();
        let queued = self.queued() as f32;
        let mut frame = *frame;
        let starting = !self.primed;
        if starting {
            let missing = (target - queued).max(0.0) as usize;
            if let Ok(chunk) = self.ring.write_chunk_uninit(missing.min(self.ring.slots())) {
                chunk.fill_from_iter(std::iter::repeat(0.0));
            }
            self.level = target;
            self.primed = true;
        } else {
            self.level += (queued - self.level) * 0.03;
        }
        if let Some(old) = self.skipped.take() {
            crossfade(&old, &mut frame);
        } else if queued > target + self.rate * 0.03 {
            // 30 ms'den fazla biriktiyse iki kareyi tek kareye geçir.
            self.skipped = Some(frame);
            self.level -= self.rate * 0.01;
            return;
        }
        let error = (self.level - target) / self.rate;
        let speed = 1.0 + (error * 0.5).clamp(-Self::MAX_CORRECTION, Self::MAX_CORRECTION);
        self.scratch.clear();
        self.resampler
            .process(&frame, f64::from(speed), &mut self.scratch);
        if starting {
            // Sessizlikten sonra ses ortasından başlamasın.
            let len = self.scratch.len() as f32;
            for (i, x) in self.scratch.iter_mut().enumerate() {
                *x *= (i as f32 / len).powi(2);
            }
        }
        let room = self.ring.slots().min(self.scratch.len());
        if let Ok(chunk) = self.ring.write_chunk_uninit(room) {
            chunk.fill_from_iter(self.scratch.iter().copied());
        }
    }

    /// Yazılan sesin hoparlöre ulaşmasına kadar geçen süre.
    pub fn delay_ms(&self) -> f32 {
        self.level * 1000.0 / self.rate + self.stats.latency_us.load(Relaxed) as f32 / 1000.0
    }

    #[cfg(test)]
    pub fn queued_ms(&self) -> f32 {
        self.queued() as f32 * 1000.0 / self.rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(rate: u32) -> (InputSink, InputLine) {
        input_line(rate, std::thread::current())
    }

    #[test]
    fn input_becomes_whole_48k_frames() {
        let (mut sink, mut line) = input(44_100);
        let mut frames = 0;
        for _ in 0..100 {
            sink.push(vec![0.25; 441].into_iter(), 0);
            line.fill();
            while let Some(frame) = line.next_frame() {
                frames += 1;
                if frames > 2 {
                    assert!(frame.iter().all(|x| (x - 0.25).abs() < 1e-3));
                }
            }
        }
        assert!((99..=100).contains(&frames), "{frames}");
        assert_eq!(line.stats.lost.load(Relaxed), 0);
    }

    #[test]
    fn a_stalled_reader_keeps_only_recent_audio() {
        let (mut sink, mut line) = input(48_000);
        for i in 0..40 {
            sink.push(vec![i as f32; FRAME].into_iter(), 0);
        }
        assert_eq!(line.stats.lost.load(Relaxed), 15 * FRAME as u64);
        line.fill();
        let frames: Vec<f32> = std::iter::from_fn(|| line.next_frame().map(|f| f[0])).collect();
        assert_eq!(frames, [19.0, 20.0, 21.0, 22.0, 23.0, 24.0]);
    }

    /// Aygıtı sanal saatte çalıştırır: `ppm` kadar hızlı, `callback` örneklik parçalarla.
    /// (son doluluk ms, eksik sayısı, çıkış) döner.
    fn simulate(
        rate: u32,
        ppm: f64,
        callback: usize,
        seconds: usize,
        jitter_ms: f64,
    ) -> (f32, u32, Vec<f32>) {
        let (mut line, mut tap) = output_line(rate);
        let device_period = callback as f64 / (f64::from(rate) * (1.0 + ppm * 1e-6)) * 1000.0;
        let mut next_device = 0.0;
        let mut out = Vec::new();
        let mut phase = 0.0f32;
        for tick in 0..seconds * 100 {
            let wobble = if tick % 3 == 0 { jitter_ms } else { 0.0 };
            let now = tick as f64 * 10.0 + wobble;
            while next_device <= now {
                tap.begin(callback, 0);
                out.extend((0..callback).map(|_| tap.next_sample()));
                next_device += device_period;
            }
            let frame: Frame = std::array::from_fn(|_| {
                phase = (phase + 440.0 / 48_000.0).fract();
                (phase * std::f32::consts::TAU).sin() * 0.5
            });
            line.push(&frame);
        }
        (line.queued_ms(), line.stats.gaps.load(Relaxed), out)
    }

    #[test]
    fn follows_a_drifting_device_clock() {
        for (rate, ppm, callback) in [
            (48_000, 0.0, 256),
            (48_000, 300.0, 256),
            (48_000, -300.0, 480),
            (44_100, 1_000.0, 512),
            (96_000, -1_000.0, 480),
        ] {
            let (queued, gaps, out) = simulate(rate, ppm, callback, 30, 2.0);
            assert_eq!(gaps, 0, "{rate} {ppm} {callback}");
            let callback_ms = callback as f32 * 1000.0 / rate as f32;
            assert!(
                queued < 10.0 + callback_ms + 9.0,
                "{rate} {ppm}: {queued} ms"
            );
            // Kopukluk olsaydı sinüsün eğiminden büyük sıçrama görülürdü.
            let slope = 0.5 * std::f32::consts::TAU * 440.0 / rate as f32;
            let jump = out
                .windows(2)
                .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            assert!(jump < slope * 1.1, "{rate} {ppm}: {jump} / {slope}");
        }
    }

    #[test]
    fn large_callbacks_do_not_starve() {
        let (queued, gaps, _) = simulate(48_000, 100.0, 2_048, 20, 3.0);
        assert_eq!(gaps, 0);
        assert!(queued < 100.0, "{queued}");
    }

    #[test]
    fn underrun_fades_and_grows_the_margin() {
        let (mut line, mut tap) = output_line(48_000);
        tap.begin(256, 0);
        let mut out = Vec::new();
        let mut play = |tap: &mut OutputTap, frames| {
            for _ in 0..frames / 240 {
                tap.begin(240, 0);
                out.extend((0..240).map(|_| tap.next_sample()));
            }
        };
        for _ in 0..20 {
            line.push(&[0.5; FRAME]);
            play(&mut tap, FRAME);
        }
        play(&mut tap, FRAME * 5);
        for _ in 0..20 {
            line.push(&[0.5; FRAME]);
            play(&mut tap, FRAME);
        }
        assert!(line.margin_ms > OutputLine::MIN_MARGIN_MS);
        let jump = out.windows(2).position(|w| (w[1] - w[0]).abs() > 0.01);
        assert!(
            jump.is_none(),
            "{jump:?} {:?}",
            jump.map(|i| &out[i - 3..i + 4])
        );
    }

    #[test]
    fn pile_up_is_skipped() {
        let (mut line, mut tap) = output_line(48_000);
        tap.begin(480, 0);
        for _ in 0..10 {
            line.push(&[0.1; FRAME]);
        }
        assert!(line.queued_ms() < 90.0, "{}", line.queued_ms());
        for _ in 0..200 {
            line.push(&[0.1; FRAME]);
            tap.begin(480, 0);
            (0..480).for_each(|_| {
                tap.next_sample();
            });
        }
        assert!(line.queued_ms() < 50.0, "{}", line.queued_ms());
    }
}
