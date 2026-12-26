//! Görüntü kareleri: her parça için yalnızca sonuncusu saklanır, dönüştürme okununca yapılır.

use std::{
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use livekit::webrtc::video_frame::{BoxVideoFrame, I420Buffer, VideoRotation};
use tokio::sync::watch;

#[cfg(target_os = "macos")]
pub(crate) mod pixels;

struct Shared {
    frame: Mutex<Option<Arc<BoxVideoFrame>>>,
    #[cfg(target_os = "macos")]
    pool: Mutex<pixels::Pool>,
}

/// Bir görüntü parçasının son karesi. Kopyaları aynı yuvayı gösterir.
#[derive(Clone)]
pub struct VideoSlot {
    version: watch::Receiver<u64>,
    shared: Arc<Shared>,
}

impl VideoSlot {
    pub(crate) fn new() -> (SlotWriter, Self) {
        let (tx, version) = watch::channel(0);
        let shared = Arc::new(Shared {
            frame: Mutex::new(None),
            #[cfg(target_os = "macos")]
            pool: Mutex::default(),
        });
        let writer = SlotWriter {
            version: tx,
            shared: shared.clone(),
        };
        (writer, Self { version, shared })
    }

    /// Her karede artar; henüz kare yoksa 0.
    pub fn version(&self) -> u64 {
        *self.version.borrow()
    }

    /// `seen`den yeni bir kare gelene kadar bekler; parça bittiyse `None`.
    pub async fn changed(&self, seen: u64) -> Option<u64> {
        let mut version = self.version.clone();
        version.wait_for(|v| *v > seen).await.ok().map(|v| *v)
    }

    /// Döndürme uygulanmış boyut.
    pub fn size(&self) -> Option<(u32, u32)> {
        let frame = self.latest()?;
        let (w, h) = (frame.buffer.width(), frame.buffer.height());
        Some(match frame.rotation {
            VideoRotation::VideoRotation90 | VideoRotation::VideoRotation270 => (h, w),
            _ => (w, h),
        })
    }

    /// `seen`den yeni kare varsa çizilecek biçime çevirir ve `seen`i ilerletir.
    /// Arayüz dönen resmi bir sonrakine kadar kendisi saklar.
    pub fn take_newer(&self, seen: &mut u64) -> Option<VideoImage> {
        let version = self.version();
        if version <= *seen {
            return None;
        }
        let frame = self.latest()?;
        *seen = version;
        VideoImage::convert(&frame, &self.shared)
    }

    pub(crate) fn latest(&self) -> Option<Arc<BoxVideoFrame>> {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl fmt::Debug for VideoSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoSlot")
            .field("version", &self.version())
            .finish_non_exhaustive()
    }
}

/// Yuvanın yazan ucu; düşünce `VideoSlot::changed` `None` döner.
pub(crate) struct SlotWriter {
    version: watch::Sender<u64>,
    shared: Arc<Shared>,
}

impl SlotWriter {
    pub fn put(&self, frame: Arc<BoxVideoFrame>) {
        let old = self
            .shared
            .frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(frame);
        drop(old);
        self.version.send_modify(|v| *v += 1);
    }
}

/// Çizime hazır kare.
#[derive(Clone)]
pub struct VideoImage {
    pub width: u32,
    pub height: u32,
    /// NV12, tam aralık (420f), Metal uyumlu: `gpui::Window::paint_surface` için.
    #[cfg(target_os = "macos")]
    pub pixel_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    /// Satır boşluğu olmayan BGRA: `gpui::RenderImage` için.
    #[cfg(not(target_os = "macos"))]
    pub bgra: Vec<u8>,
}

// SAFETY: CVPixelBuffer'ın sayacı atomiktir ve kare oluşturulduktan sonra değişmez.
#[cfg(target_os = "macos")]
unsafe impl Send for VideoImage {}
#[cfg(target_os = "macos")]
unsafe impl Sync for VideoImage {}

impl fmt::Debug for VideoImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VideoImage({}x{})", self.width, self.height)
    }
}

