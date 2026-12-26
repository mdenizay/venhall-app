//! Media Foundation kaynak okuyucusu: NV12 iste, sürücünün biçiminden dönüşümü o yapsın.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread::JoinHandle,
};

use livekit::webrtc::{native::yuv_helper::nv12_to_i420, video_frame::I420Buffer};
use windows::{
    Win32::{
        Foundation::E_ACCESSDENIED,
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{GUID, Interface, PWSTR, Result},
};

use super::{CameraDevice, FPS, SIZE};
use crate::{
    capture::{Capture, Feed},
    types::VoiceError,
};

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn map_error(error: &windows::core::Error) -> VoiceError {
    if error.code() == E_ACCESSDENIED {
        // Gizlilik ayarlarında kamera erişimi kapalı.
        VoiceError::CameraPermissionDenied
    } else {
        VoiceError::CameraFailed(error.to_string())
    }
}

/// COM ve Media Foundation; açıldığı iş parçacığında kapanır.
struct Platform;

impl Platform {
    fn start() -> Result<Self> {
        // SAFETY: `Drop` her ikisini de geri alır; hata yolunda COM hemen kapanır.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_LITE).inspect_err(|_| CoUninitialize())?;
        }
        Ok(Self)
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        // SAFETY: `start` ile eşleşir.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn devices() -> Result<Vec<IMFActivate>> {
    // SAFETY: dönen dizinin öğelerini ve belleğini biz bırakıyoruz.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let Some(attributes) = attributes else {
            return Ok(Vec::new());
        };
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&attributes, &mut list, &mut count)?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        let found = (0..count as usize)
            .filter_map(|i| (*list.add(i)).take())
            .collect();
        CoTaskMemFree(Some(list as *const _));
        Ok(found)
    }
}

fn text(device: &IMFActivate, key: &GUID) -> Option<String> {
    let (mut value, mut len) = (PWSTR::null(), 0);
    // SAFETY: başarıda ayrılan metin kopyalanıp bırakılır.
    unsafe {
        device.GetAllocatedString(key, &mut value, &mut len).ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0 as *const _));
        text
    }
}

fn describe(device: &IMFActivate) -> Option<CameraDevice> {
    Some(CameraDevice {
        id: text(
            device,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
        )?,
        name: text(device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
    })
}

pub fn list() -> Vec<CameraDevice> {
    let Ok(_platform) = Platform::start() else {
        return Vec::new();
    };
    let devices = devices().unwrap_or_default();
    devices.iter().filter_map(describe).collect()
}

struct Camera {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture for Camera {
    fn check(&self) -> std::result::Result<(), VoiceError> {
        // Çıkarılan kamera `ReadSample`dan hata olarak gelir.
        Ok(())
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(
    device: Option<&str>,
    feed: Feed,
) -> std::result::Result<Box<dyn Capture>, VoiceError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, wanted) = (stop.clone(), device.map(str::to_owned));
    let (ready_tx, ready) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("venhall-camera".into())
        .spawn(move || run(wanted.as_deref(), &feed, &stopped, &ready_tx))
        .map_err(|error| VoiceError::CameraFailed(error.to_string()))?;
    ready
        .recv()
        .unwrap_or_else(|_| Err(VoiceError::CameraFailed("capture thread failed".into())))?;
    Ok(Box::new(Camera {
        stop,
        thread: Some(thread),
    }))
}

type Ready = mpsc::Sender<std::result::Result<(), VoiceError>>;

fn run(wanted: Option<&str>, feed: &Feed, stop: &AtomicBool, ready: &Ready) {
    let platform = Platform::start().map_err(|error| map_error(&error));
    let reader = platform
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|_| Reader::open(wanted));
    let mut reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    while !stop.load(Relaxed) {
        match reader.next() {
            Ok(Some(frame)) => feed.push(Box::new(frame)),
            Ok(None) => {}
            Err(error) => {
                log::warn!("kamera okunamadı: {error}");
                feed.end(Some(VoiceError::CameraMissing));
                break;
            }
        }
    }
}

struct Reader {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    stride: i32,
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: kamerayı (ve ışığını) bırakır.
        unsafe {
            let _ = self.source.Shutdown();
        }
    }
}

