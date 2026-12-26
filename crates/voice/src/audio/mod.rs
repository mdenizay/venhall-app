//! Ses işleme çekirdeği ve onu 10 ms ritminde süren iş parçacığı.
//!
//! Mikrofon: aygıt halkası → 48 kHz → yankı (WebRTC) → venhall-dsp → kazanç → kapı → LiveKit.
//! Çalma: uzak kaynaklar → karıştırıcı → sınırlayıcı → yankı gidericinin referansı ve aygıt halkası.

pub mod devices;
mod gate;
mod limiter;
pub mod lines;
pub mod mixer;
mod resample;
mod webrtc;

use std::{
    collections::VecDeque,
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
    thread::{JoinHandle, Thread},
    time::{Duration, Instant},
};

use livekit::webrtc::native::apm::AudioProcessingModule;
use venhall_dsp::{AutoGain, Mode, Processor};

pub use self::webrtc::{RoomSink, TrackSource};
use self::{
    gate::Gate,
    limiter::Limiter,
    lines::{InputLine, OutputLine},
    mixer::{FrameSource, Mixer},
};

pub const FRAME: usize = venhall_dsp::FRAME_SIZE;
pub type Frame = [f32; FRAME];
const TICK: Duration = Duration::from_millis(10);
const RATE: i32 = venhall_dsp::SAMPLE_RATE as i32;

/// Mikrofon karelerinin gittiği yer; ses iş parçacığından beklemeden çağrılır.
pub trait FrameSink: Send {
    fn push_frame(&mut self, frame: &[i16; FRAME]);
}

// Komutlar seyrek; kutulamak yalnızca ses iş parçacığına bırakma işi çıkarır.
#[allow(clippy::large_enum_variant)]
pub enum AudioCmd {
    Input(Option<InputLine>, Instant),
    Output(Option<OutputLine>),
    Sink(Option<Box<dyn FrameSink>>),
    /// Kapı: `true` iken işlenmiş mikrofon sesi gönderilir.
    Talk(bool),
    Filter(Mode, f32),
    Processing {
        echo: bool,
        agc: bool,
    },
    AddSource {
        id: String,
        identity: String,
        gain: f32,
        input: Box<dyn FrameSource>,
    },
    RemoveSource(String),
    ClearSources,
    Gain(String, f32),
    /// `Some(dinle)`: mikrofon testi açık.
    Test(Option<bool>),
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AudioNote {
    /// Süzgeç sonrası düzey (RMS, 0..1).
    MicLevel {
        level: f32,
        speaking: bool,
    },
    LocalSpeaking(bool),
    RemoteSpeaking(Vec<String>),
    /// Mikrofonun açılmasından ilk işlenmiş kareye kadar geçen süre.
    InputStarted(Duration),
}

type Notify = Box<dyn Fn(AudioNote) + Send>;

/// Seviye olayları arası kare sayısı (50 ms).
const LEVEL_PERIOD: u32 = 5;
const LOCAL_HANG: u32 = 20;
const LOCAL_LEVEL: f32 = 0.005;
/// Mikrofondan bu süre kare gelmezse boşluğu sessizlik doldurur.
const STALL: Duration = Duration::from_millis(40);

/// İş parçacığından bağımsız çekirdek; testler doğrudan sürer.
pub struct Core {
    notify: Notify,
    processor: Processor,
    /// Yankı süzgeçten önce, kazanç sonra: önce yükseltilen tuş sesi süzgeci aşıyor.
    echo: Option<AudioProcessingModule>,
    auto_gain: AutoGain,
    input: Option<(InputLine, Instant, bool)>,
    output: Option<OutputLine>,
    sink: Option<Box<dyn FrameSink>>,
    talk: bool,
    gate: Gate,
    mixer: Mixer,
    limiter: Limiter,
    test: Option<bool>,
    monitor: VecDeque<Frame>,
    last_sent: Option<Instant>,
    filling: bool,
    level_peak: f32,
    level_count: u32,
    local_hang: u32,
    local_speaking: bool,
    remote_speaking: Vec<String>,
}

impl Core {
    pub fn new(notify: Notify) -> Self {
        Self {
            notify,
            processor: Processor::new(),
            echo: None,
            auto_gain: AutoGain::default(),
            input: None,
            output: None,
            sink: None,
            talk: false,
            gate: Gate::default(),
            mixer: Mixer::default(),
            limiter: Limiter::default(),
            test: None,
            monitor: VecDeque::with_capacity(8),
            last_sent: None,
            filling: true,
            level_peak: 0.0,
            level_count: 0,
            local_hang: 0,
            local_speaking: false,
            remote_speaking: Vec::new(),
        }
    }

