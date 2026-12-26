//! Ses aygıtları: akışları açan, kapatan ve değişiklikleri izleyen iş parçacığı.

use std::{
    any::Any,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread::{JoinHandle, Thread},
    time::{Duration, Instant},
};

use cpal::{
    BufferSize, Data, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    SupportedBufferSize, SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use super::{
    AudioCmd, AudioSender,
    lines::{InputLine, InputSink, OutputLine, OutputTap, input_line, output_line},
};
use crate::{
    permission::{self, Permission},
    types::{AudioDevice, AudioDevices, VoiceError},
};

/// Aygıt listesi bu aralıkla yoklanır; işletim sistemi olayları her platformda gelmiyor.
const POLL: Duration = Duration::from_secs(2);
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Açık akış; düşünce kapanır.
pub struct OpenStream {
    pub device: String,
    pub _guard: Box<dyn Any>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpenError {
    /// İzin penceresi açık; yanıt gelince yeniden denenir.
    Pending,
    Failed(VoiceError),
}

/// Bozulan akışı bildirir.
pub type OnBroken = Box<dyn Fn() + Send>;

/// Donanıma erişim; testler sentetik olanı kullanır.
pub trait Backend {
    fn devices(&mut self) -> AudioDevices;
    /// `device` boşsa sistem varsayılanı.
    fn open_input(
        &mut self,
        device: Option<&str>,
        wake: Thread,
        broken: OnBroken,
    ) -> Result<(InputLine, OpenStream), OpenError>;
    fn open_output(
        &mut self,
        device: Option<&str>,
        broken: OnBroken,
    ) -> Result<(OutputLine, OpenStream), OpenError>;
}

pub type MakeBackend = Box<dyn FnOnce(Sender<DeviceCmd>) -> Box<dyn Backend> + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Input,
    Output,
}

#[derive(Debug)]
pub enum DeviceCmd {
    Want {
        input: bool,
        output: bool,
    },
    Choose(Side, Option<String>),
    /// İzin yanıtı geldi ya da kullanıcı yeniden denedi.
    Retry,
    Broken(Side, u64),
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceNote {
    Devices(AudioDevices),
    Opened { side: Side, device: String },
    Failed(Side, VoiceError),
}

type Notify = Box<dyn Fn(DeviceNote) + Send>;

struct Lane {
    wanted: bool,
    choice: Option<String>,
    open: Option<OpenStream>,
    epoch: u64,
    requested: Instant,
    /// Aynı hata tekrar tekrar bildirilmesin.
    reported: Option<VoiceError>,
}

impl Lane {
    fn new() -> Self {
        Self {
            wanted: false,
            choice: None,
            open: None,
            epoch: 0,
            requested: Instant::now(),
            reported: None,
        }
    }
}

struct Manager {
    backend: Box<dyn Backend>,
    audio: AudioSender,
    notify: Notify,
    own: Sender<DeviceCmd>,
    devices: AudioDevices,
    input: Lane,
    output: Lane,
}

pub fn spawn(
    make: MakeBackend,
    audio: AudioSender,
    notify: Notify,
) -> std::io::Result<(Sender<DeviceCmd>, JoinHandle<()>)> {
    let (tx, rx) = channel();
    let own = tx.clone();
    let handle = std::thread::Builder::new()
        .name("venhall-devices".into())
        .spawn(move || {
            let mut backend = make(own.clone());
            let devices = backend.devices();
            notify(DeviceNote::Devices(devices.clone()));
            Manager {
                backend,
                audio,
                notify,
                own,
                devices,
                input: Lane::new(),
                output: Lane::new(),
            }
            .run(&rx);
        })?;
    Ok((tx, handle))
}

impl Manager {
    fn run(mut self, rx: &Receiver<DeviceCmd>) {
        loop {
            match rx.recv_timeout(POLL) {
                Ok(DeviceCmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(DeviceCmd::Want { input, output }) => {
                    for (lane, wanted) in [(&mut self.input, input), (&mut self.output, output)] {
                        if wanted && !lane.wanted {
                            lane.requested = Instant::now();
                            lane.reported = None;
                        }
                        lane.wanted = wanted;
                    }
                }
                Ok(DeviceCmd::Choose(side, choice)) => {
                    let lane = self.lane(side);
                    lane.choice = choice;
                    lane.reported = None;
                }
                Ok(DeviceCmd::Retry) => {
                    self.input.reported = None;
                    self.output.reported = None;
                }
                Ok(DeviceCmd::Broken(side, epoch)) => {
                    if self.lane(side).epoch == epoch {
                        log::info!("{side:?} akışı bozuldu, yeniden açılıyor");
                        self.close(side);
                        self.refresh();
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.refresh(),
            }
            self.reconcile(Side::Input);
            self.reconcile(Side::Output);
        }
        self.close(Side::Input);
        self.close(Side::Output);
    }

    fn lane(&mut self, side: Side) -> &mut Lane {
        match side {
            Side::Input => &mut self.input,
            Side::Output => &mut self.output,
        }
    }

    fn refresh(&mut self) {
        let devices = self.backend.devices();
        if devices != self.devices {
            self.devices = devices;
            (self.notify)(DeviceNote::Devices(self.devices.clone()));
        }
    }

    fn close(&mut self, side: Side) {
        let lane = self.lane(side);
        lane.epoch += 1;
        if let Some(open) = lane.open.take() {
            // Önce akış durur, sonra ses iş parçacığı halkanın kendi ucunu bırakır.
            drop(open);
            self.audio.send(match side {
                Side::Input => AudioCmd::Input(None, Instant::now()),
                Side::Output => AudioCmd::Output(None),
            });
        }
    }

    /// Açık akışı istenen aygıtla eşitler.
    fn reconcile(&mut self, side: Side) {
        let list = match side {
            Side::Input => &self.devices.inputs,
            Side::Output => &self.devices.outputs,
        };
        let lane = match side {
            Side::Input => &self.input,
            Side::Output => &self.output,
        };
        if !lane.wanted {
            if lane.open.is_some() {
                self.close(side);
            }
            return;
        }
        let chosen = lane
            .choice
            .clone()
            .filter(|id| list.iter().any(|device| device.id == *id));
        let target = chosen
            .clone()
            .or_else(|| list.iter().find(|d| d.is_default).map(|d| d.id.clone()));
        if let Some(open) = &lane.open {
            if target.as_ref().is_none_or(|target| *target == open.device) {
                return;
            }
            self.close(side);
        }
        self.open(side, chosen.as_deref());
    }

    fn open(&mut self, side: Side, device: Option<&str>) {
        let own = self.own.clone();
        let lane = self.lane(side);
        lane.epoch += 1;
        let (epoch, requested) = (lane.epoch, lane.requested);
        let broken: OnBroken = Box::new(move || {
            let _ = own.send(DeviceCmd::Broken(side, epoch));
        });
        let result = match side {
            Side::Input => self
                .backend
                .open_input(device, self.audio.thread(), broken)
                .map(|(line, stream)| (AudioCmd::Input(Some(line), requested), stream)),
            Side::Output => self
                .backend
                .open_output(device, broken)
                .map(|(line, stream)| (AudioCmd::Output(Some(line)), stream)),
        };
        match result {
            Ok((cmd, stream)) => {
                self.audio.send(cmd);
                (self.notify)(DeviceNote::Opened {
                    side,
                    device: stream.device.clone(),
                });
                let lane = self.lane(side);
                lane.reported = None;
                lane.open = Some(stream);
            }
            Err(OpenError::Pending) => {}
            Err(OpenError::Failed(error)) => {
                let lane = self.lane(side);
                if lane.reported.as_ref() != Some(&error) {
                    lane.reported = Some(error.clone());
                    (self.notify)(DeviceNote::Failed(side, error));
                }
            }
        }
        // Yeniden açılışlarda süre buradan ölçülür.
        self.lane(side).requested = Instant::now();
    }
}

// ---- cpal ----

pub struct CpalBackend {
    host: cpal::Host,
    commands: Sender<DeviceCmd>,
    asked: bool,
}

impl CpalBackend {
    pub fn make() -> MakeBackend {
        Box::new(|commands| {
            Box::new(Self {
                host: cpal::default_host(),
                commands,
                asked: false,
            })
        })
    }

    fn find(&self, side: Side, id: Option<&str>) -> Option<cpal::Device> {
        match (id.and_then(|id| id.parse().ok()), side) {
            (Some(id), _) => self.host.device_by_id(&id),
            (None, Side::Input) => self.host.default_input_device(),
            (None, Side::Output) => self.host.default_output_device(),
        }
    }
}

fn device_id(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn describe(
    devices: Option<impl Iterator<Item = cpal::Device>>,
    default: Option<cpal::Device>,
) -> Vec<AudioDevice> {
    let default = default.as_ref().and_then(device_id);
    devices
        .into_iter()
        .flatten()
        .filter_map(|device| {
            let id = device_id(&device)?;
            Some(AudioDevice {
                is_default: default.as_ref() == Some(&id),
                name: device
                    .description()
                    .map_or_else(|_| id.clone(), |d| d.name().to_owned()),
                id,
            })
        })
        .collect()
}

/// macOS'ta varsayılan tampon ~10 ms; ~5 ms iste. WASAPI paylaşımlı kipte kendi süresini kullanır.
fn preferred_buffer(config: &SupportedStreamConfig) -> BufferSize {
    if cfg!(windows) {
        return BufferSize::Default;
    }
    let frames = (config.sample_rate() / 200).next_power_of_two();
    match config.buffer_size() {
        SupportedBufferSize::Range { min, max } => BufferSize::Fixed(frames.clamp(*min, *max)),
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

/// Önce tercih edilen, olmazsa varsayılan tampon boyuyla açar.
fn with_buffer_fallback<T>(
    config: &SupportedStreamConfig,
    mut open: impl FnMut(StreamConfig) -> Result<T, cpal::Error>,
) -> Result<T, cpal::Error> {
    let mut stream = config.config();
    stream.buffer_size = preferred_buffer(config);
    if stream.buffer_size == BufferSize::Default {
        return open(stream);
    }
    let fallback = StreamConfig {
        buffer_size: BufferSize::Default,
        ..stream
    };
    open(stream).or_else(|error| {
        log::debug!("tercih edilen tampon boyu olmadı: {error}");
        open(fallback)
    })
}

fn is_fatal(kind: ErrorKind) -> bool {
    // Bunlardan sonra akış çalışmaya devam ediyor.
    !matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

fn map_error(side: Side, error: &cpal::Error) -> OpenError {
    log::warn!("{side:?} aygıtı açılamadı: {error}");
    OpenError::Failed(match (side, error.kind()) {
        (Side::Input, ErrorKind::PermissionDenied) => VoiceError::MicPermissionDenied,
        (Side::Input, ErrorKind::DeviceNotAvailable) => VoiceError::MicMissing,
        (Side::Input, _) => VoiceError::MicFailed(error.to_string()),
        (Side::Output, ErrorKind::DeviceNotAvailable) => VoiceError::OutputMissing,
        (Side::Output, _) => VoiceError::OutputFailed(error.to_string()),
    })
}

impl Backend for CpalBackend {
    fn devices(&mut self) -> AudioDevices {
        AudioDevices {
            inputs: describe(
                self.host.input_devices().ok(),
                self.host.default_input_device(),
            ),
            outputs: describe(
                self.host.output_devices().ok(),
                self.host.default_output_device(),
            ),
        }
    }

    fn open_input(
        &mut self,
        device: Option<&str>,
        wake: Thread,
        broken: OnBroken,
    ) -> Result<(InputLine, OpenStream), OpenError> {
        let device = self
            .find(Side::Input, device)
            .ok_or(OpenError::Failed(VoiceError::MicMissing))?;
        // macOS izinsiz mikrofona hata vermeden sessizlik yolluyor; önce sor.
        match permission::microphone() {
            Permission::Granted => {}
            Permission::Denied => return Err(OpenError::Failed(VoiceError::MicPermissionDenied)),
            Permission::Unknown => {
                if !std::mem::replace(&mut self.asked, true) {
                    let commands = self.commands.clone();
                    permission::request_microphone(move |_| {
                        let _ = commands.send(DeviceCmd::Retry);
                    });
                }
                return Err(OpenError::Pending);
            }
        }
        let fail = |error: cpal::Error| map_error(Side::Input, &error);
        let config = device.default_input_config().map_err(fail)?;
        let channels = usize::from(config.channels()).max(1);
        let format = config.sample_format();
        let broken = std::sync::Arc::new(std::sync::Mutex::new(broken));
        let (line, stream) = with_buffer_fallback(&config, |stream_config| {
            let (mut sink, line) = input_line(config.sample_rate(), wake.clone());
            let broken = broken.clone();
            let stream = device.build_input_stream_raw(
                stream_config,
                format,
                move |data, info| {
                    let time = info.timestamp();
                    let latency = time.callback.saturating_duration_since(time.capture);
                    read(data, channels, &mut sink, micros(latency));
                },
                move |error| report(&error, &broken),
                Some(OPEN_TIMEOUT),
            )?;
            Ok((line, stream))
        })
        .map_err(fail)?;
        stream.play().map_err(fail)?;
        Ok((line, open_stream(&device, stream)))
    }

    fn open_output(
        &mut self,
        device: Option<&str>,
        broken: OnBroken,
    ) -> Result<(OutputLine, OpenStream), OpenError> {
        let device = self
            .find(Side::Output, device)
            .ok_or(OpenError::Failed(VoiceError::OutputMissing))?;
        let fail = |error: cpal::Error| map_error(Side::Output, &error);
        let config = device.default_output_config().map_err(fail)?;
        let channels = usize::from(config.channels()).max(1);
        let format = config.sample_format();
        let broken = std::sync::Arc::new(std::sync::Mutex::new(broken));
        let (line, stream) = with_buffer_fallback(&config, |stream_config| {
            let (line, mut tap) = output_line(config.sample_rate());
            let broken = broken.clone();
            let stream = device.build_output_stream_raw(
                stream_config,
                format,
                move |data, info| {
                    let time = info.timestamp();
                    let latency = time.playback.saturating_duration_since(time.callback);
                    write(data, channels, &mut tap, micros(latency));
                },
                move |error| report(&error, &broken),
                Some(OPEN_TIMEOUT),
            )?;
            Ok((line, stream))
        })
        .map_err(fail)?;
        stream.play().map_err(fail)?;
        Ok((line, open_stream(&device, stream)))
    }
}

fn open_stream(device: &cpal::Device, stream: cpal::Stream) -> OpenStream {
    OpenStream {
        device: device_id(device).unwrap_or_default(),
        _guard: Box::new(stream),
    }
}

/// Hata geri çağrısı; veri geri çağrısından ayrıdır, kilit burada serbest.
fn report(error: &cpal::Error, broken: &std::sync::Mutex<OnBroken>) {
    if is_fatal(error.kind())
        && let Ok(broken) = broken.lock()
    {
        broken();
    }
}

fn micros(duration: Duration) -> u32 {
    // Saçma değerleri (saat uyuşmazlığı) yok say.
    u32::try_from(duration.as_micros())
        .ok()
        .filter(|us| *us < 500_000)
        .unwrap_or(0)
}

/// Aygıtın örnek türüne göre `$body`'yi `$sample` türüyle çalıştırır.
macro_rules! by_format {
    ($format:expr, $sample:ident => $body:expr) => {
        match $format {
            SampleFormat::F32 => {
                type $sample = f32;
                $body
            }
            SampleFormat::I16 => {
                type $sample = i16;
                $body
            }
            SampleFormat::I32 => {
                type $sample = i32;
                $body
            }
            SampleFormat::I24 => {
                type $sample = cpal::I24;
                $body
            }
            SampleFormat::F64 => {
                type $sample = f64;
                $body
            }
            SampleFormat::I8 => {
                type $sample = i8;
                $body
            }
            SampleFormat::I64 => {
                type $sample = i64;
                $body
            }
            SampleFormat::U8 => {
                type $sample = u8;
                $body
            }
            SampleFormat::U16 => {
                type $sample = u16;
                $body
            }
            SampleFormat::U24 => {
                type $sample = cpal::U24;
                $body
            }
            SampleFormat::U32 => {
                type $sample = u32;
                $body
            }
            SampleFormat::U64 => {
                type $sample = u64;
                $body
            }
            _ => {}
        }
    };
}

/// Gerçek zamanlı: tek kanala indirip halkaya yazar.
fn read(data: &Data, channels: usize, sink: &mut InputSink, latency_us: u32) {
    fn typed<T: SizedSample>(data: &Data, channels: usize, sink: &mut InputSink, latency_us: u32)
    where
        f32: FromSample<T>,
    {
        let Some(samples) = data.as_slice::<T>() else {
            return;
        };
        let frames = samples.chunks_exact(channels);
        if channels == 1 {
            sink.push(samples.iter().map(|x| x.to_sample::<f32>()), latency_us);
        } else {
            // Çok kanallı arayüzlerde mikrofon ilk ikisinde olur.
            let mono = frames.map(|f| (f[0].to_sample::<f32>() + f[1].to_sample::<f32>()) * 0.5);
            sink.push(mono, latency_us);
        }
    }
    by_format!(data.sample_format(), T => typed::<T>(data, channels, sink, latency_us));
}

/// Gerçek zamanlı: tek kanalı ilk iki kanala kopyalar, kalanlar sessiz.
fn write(data: &mut Data, channels: usize, tap: &mut OutputTap, latency_us: u32) {
    fn typed<T: SizedSample + FromSample<f32>>(
        data: &mut Data,
        channels: usize,
        tap: &mut OutputTap,
        latency_us: u32,
    ) {
        let Some(samples) = data.as_slice_mut::<T>() else {
            return;
        };
        tap.begin(samples.len() / channels, latency_us);
        for frame in samples.chunks_exact_mut(channels) {
            let value = T::from_sample(tap.next_sample());
            let (main, rest) = frame.split_at_mut(channels.min(2));
            main.fill(value);
            rest.fill(T::EQUILIBRIUM);
        }
    }
    by_format!(data.sample_format(), T => typed::<T>(data, channels, tap, latency_us));
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn data<T: SizedSample>(samples: &mut [T]) -> Data {
        // SAFETY: işaretçi ve uzunluk aynı dilimden; dilim testten uzun yaşıyor.
        unsafe { Data::from_parts(samples.as_mut_ptr().cast(), samples.len(), T::FORMAT) }
    }

    #[test]
    fn converts_formats_and_channels() {
        fn check<T: SizedSample + FromSample<f32>>(channels: usize)
        where
            f32: FromSample<T>,
        {
            let (mut sink, mut line) = input_line(48_000, std::thread::current());
            let mut samples = vec![T::from_sample(0.5f32); 480 * channels];
            read(&data(&mut samples), channels, &mut sink, 0);
            line.fill();
            let frame = line.next_frame().unwrap();
            assert!(
                frame.iter().all(|x| (x - 0.5).abs() < 0.01),
                "{:?}",
                T::FORMAT
            );

            let (mut out, mut tap) = output_line(48_000);
            tap.begin(480, 0);
            for _ in 0..5 {
                out.push(&frame);
                write(&mut data(&mut samples), channels, &mut tap, 0);
            }
            let last: f32 = samples[479 * channels].to_sample();
            assert!((last - 0.5).abs() < 0.02, "{:?}: {last}", T::FORMAT);
            if channels > 2 {
                assert!(samples[479 * channels + 2] == T::EQUILIBRIUM);
            }
        }
        for channels in [1, 2, 6] {
            check::<f32>(channels);
            check::<i16>(channels);
            check::<i32>(channels);
            check::<cpal::I24>(channels);
            check::<u8>(channels);
            check::<u16>(channels);
            check::<f64>(channels);
        }
    }

    /// Sahte donanım: liste dışarıdan değişir, açılışlar kaydedilir.
    struct Fake {
        list: std::sync::Arc<std::sync::Mutex<AudioDevices>>,
        opened: mpsc::Sender<(Side, String, OnBroken)>,
    }

    impl Fake {
        fn pick(&self, side: Side, id: Option<&str>) -> Result<String, OpenError> {
            let list = self.list.lock().unwrap();
            let (devices, missing) = match side {
                Side::Input => (&list.inputs, VoiceError::MicMissing),
                Side::Output => (&list.outputs, VoiceError::OutputMissing),
            };
            devices
                .iter()
                .find(|d| id.map_or(d.is_default, |id| d.id == id))
                .map(|d| d.id.clone())
                .ok_or(OpenError::Failed(missing))
        }
    }

    impl Backend for Fake {
        fn devices(&mut self) -> AudioDevices {
            self.list.lock().unwrap().clone()
        }
        fn open_input(
            &mut self,
            device: Option<&str>,
            wake: Thread,
            broken: OnBroken,
        ) -> Result<(InputLine, OpenStream), OpenError> {
            let id = self.pick(Side::Input, device)?;
            self.opened.send((Side::Input, id.clone(), broken)).unwrap();
            let (sink, line) = input_line(48_000, wake);
            Ok((
                line,
                OpenStream {
                    device: id,
                    _guard: Box::new(sink),
                },
            ))
        }
        fn open_output(
            &mut self,
            device: Option<&str>,
            broken: OnBroken,
        ) -> Result<(OutputLine, OpenStream), OpenError> {
            let id = self.pick(Side::Output, device)?;
            self.opened
                .send((Side::Output, id.clone(), broken))
                .unwrap();
            let (line, tap) = output_line(48_000);
            Ok((
                line,
                OpenStream {
                    device: id,
                    _guard: Box::new(tap),
                },
            ))
        }
    }

    fn list(inputs: &[&str]) -> AudioDevices {
        AudioDevices {
            inputs: inputs
                .iter()
                .enumerate()
                .map(|(i, id)| AudioDevice {
                    id: id.to_string(),
                    name: id.to_string(),
                    is_default: i == 0,
                })
                .collect(),
            outputs: vec![],
        }
    }

    #[test]
    fn falls_back_and_returns_to_the_chosen_device() {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(list(&["yerlesik", "usb"])));
        let (opened_tx, opened) = mpsc::channel();
        let (notes_tx, notes) = mpsc::channel();
        let (audio, audio_thread) = super::super::spawn(Box::new(|_| {})).unwrap();
        let fake = Fake {
            list: shared.clone(),
            opened: opened_tx,
        };
        let (tx, thread) = spawn(
            Box::new(move |_| Box::new(fake)),
            audio.clone(),
            Box::new(move |note| notes_tx.send(note).unwrap()),
        )
        .unwrap();
        let wait = Duration::from_secs(10);
        tx.send(DeviceCmd::Choose(Side::Input, Some("usb".into())))
            .unwrap();
        tx.send(DeviceCmd::Want {
            input: true,
            output: true,
        })
        .unwrap();
        let (_, id, broken) = opened.recv_timeout(wait).unwrap();
        assert_eq!(id, "usb");
        // Çıkarıldı: hata gelir, varsayılana düşer.
        *shared.lock().unwrap() = list(&["yerlesik"]);
        broken();
        let (_, id, _) = opened.recv_timeout(wait).unwrap();
        assert_eq!(id, "yerlesik");
        // Takılınca geri döner; eski akışın geç hatası etkisiz.
        *shared.lock().unwrap() = list(&["yerlesik", "usb"]);
        let (_, id, _) = opened.recv_timeout(wait).unwrap();
        assert_eq!(id, "usb");
        broken();
        // Hiç aygıt yok: bir kez bildirilir.
        *shared.lock().unwrap() = list(&[]);
        tx.send(DeviceCmd::Want {
            input: false,
            output: true,
        })
        .unwrap();
        std::thread::sleep(POLL * 2 + Duration::from_millis(300));
        assert!(opened.try_recv().is_err());
        tx.send(DeviceCmd::Quit).unwrap();
        thread.join().unwrap();
        audio.send(AudioCmd::Quit);
        audio_thread.join().unwrap();
        let notes: Vec<_> = notes.try_iter().collect();
        let failed = DeviceNote::Failed(Side::Output, VoiceError::OutputMissing);
        assert_eq!(notes.iter().filter(|n| **n == failed).count(), 1);
    }
}