impl VideoImage {
    #[cfg(target_os = "macos")]
    fn convert(frame: &BoxVideoFrame, shared: &Shared) -> Option<Self> {
        let upright = frame.rotation == VideoRotation::VideoRotation0;
        let ready = upright
            .then(|| frame.buffer.as_native().and_then(pixels::full_range))
            .flatten();
        let pixel_buffer = match ready {
            Some(buffer) => buffer,
            None => {
                let i420 = rotated(frame.buffer.to_i420(), frame.rotation);
                let mut pool = shared.pool.lock().unwrap_or_else(PoisonError::into_inner);
                pool.full_range_from(&i420)?
            }
        };
        Some(Self::from_pixel_buffer(pixel_buffer))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn from_pixel_buffer(
        pixel_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    ) -> Self {
        let (width, height) = pixels::size(&pixel_buffer);
        Self {
            width,
            height,
            pixel_buffer,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn convert(frame: &BoxVideoFrame, _: &Shared) -> Option<Self> {
        use livekit::webrtc::video_frame::VideoBuffer;
        let i420 = rotated(frame.buffer.to_i420(), frame.rotation);
        Some(Self {
            width: i420.width(),
            height: i420.height(),
            bgra: to_bgra(&i420),
        })
    }

    /// Test ve ekran görüntüsü için: (x, y) pikselinin BGRA değeri.
    #[cfg(all(test, target_os = "macos"))]
    pub fn luma(&self, x: usize, y: usize) -> u8 {
        pixels::luma(&self.pixel_buffer, x, y)
    }
}

#[cfg(any(test, not(target_os = "macos")))]
fn to_bgra(i420: &I420Buffer) -> Vec<u8> {
    use livekit::webrtc::video_frame::{VideoBuffer, VideoFormatType, native::VideoFrameBufferExt};
    let (width, height) = (i420.width(), i420.height());
    let mut bgra = vec![0; (width * height * 4) as usize];
    // libyuv'un "ARGB"si bellekte B, G, R, A sırasıdır.
    i420.to_argb(
        VideoFormatType::ARGB,
        &mut bgra,
        width * 4,
        width as i32,
        height as i32,
    );
    bgra
}

/// Telefonlardan gelen kareler döndürülmüş olabilir; arayüz bununla uğraşmasın.
fn rotated(source: I420Buffer, rotation: VideoRotation) -> I420Buffer {
    use livekit::webrtc::video_frame::VideoBuffer;
    if rotation == VideoRotation::VideoRotation0 {
        return source;
    }
    let (w, h) = (source.width(), source.height());
    let mut out = match rotation {
        VideoRotation::VideoRotation180 => I420Buffer::new(w, h),
        _ => I420Buffer::new(h, w),
    };
    let (sy, su, sv) = source.strides();
    let (dy, du, dv) = out.strides();
    let (cw, ch) = (source.chroma_width(), source.chroma_height());
    let src = source.data();
    let dst = out.data_mut();
    rotate_plane(src.0, sy, dst.0, dy, w, h, rotation);
    rotate_plane(src.1, su, dst.1, du, cw, ch, rotation);
    rotate_plane(src.2, sv, dst.2, dv, cw, ch, rotation);
    out
}

/// Saat yönünde döndürür; `w`, `h` kaynağın boyutu.
fn rotate_plane(
    src: &[u8],
    src_stride: u32,
    dst: &mut [u8],
    dst_stride: u32,
    w: u32,
    h: u32,
    rotation: VideoRotation,
) {
    let (w, h) = (w as usize, h as usize);
    let (src_stride, dst_stride) = (src_stride as usize, dst_stride as usize);
    for y in 0..h {
        let row = &src[y * src_stride..][..w];
        for (x, value) in row.iter().enumerate() {
            let (dx, dy) = match rotation {
                VideoRotation::VideoRotation90 => (h - 1 - y, x),
                VideoRotation::VideoRotation180 => (w - 1 - x, h - 1 - y),
                VideoRotation::VideoRotation270 => (y, w - 1 - x),
                VideoRotation::VideoRotation0 => (x, y),
            };
            dst[dy * dst_stride + dx] = *value;
        }
    }
}

#[cfg(test)]
mod tests {
    use livekit::webrtc::video_frame::{BoxVideoBuffer, VideoFrame};

    use super::*;

    fn frame(luma: impl Fn(u32, u32) -> u8, rotation: VideoRotation) -> Arc<BoxVideoFrame> {
        let mut buffer = I420Buffer::new(64, 32);
        let stride = buffer.strides().0;
        let (y, u, v) = buffer.data_mut();
        for row in 0..32 {
            for x in 0..64 {
                y[(row * stride + x) as usize] = luma(x, row);
            }
        }
        u.fill(128);
        v.fill(128);
        Arc::new(VideoFrame::new(
            rotation,
            Box::new(buffer) as BoxVideoBuffer,
        ))
    }

    #[test]
    fn bgra_has_blue_first_and_is_opaque() {
        let mut red = I420Buffer::new(16, 16);
        let (y, u, v) = red.data_mut();
        y.fill(81);
        u.fill(90);
        v.fill(240);
        let bgra = to_bgra(&red);
        assert_eq!(bgra.len(), 16 * 16 * 4);
        for pixel in bgra.as_chunks::<4>().0 {
            assert!(pixel[0] < 4 && pixel[1] < 4 && pixel[2] > 250, "{pixel:?}");
            assert_eq!(pixel[3], 255);
        }
    }

    #[tokio::test]
    async fn keeps_only_the_newest_frame_and_ends_with_the_writer() {
        let (writer, slot) = VideoSlot::new();
        assert_eq!((slot.version(), slot.size()), (0, None));
        let mut seen = 0;
        assert!(slot.take_newer(&mut seen).is_none());
        writer.put(frame(|_, _| 16, VideoRotation::VideoRotation0));
        writer.put(frame(|_, _| 235, VideoRotation::VideoRotation0));
        assert_eq!(slot.changed(seen).await, Some(2));
        let image = slot.take_newer(&mut seen).unwrap();
        assert_eq!((seen, image.width, image.height), (2, 64, 32));
        #[cfg(target_os = "macos")]
        assert_eq!(image.luma(5, 5), 255);
        #[cfg(not(target_os = "macos"))]
        assert!(image.bgra[..3].iter().all(|x| *x >= 253));
        assert!(slot.take_newer(&mut seen).is_none());
        drop(writer);
        assert_eq!(slot.changed(seen).await, None);
    }

    /// Sol üst köşe saat yönünde 90 derecede sağ üste gider.
    #[cfg(target_os = "macos")]
    #[test]
    fn applies_rotation() {
        let corner = |x, y| if x < 8 && y < 8 { 235 } else { 16 };
        let (writer, slot) = VideoSlot::new();
        for (rotation, size, bright) in [
            (VideoRotation::VideoRotation0, (64, 32), (2, 2)),
            (VideoRotation::VideoRotation90, (32, 64), (29, 2)),
            (VideoRotation::VideoRotation180, (64, 32), (61, 29)),
            (VideoRotation::VideoRotation270, (32, 64), (2, 61)),
        ] {
            writer.put(frame(corner, rotation));
            assert_eq!(slot.size(), Some(size));
            let image = slot.take_newer(&mut 0).unwrap();
            assert_eq!((image.width, image.height), size);
            assert_eq!(image.luma(bright.0, bright.1), 255);
            assert_eq!(image.luma(16, 16), 0);
        }
    }
}