    fn warm_up(&mut self) {
        self.processor.warm_up();
    }

    /// Zamanlı işe gerek var mı; yoksa iş parçacığı uyur.
    fn active(&self) -> bool {
        self.sink.is_some() || self.output.is_some() || !self.mixer.is_empty()
    }

    pub fn handle(&mut self, cmd: AudioCmd) {
        match cmd {
            AudioCmd::Input(line, requested) => {
                self.gate.restart();
                self.monitor.clear();
                if line.is_none() && self.input.is_some() {
                    self.level_peak = 0.0;
                    self.level_count = 0;
                    self.stop_speaking();
                    (self.notify)(AudioNote::MicLevel {
                        level: 0.0,
                        speaking: false,
                    });
                }
                self.input = line.map(|line| (line, requested, false));
            }
            AudioCmd::Output(line) => self.output = line,
            AudioCmd::Sink(sink) => {
                self.sink = sink;
                self.last_sent = None;
                self.filling = true;
                self.gate.restart();
            }
            AudioCmd::Talk(on) => {
                self.talk = on;
                self.gate.set(on);
                if !on {
                    self.stop_speaking();
                }
            }
            AudioCmd::Filter(mode, sensitivity) => {
                if mode != self.processor.mode() {
                    self.processor.set_mode(mode);
                }
                self.processor.set_sensitivity(sensitivity);
            }
            AudioCmd::Processing { echo, agc } => {
                // Yankı modülünün ayarı çalışırken değişmiyor; yeniden kurulur.
                if self.echo.is_some() != echo {
                    self.echo = echo.then(|| AudioProcessingModule::new(true, false, true, false));
                }
                self.auto_gain.set_enabled(agc);
            }
            AudioCmd::AddSource {
                id,
                identity,
                gain,
                input,
            } => self.mixer.add(id, identity, gain, input),
            AudioCmd::RemoveSource(id) => self.mixer.remove(&id),
            AudioCmd::ClearSources => {
                self.mixer.clear();
                self.report_remote_speaking();
            }
            AudioCmd::Gain(identity, gain) => self.mixer.set_gain(&identity, gain),
            AudioCmd::Test(test) => {
                self.test = test;
                self.monitor.clear();
            }
            AudioCmd::Quit => {}
        }
    }

    /// Halkada biriken tüm mikrofon karelerini işler.
    pub fn capture(&mut self, now: Instant) {
        let Some((mut line, requested, started)) = self.input.take() else {
            return;
        };
        line.fill();
        let mut first = !started;
        while let Some(mut frame) = line.next_frame() {
            if first {
                first = false;
                (self.notify)(AudioNote::InputStarted(now - requested));
            }
            let delay = line.delay_ms() + self.output.as_ref().map_or(0.0, OutputLine::delay_ms);
            self.capture_frame(&mut frame, delay, now);
        }
        self.input = Some((line, requested, !first));
    }

