//! CVPixelBuffer yardımcıları (macOS).

use std::ptr::NonNull;

use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, native::NativeBuffer};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
#[cfg(test)]
use objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};

/// Aynı boyuttaki kareler için yeniden kullanılan tamponlar.
#[derive(Default)]
pub struct Pool {
    pool: Option<(u32, u32, u32, CFRetained<CVPixelBufferPool>)>,
}

// SAFETY: CVPixelBufferPool iş parçacıkları arasında kullanılabilir.
unsafe impl Send for Pool {}

impl Pool {
    pub fn buffer(&mut self, w: u32, h: u32, format: u32) -> Option<CFRetained<CVPixelBuffer>> {
        if !matches!(self.pool, Some((pw, ph, pf, _)) if (pw, ph, pf) == (w, h, format)) {
            self.pool = Some((w, h, format, create_pool(w, h, format)?));
        }
        let (.., pool) = self.pool.as_ref()?;
        let mut out = std::ptr::null_mut();
        // SAFETY: çıkış işaretçisi geçerli; dönen tamponun tek sahibi biziz.
        unsafe {
            CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out));
            NonNull::new(out).map(|out| CFRetained::from_raw(out))
        }
    }

    /// Sınırlı aralıklı I420'den tam aralıklı NV12.
    pub fn full_range_from(&mut self, i420: &I420Buffer) -> Option<CFRetained<CVPixelBuffer>> {
        let out = self.buffer(
            i420.width(),
            i420.height(),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        )?;
        let (w, cw) = (i420.width() as usize, i420.chroma_width() as usize);
        let (sy, su, sv) = i420.strides();
        let (y, u, v) = i420.data();
        with_planes(&out, |planes, strides| {
            let rows = planes[0].chunks_mut(strides[0]).zip(y.chunks(sy as usize));
            for (dst, src) in rows {
                for (d, s) in dst[..w].iter_mut().zip(&src[..w]) {
                    // (s - 16) * 255 / 219
                    *d = ((u32::from(s.saturating_sub(16)) * 298 + 128) >> 8).min(255) as u8;
                }
            }
            let chroma = u.chunks(su as usize).zip(v.chunks(sv as usize));
            for (dst, (u, v)) in planes[1].chunks_mut(strides[1]).zip(chroma) {
                let pairs = dst[..2 * cw].as_chunks_mut::<2>().0.iter_mut();
                for (d, (u, v)) in pairs.zip(u[..cw].iter().zip(&v[..cw])) {
                    d[0] = full_chroma(*u);
                    d[1] = full_chroma(*v);
                }
            }
        })?;
        Some(out)
    }
}

/// (c - 128) * 255 / 224 + 128
fn full_chroma(value: u8) -> u8 {
    (((i32::from(value) - 128) * 291 + 32_896) >> 8).clamp(0, 255) as u8
}

fn create_pool(w: u32, h: u32, format: u32) -> Option<CFRetained<CVPixelBufferPool>> {
    let number = |value: u32| CFNumber::new_i64(i64::from(value));
    let (width, height, format) = (number(w), number(h), number(format));
    let surface = CFDictionary::<CFString, CFType>::empty();
    // SAFETY: çerçeve sabitleri; değer türleri belgelenenlerle aynı.
    let attributes = unsafe {
        CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferWidthKey,
                kCVPixelBufferHeightKey,
                kCVPixelBufferIOSurfacePropertiesKey,
                kCVPixelBufferMetalCompatibilityKey,
            ],
            &[
                format.as_ref(),
                width.as_ref(),
                height.as_ref(),
                surface.as_ref(),
                CFBoolean::new(true).as_ref(),
            ],
        )
    };
    let mut pool = std::ptr::null_mut();
    // SAFETY: çıkış işaretçisi geçerli; dönen havuzun tek sahibi biziz.
    unsafe {
        CVPixelBufferPool::create(
            None,
            None,
            Some(attributes.as_opaque()),
            NonNull::from(&mut pool),
        );
        NonNull::new(pool).map(|pool| CFRetained::from_raw(pool))
    }
}

/// İki düzlemi yazmak için kilitler: `[Y, UV]` ve satır adımları.
pub fn with_planes<R>(
    buffer: &CVPixelBuffer,
    run: impl FnOnce([&mut [u8]; 2], [usize; 2]) -> R,
) -> Option<R> {
    let flags = CVPixelBufferLockFlags(0);
    // SAFETY: tampon bu işlev boyunca kilitli; dilimler düzlemlerin kendi boyutunda.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, flags) != 0 {
            return None;
        }
        let strides = [0, 1].map(|i| CVPixelBufferGetBytesPerRowOfPlane(buffer, i));
        let bases = [0, 1].map(|i| CVPixelBufferGetBaseAddressOfPlane(buffer, i));
        let result =
            (bases.iter().all(|b| !b.is_null()) && strides[0] > 0 && strides[1] > 0).then(|| {
                let planes = [0, 1].map(|i| {
                    let len = strides[i] * CVPixelBufferGetHeightOfPlane(buffer, i);
                    std::slice::from_raw_parts_mut(bases[i].cast::<u8>(), len)
                });
                run(planes, strides)
            });
        CVPixelBufferUnlockBaseAddress(buffer, flags);
        result
    }
}

pub fn size(buffer: &CVPixelBuffer) -> (u32, u32) {
    (
        CVPixelBufferGetWidth(buffer) as u32,
        CVPixelBufferGetHeight(buffer) as u32,
    )
}

/// Tampon zaten tam aralıklı NV12 ise kopyalamadan verir.
pub fn full_range(native: &NativeBuffer) -> Option<CFRetained<CVPixelBuffer>> {
    let pointer = NonNull::new(native.get_cv_pixel_buffer().cast::<CVPixelBuffer>())?;
    // SAFETY: `native` yaşadıkça işaretçi geçerli; `retain` kendi sayacımızı ekler.
    let buffer = unsafe { CFRetained::retain(pointer) };
    (CVPixelBufferGetPixelFormatType(&buffer) == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)
        .then_some(buffer)
}

/// Yakalanan tamponu kopyalamadan WebRTC'ye verir.
pub fn native(buffer: CFRetained<CVPixelBuffer>) -> NativeBuffer {
    // SAFETY: sahip olduğumuz tek sayaç devredilir.
    unsafe { NativeBuffer::from_cv_pixel_buffer(CFRetained::into_raw(buffer).as_ptr().cast()) }
}

#[cfg(test)]
pub fn luma(buffer: &CVPixelBuffer, x: usize, y: usize) -> u8 {
    with_planes(buffer, |planes, strides| planes[0][y * strides[0] + x]).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_video_range_buffer_survives_the_round_trip() {
        let mut pool = Pool::default();
        let video = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        let captured = pool.buffer(64, 32, video).unwrap();
        with_planes(&captured, |planes, _| {
            planes[0].fill(235);
            planes[1].fill(240);
        })
        .unwrap();
        let native = native(captured);
        assert!(full_range(&native).is_none());
        let i420 = livekit::webrtc::video_frame::BoxVideoBuffer::from(Box::new(native)).to_i420();
        let full = pool.full_range_from(&i420).unwrap();
        with_planes(&full, |planes, _| {
            assert_eq!((planes[0][0], planes[1][0], planes[1][1]), (255, 255, 255));
        })
        .unwrap();
    }

    #[test]
    fn range_expansion_hits_the_ends() {
        assert_eq!(
            [16, 128, 240].map(full_chroma),
            [1, 128, 255].map(|x: i32| x as u8)
        );
    }
}