/// `MF_MT_FRAME_SIZE` ve `MF_MT_FRAME_RATE` iki 32 bitlik sayıyı bir arada tutar.
fn pack(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn unpack(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

impl Reader {
    fn open(wanted: Option<&str>) -> std::result::Result<Self, VoiceError> {
        let devices = devices().map_err(|error| map_error(&error))?;
        let chosen = devices
            .iter()
            .find(|device| wanted.is_some() && describe(device).map(|d| d.id).as_deref() == wanted)
            .or(devices.first())
            .ok_or(VoiceError::CameraMissing)?;
        Self::create(chosen).map_err(|error| map_error(&error))
    }

    fn create(device: &IMFActivate) -> Result<Self> {
        // SAFETY: COM çağrıları belgelenen sırayla, tek iş parçacığında.
        unsafe {
            let source: IMFMediaSource = device.ActivateObject()?;
            let opened = Self::read_from(&source);
            let reader = opened.inspect_err(|_| {
                let _ = source.Shutdown();
            })?;
            let mut this = Self {
                source,
                reader,
                width: 0,
                height: 0,
                stride: 0,
            };
            this.update_format()?;
            Ok(this)
        }
    }

    /// # Safety
    /// COM ve Media Foundation bu iş parçacığında açık olmalı.
    unsafe fn read_from(source: &IMFMediaSource) -> Result<IMFSourceReader> {
        // SAFETY: çağıranın koşulu.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            if let Some(attributes) = &attributes {
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromMediaSource(source, attributes.as_ref())?;
            let nv12 = MFCreateMediaType()?;
            nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            // Boyut ve hız kabul edilmezse kameranın kendi biçimiyle yetin.
            let sized = MFCreateMediaType()?;
            nv12.CopyAllItems(&sized)?;
            sized.SetUINT64(&MF_MT_FRAME_SIZE, pack(SIZE.0, SIZE.1))?;
            sized.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
            reader
                .SetCurrentMediaType(STREAM, None, &sized)
                .or_else(|_| reader.SetCurrentMediaType(STREAM, None, &nv12))?;
            Ok(reader)
        }
    }

    fn update_format(&mut self) -> Result<()> {
        // SAFETY: salt okunur sorgular.
        unsafe {
            let format = self.reader.GetCurrentMediaType(STREAM)?;
            (self.width, self.height) = unpack(format.GetUINT64(&MF_MT_FRAME_SIZE)?);
            self.stride = format
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(self.width as i32, |stride| stride as i32);
        }
        Ok(())
    }

    /// Sıradaki kare; akış henüz veri vermediyse `None`.
    fn next(&mut self) -> Result<Option<I420Buffer>> {
        let (mut flags, mut sample) = (0u32, None);
        // SAFETY: çıkış işaretçileri geçerli; tampon okunurken kilitli.
        unsafe {
            self.reader
                .ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            let ended = MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0;
            if flags & ended as u32 != 0 {
                return Err(MF_E_END_OF_STREAM.into());
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                self.update_format()?;
            }
            let Some(sample) = sample else {
                return Ok(None);
            };
            let buffer = sample.ConvertToContiguousBuffer()?;
            if let Ok(planar) = buffer.cast::<IMF2DBuffer>() {
                let (mut start, mut pitch) = (std::ptr::null_mut(), 0);
                planar.Lock2D(&mut start, &mut pitch)?;
                let frame = self.convert(start, pitch, usize::MAX);
                planar.Unlock2D()?;
                return Ok(frame);
            }
            let (mut start, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut len))?;
            let frame = self.convert(start, self.stride, len as usize);
            buffer.Unlock()?;
            Ok(frame)
        }
    }

    /// # Safety
    /// `start`, `pitch` adımlı bir NV12 kareyi (en çok `len` bayt) göstermeli.
    unsafe fn convert(&self, start: *const u8, pitch: i32, len: usize) -> Option<I420Buffer> {
        let (w, h) = (self.width, self.height);
        let stride = u32::try_from(pitch).ok()?;
        let (luma, chroma) = (
            stride as usize * h as usize,
            stride as usize * h.div_ceil(2) as usize,
        );
        if start.is_null() || w == 0 || h == 0 || stride < w || luma + chroma > len {
            return None;
        }
        // SAFETY: çağıranın koşulu ve yukarıdaki sınır denetimi.
        let (y, uv) = unsafe {
            (
                std::slice::from_raw_parts(start, luma),
                std::slice::from_raw_parts(start.add(luma), chroma),
            )
        };
        let mut out = I420Buffer::new(w, h);
        let (sy, su, sv) = out.strides();
        let (dy, du, dv) = out.data_mut();
        nv12_to_i420(
            y, stride, uv, stride, dy, sy, du, su, dv, sv, w as i32, h as i32,
        );
        Some(out)
    }
}
