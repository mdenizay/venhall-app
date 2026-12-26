//! Sınırlı görüntü önbelleği: indirme ve çözme arka planda, taşınca en eski atlas'tan da silinir.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use gpui::{App, RenderImage};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, ImageFormat};
use smallvec::SmallVec;

/// Çözülmüş pikseller için üst sınır.
const BUDGET: usize = 48 * 1024 * 1024;
const MAX_SIDE: u32 = 480;
const MAX_FRAMES: usize = 40;

enum Slot {
    Loading,
    Ready(Arc<RenderImage>, usize),
    Failed,
}

#[derive(Default)]
pub struct Images {
    slots: HashMap<String, (Slot, u64)>,
    tick: u64,
    bytes: usize,
}

pub enum Lookup {
    Ready(Arc<RenderImage>),
    Pending,
    /// İlk istek: çağıran indirmeyi başlatır.
    Missing,
    Failed,
}

impl Images {
    pub fn lookup(&mut self, url: &str) -> Lookup {
        self.tick += 1;
        match self.slots.get_mut(url) {
            Some((slot, used)) => {
                *used = self.tick;
                match slot {
                    Slot::Ready(image, _) => Lookup::Ready(image.clone()),
                    Slot::Loading => Lookup::Pending,
                    Slot::Failed => Lookup::Failed,
                }
            }
            None => {
                self.slots
                    .insert(url.to_owned(), (Slot::Loading, self.tick));
                Lookup::Missing
            }
        }
    }

    pub fn finish(&mut self, url: &str, image: Option<(Arc<RenderImage>, usize)>, cx: &mut App) {
        let Some((slot, _)) = self.slots.get_mut(url) else {
            return;
        };
        match image {
            Some((image, size)) => {
                *slot = Slot::Ready(image, size);
                self.bytes += size;
                self.evict(url, cx);
            }
            None => *slot = Slot::Failed,
        }
    }

    fn evict(&mut self, keep: &str, cx: &mut App) {
        while self.bytes > BUDGET {
            let oldest = self
                .slots
                .iter()
                .filter(|(url, (slot, _))| url.as_str() != keep && matches!(slot, Slot::Ready(..)))
                .min_by_key(|(_, (_, used))| *used)
                .map(|(url, _)| url.clone());
            let Some(url) = oldest else { break };
            if let Some((Slot::Ready(image, size), _)) = self.slots.remove(&url) {
                self.bytes -= size;
                cx.drop_image(image, None);
            }
        }
    }

    pub fn clear(&mut self, cx: &mut App) {
        for (_, (slot, _)) in self.slots.drain() {
            if let Slot::Ready(image, _) = slot {
                cx.drop_image(image, None);
            }
        }
        self.bytes = 0;
    }
}

fn bgra(mut frame: image::Frame) -> image::Frame {
    for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    frame
}

/// Arka plan iş parçacığında çağrılır. Dönen sayı çözülmüş bayt miktarıdır.
pub fn decode(bytes: &[u8]) -> Option<(Arc<RenderImage>, usize)> {
    let mut frames: SmallVec<[image::Frame; 1]> = SmallVec::new();
    if image::guess_format(bytes).ok()? == ImageFormat::Gif {
        let decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
        let mut total = 0;
        for frame in decoder.into_frames().take(MAX_FRAMES) {
            let frame = frame.ok()?;
            let size = frame.buffer().as_raw().len();
            total += size;
            // Büyük GIF'te yalnızca baştaki kareler oynar.
            if !frames.is_empty() && total > BUDGET / 6 {
                break;
            }
            frames.push(bgra(frame));
        }
    } else {
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let mut decoded = reader.decode().ok()?;
        if decoded.width() > MAX_SIDE || decoded.height() > MAX_SIDE {
            decoded = decoded.thumbnail(MAX_SIDE, MAX_SIDE);
        }
        frames.push(bgra(image::Frame::new(decoded.into_rgba8())));
    }
    let size = frames.iter().map(|f| f.buffer().as_raw().len()).sum();
    (!frames.is_empty()).then(|| (Arc::new(RenderImage::new(frames)), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_shrinks_large_images_and_swaps_channels() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(960, 960, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let (image, size) = decode(png.get_ref()).unwrap();
        assert_eq!(size, 480 * 480 * 4);
        assert_eq!(&image.as_bytes(0).unwrap()[..3], &[30, 20, 10]);
        assert!(decode(b"not an image").is_none());
    }
}