    fn capture_frame(&mut self, frame: &mut Frame, delay_ms: f32, now: Instant) {
        if let Some(echo) = &mut self.echo {
            let _ = echo.set_stream_delay_ms((delay_ms as i32).clamp(0, 500));
            run_apm(echo, frame);
        }
        let info = self.processor.process(frame);
        self.auto_gain.process(frame, &info, self.processor.mode());
        let level = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        if self.talk || self.test.is_some() {
            let talking = info.open && level > LOCAL_LEVEL;
            self.local_hang = if talking {
                LOCAL_HANG
            } else {
                self.local_hang.saturating_sub(1)
            };
            self.level_peak = self.level_peak.max(level);
            self.level_count += 1;
            if self.level_count >= LEVEL_PERIOD {
                (self.notify)(AudioNote::MicLevel {
                    level: self.level_peak,
                    speaking: self.local_hang > 0,
                });
                self.level_count = 0;
                self.level_peak = 0.0;
            }
            if self.talk && self.sink.is_some() {
                self.update_local_speaking();
            }
        }
        if self.test == Some(true) {
            if self.monitor.len() >= 4 {
                self.monitor.pop_front();
            }
            self.monitor.push_back(*frame);
        }
        let delay = self.processor.latency_samples() / FRAME;
        self.gate.process(frame, delay);
        if let Some(sink) = &mut self.sink {
            sink.push_frame(&to_i16(frame));
            self.last_sent = Some(now);
            self.filling = false;
        }
    }

    /// 10 ms'de bir: karıştır, sınırla, yankı referansını ver, aygıta yaz.
    pub fn tick(&mut self, now: Instant) {
        if let Some(sink) = &mut self.sink {
            // Kare akışı kesilmesin; karşı tarafın titreşim tamponu boşluğu gecikme sanıyor.
            if !self.filling {
                self.filling = self.last_sent.is_none_or(|t| now - t >= STALL);
            }
            if self.filling {
                sink.push_frame(&[0; FRAME]);
            }
        }
        let mut mix = [0.0; FRAME];
        self.mixer.mix(&mut mix);
        if let Some(frame) = self.monitor.pop_front() {
            for (x, m) in mix.iter_mut().zip(&frame) {
                *x += m;
            }
        }
        self.report_remote_speaking();
        let Some(output) = &mut self.output else {
            return;
        };
        self.limiter.process(&mut mix);
        if self.input.is_some()
            && let Some(echo) = &mut self.echo
        {
            let _ = echo.process_reverse_stream(&mut to_i16(&mix), RATE, 1);
        }
        output.push(&mix);
    }

    fn report_remote_speaking(&mut self) {
        let same = self
            .mixer
            .speaking()
            .eq(self.remote_speaking.iter().map(String::as_str));
        if !same {
            self.remote_speaking = self.mixer.speaking().map(str::to_owned).collect();
            (self.notify)(AudioNote::RemoteSpeaking(self.remote_speaking.clone()));
        }
    }

    fn update_local_speaking(&mut self) {
        let speaking = self.local_hang > 0;
        // Kenarda bir kez bildirilir.
        if speaking != self.local_speaking {
            self.local_speaking = speaking;
            (self.notify)(AudioNote::LocalSpeaking(speaking));
        }
    }

    fn stop_speaking(&mut self) {
        self.local_hang = 0;
        self.update_local_speaking();
    }
}

fn run_apm(apm: &mut AudioProcessingModule, frame: &mut Frame) {
    let mut pcm = to_i16(frame);
    if apm.process_stream(&mut pcm, RATE, 1).is_ok() {
        for (x, s) in frame.iter_mut().zip(&pcm) {
            *x = f32::from(*s) / 32_768.0;
        }
    }
}

fn to_i16(frame: &Frame) -> [i16; FRAME] {
    std::array::from_fn(|i| (frame[i] * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16)
}

/// Ses iş parçacığına komut gönderir ve onu uyandırır.
#[derive(Clone)]
pub struct AudioSender {
    tx: Sender<AudioCmd>,
    thread: Thread,
}

impl AudioSender {
    pub fn send(&self, cmd: AudioCmd) {
        let _ = self.tx.send(cmd);
        self.thread.unpark();
    }

    /// Aygıt geri çağrısının uyandıracağı iş parçacığı.
    pub fn thread(&self) -> Thread {
        self.thread.clone()
    }
}

pub fn spawn(notify: Notify) -> std::io::Result<(AudioSender, JoinHandle<()>)> {
    let (tx, rx) = channel();
    let handle = std::thread::Builder::new()
        .name("venhall-audio".into())
        .spawn(move || run(&rx, notify))?;
    let thread = handle.thread().clone();
    Ok((AudioSender { tx, thread }, handle))
}

fn run(rx: &Receiver<AudioCmd>, notify: Notify) {
    let _priority = priority::Raised::new();
    let mut core = Core::new(notify);
    core.warm_up();
    let mut deadline: Option<Instant> = None;
    loop {
        loop {
            match rx.try_recv() {
                Ok(AudioCmd::Quit) | Err(TryRecvError::Disconnected) => return,
                Ok(cmd) => core.handle(cmd),
                Err(TryRecvError::Empty) => break,
            }
        }
        core.capture(Instant::now());
        if !core.active() {
            deadline = None;
            std::thread::park();
            continue;
        }
        let now = Instant::now();
        let mut next = deadline.unwrap_or(now);
        if now >= next {
            core.tick(now);
            next += TICK;
            // Uyku ya da uzun takılmadan sonra birikenleri arka arkaya çalma.
            if now > next + TICK * 10 {
                next = now + TICK;
            }
        }
        deadline = Some(next);
        std::thread::park_timeout(next.saturating_duration_since(Instant::now()));
    }
}

#[cfg(target_os = "macos")]
mod priority {
    pub struct Raised;

    impl Raised {
        /// Zamanlayıcı hassasiyeti ve performans çekirdeği için.
        pub fn new() -> Self {
            // SAFETY: yalnızca çağıran iş parçacığının sınıfını değiştirir.
            unsafe {
                libc::pthread_set_qos_class_self_np(
                    libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                    0,
                );
            }
            Self
        }
    }
}

#[cfg(windows)]
mod priority {
    use windows::Win32::{
        Media::{timeBeginPeriod, timeEndPeriod},
        System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL},
    };

    pub struct Raised;

    impl Raised {
        /// 1 ms zamanlayıcı çözünürlüğü; varsayılan 15,6 ms bu iş için çok kaba.
        pub fn new() -> Self {
            // SAFETY: çağıran iş parçacığı ve süreç zamanlayıcısı; `Drop` geri alır.
            unsafe {
                timeBeginPeriod(1);
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            }
            Self
        }
    }

    impl Drop for Raised {
        fn drop(&mut self) {
            // SAFETY: `timeBeginPeriod(1)` ile eşleşir.
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod priority {
    pub struct Raised;

    impl Raised {
        pub fn new() -> Self {
            Self
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{
        lines::{InputSink, OutputTap, input_line, output_line},
        *,
    };
    use crate::tests::signals;

    struct Recorder(Arc<Mutex<Vec<f32>>>);

    impl FrameSink for Recorder {
        fn push_frame(&mut self, frame: &[i16; FRAME]) {
            let mut out = self.0.lock().unwrap();
            out.extend(frame.iter().map(|s| f32::from(*s) / 32_768.0));
        }
    }

    /// Saati elle ilerletilen çekirdek.
    struct Rig {
        core: Core,
        mic: InputSink,
        sent: Arc<Mutex<Vec<f32>>>,
        notes: Arc<Mutex<Vec<AudioNote>>>,
        now: Instant,
    }

    impl Rig {
        fn new(mode: Mode) -> Self {
            let notes = Arc::new(Mutex::new(Vec::new()));
            let sent = Arc::new(Mutex::new(Vec::new()));
            let log = notes.clone();
            let mut core = Core::new(Box::new(move |note| log.lock().unwrap().push(note)));
            let now = Instant::now();
            let (mic, line) = input_line(48_000, std::thread::current());
            core.handle(AudioCmd::Filter(mode, venhall_dsp::DEFAULT_SENSITIVITY));
            core.handle(AudioCmd::Input(Some(line), now));
            core.handle(AudioCmd::Sink(Some(Box::new(Recorder(sent.clone())))));
            Self {
                core,
                mic,
                sent,
                notes,
                now,
            }
        }

        fn run(&mut self, samples: &[f32]) -> Vec<f32> {
            self.sent.lock().unwrap().clear();
            for chunk in samples.as_chunks::<FRAME>().0 {
                self.mic.push(chunk.iter().copied(), 0);
                self.core.capture(self.now);
                self.core.tick(self.now);
                self.now += TICK;
            }
            std::mem::take(&mut *self.sent.lock().unwrap())
        }
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    #[test]
    fn mute_is_silent_and_click_free() {
        let mut rig = Rig::new(Mode::Off);
        let hum: Vec<f32> = (0..48_000)
            .map(|i| 0.5 * (std::f32::consts::TAU * 100.0 * i as f32 / 48_000.0).sin())
            .collect();
        assert_eq!(rms(&rig.run(&hum)), 0.0);
        let mut out = Vec::new();
        for on in [true, false, true, false] {
            rig.core.handle(AudioCmd::Talk(on));
            out.extend(rig.run(&hum[..4_800]));
        }
        assert!(rms(&out[960..4_800]) > 0.3);
        assert_eq!(rms(&out[5_280..9_600]), 0.0);
        assert!(
            step(&out) < step(&hum) * 1.5,
            "{} {}",
            step(&out),
            step(&hum)
        );
    }

    #[test]
    fn silence_fills_a_stalled_microphone() {
        let mut rig = Rig::new(Mode::Off);
        rig.core.handle(AudioCmd::Talk(true));
        rig.run(&[0.1; FRAME * 10]);
        for _ in 0..50 {
            rig.core.tick(rig.now);
            rig.now += TICK;
        }
        let frames = rig.sent.lock().unwrap().len() / FRAME;
        assert!((45..=50).contains(&frames), "{frames}");
    }

    #[test]
    fn keyboard_is_removed_and_speech_kept() {
        let (keys, _) = signals::keystrokes(48_000 * 4, 0.3, 7);
        let voice = signals::vowels(48_000 * 4, 0.3);
        let mut rig = Rig::new(Mode::Strong);
        rig.core.handle(AudioCmd::Talk(true));
        let keys_out = rig.run(&keys);
        let voice_out = rig.run(&voice);
        let half = 48_000 * 2;
        let keys_db = 20.0 * (rms(&keys_out[half..]).max(1e-6) / rms(&keys[half..])).log10();
        let voice_db = 20.0 * (rms(&voice_out[half..]) / rms(&voice[half..])).log10();
        println!("keyboard {keys_db:.1} dB, speech {voice_db:.1} dB");
        assert!(keys_db < -20.0 && voice_db > -6.0);
    }

    /// Yankı ve kazanç açıkken (varsayılan) de tuş sesi geçmemeli.
    #[test]
    fn keyboard_stays_out_with_default_processing() {
        let voice = signals::vowels(48_000 * 6, 0.1);
        let (mut before, mut after, mut speech) = (0.0, 0.0, 0.0);
        for seed in 1..9 {
            let (keys, _) = signals::keystrokes(48_000 * 6, 0.3, seed);
            let mut rig = Rig::new(Mode::Strong);
            rig.core.handle(AudioCmd::Processing {
                echo: true,
                agc: true,
            });
            rig.core.handle(AudioCmd::Talk(true));
            before += rms(&rig.run(&keys)) / rms(&keys) / 8.0;
            speech = rms(&rig.run(&voice)[48_000 * 4..]) / rms(&voice);
            after += rms(&rig.run(&keys)[24_000..]) / rms(&keys) / 8.0;
        }
        println!("keys {before:.3}, after quiet speech {after:.3}; speech gain {speech:.2}");
        assert!(before < 0.05 && after < 0.05 && speech > 1.5);
    }

    #[test]
    fn echo_is_cancelled_against_the_played_mix() {
        struct Voice(Vec<f32>, usize);
        impl FrameSource for Voice {
            fn poll_frame(&mut self) -> Option<Frame> {
                // Her tıkta bir kare: ilk yoklamada kare, ikincisinde boş.
                self.1 += 1;
                let at = (self.1 / 2) * FRAME;
                (self.1 % 2 == 1)
                    .then(|| self.0.get(at..at + FRAME)?.try_into().ok())
                    .flatten()
            }
        }
        let voice = signals::vowels(48_000 * 10, 0.4);
        let mut levels = Vec::new();
        for echo in [false, true] {
            let mut rig = Rig::new(Mode::Off);
            let (line, mut tap): (_, OutputTap) = output_line(48_000);
            tap.begin(FRAME, 0);
            rig.core.handle(AudioCmd::Processing { echo, agc: false });
            rig.core.handle(AudioCmd::Output(Some(line)));
            rig.core.handle(AudioCmd::Talk(true));
            rig.core.handle(AudioCmd::AddSource {
                id: "a".into(),
                identity: "a".into(),
                gain: 1.0,
                input: Box::new(Voice(voice.clone(), 0)),
            });
            let mut out = Vec::new();
            for _ in 0..1_000 {
                // Hoparlörden çıkan mikrofona yarı güçte döner.
                tap.begin(FRAME, 0);
                let echoed: Vec<f32> = (0..FRAME).map(|_| tap.next_sample() * 0.5).collect();
                out.extend(rig.run(&echoed));
            }
            levels.push(rms(&out[48_000 * 6..]));
        }
        let db = 20.0 * (levels[1].max(1e-6) / levels[0]).log10();
        println!("echo {db:.1} dB (without: {})", levels[0]);
        assert!(levels[0] > 0.01 && db < -20.0);
    }

    #[test]
    fn delay_is_only_the_filters() {
        for (mode, ms) in [(Mode::Off, 0), (Mode::Standard, 10), (Mode::Strong, 30)] {
            let mut rig = Rig::new(mode);
            rig.core.handle(AudioCmd::Talk(true));
            rig.run(&vec![0.0; 48_000]);
            let voice = signals::vowels(48_000 * 2, 0.4);
            let out = rig.run(&voice);
            // En iyi örtüşen kaydırma.
            let score = |lag: usize| -> f32 {
                let n = 48_000;
                (0..n)
                    .map(|i| voice[24_000 + i] * out[24_000 + lag + i])
                    .sum()
            };
            let best = (0..2_400)
                .step_by(12)
                .max_by(|a, b| score(*a).total_cmp(&score(*b)))
                .unwrap();
            println!("{mode:?}: {} ms", best as f32 / 48.0);
            assert!(
                (best as f32 / 48.0 - ms as f32).abs() < 2.0,
                "{mode:?} {best}"
            );
        }
    }

    #[test]
    fn clearing_sources_ends_their_speech() {
        struct Loud;
        impl FrameSource for Loud {
            fn poll_frame(&mut self) -> Option<Frame> {
                None
            }
        }
        let mut rig = Rig::new(Mode::Off);
        rig.core.remote_speaking = vec!["a".into()];
        rig.core.handle(AudioCmd::AddSource {
            id: "a".into(),
            identity: "a".into(),
            gain: 1.0,
            input: Box::new(Loud),
        });
        rig.core.handle(AudioCmd::ClearSources);
        let last = rig.notes.lock().unwrap().last().cloned();
        assert_eq!(last, Some(AudioNote::RemoteSpeaking(Vec::new())));
    }
}
