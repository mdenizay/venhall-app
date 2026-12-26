//! macOS'ta `paint_surface` yolunu rengi bilinen sentetik bir 420f kareyle dener:
//! renkler ve yuvarlak köşeler çizilen resimden okunur.
//! `cargo run -p venhall --example surface -- <klasör>`

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    mac::run()
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::sync::Arc;

    use gpui::prelude::*;
    use gpui::{Context, Entity, HeadlessAppContext, Window, div, px, rgb, size};
    use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
        CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
        kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    };
    use venhall::assets::Assets;
    use venhall::backend::demo::Demo;
    use venhall::video_view::VideoView;
    use venhall::voice::{Feed, Picture, VideoImage, VideoKind};

    const W: usize = 320;
    const H: usize = 180;
    const BEHIND: u32 = 0x203040;
    /// Çeyrekler: (Y, Cb, Cr) ve beklenen RGB (BT.601, tam aralık).
    const QUADS: [([u8; 3], [u8; 3]); 4] = [
        ([76, 85, 255], [254, 0, 0]),
        ([150, 44, 21], [0, 255, 0]),
        ([29, 255, 107], [0, 0, 254]),
        ([128, 128, 128], [128, 128, 128]),
    ];

    fn frame() -> VideoImage {
        let empty = CFDictionary::<CFString, CFType>::empty();
        // SAFETY: çerçeve sabitleri, belgelenen değer türleriyle.
        let attributes = unsafe {
            CFDictionary::<CFString, CFType>::from_slices(
                &[
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                ],
                &[
                    empty.as_ref(),
                    objc2_core_foundation::CFBoolean::new(true).as_ref(),
                ],
            )
        };
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: çıkış işaretçisi geçerli; tamponun tek sahibi biziz; yazarken kilitli.
        let buffer = unsafe {
            CVPixelBufferCreate(
                None,
                W,
                H,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attributes.as_opaque()),
                NonNull::from(&mut out),
            );
            let buffer = CFRetained::from_raw(NonNull::new(out).expect("tampon"));
            let flags = CVPixelBufferLockFlags(0);
            assert_eq!(CVPixelBufferLockBaseAddress(&buffer, flags), 0);
            for (plane, (width, height)) in [(W, H), (W / 2, H / 2)].into_iter().enumerate() {
                let base = CVPixelBufferGetBaseAddressOfPlane(&buffer, plane).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane);
                for y in 0..height {
                    for x in 0..width {
                        let quad = usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2);
                        let [luma, cb, cr] = QUADS[quad].0;
                        if plane == 0 {
                            *base.add(y * stride + x) = luma;
                        } else {
                            *base.add(y * stride + 2 * x) = cb;
                            *base.add(y * stride + 2 * x + 1) = cr;
                        }
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, flags);
            buffer
        };
        VideoImage {
            width: W as u32,
            height: H as u32,
            pixel_buffer: buffer,
        }
    }

    struct Page(Entity<VideoView>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(rgb(BEHIND))
                .p(px(40.))
                .child(div().w(px(320.)).h(px(180.)).child(self.0.clone()))
        }
    }

    pub fn run() -> anyhow::Result<()> {
        let out = PathBuf::from(
            std::env::args()
                .nth(1)
                .ok_or_else(|| anyhow::anyhow!("kullanım: surface <klasör>"))?,
        );
        std::fs::create_dir_all(&out)?;
        let mut cx = HeadlessAppContext::with_platform(
            gpui_platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_platform::current_headless_renderer,
        );
        let window = cx.open_window(size(px(400.), px(260.)), |_, cx| {
            let voice = Demo::new(true).demo_voice();
            let picture = Picture::from_frame(frame()).expect("kare");
            let video = cx.new(|cx| {
                let mut view = VideoView::new(
                    "deneme".into(),
                    VideoKind::Camera,
                    voice,
                    Feed::Still(picture),
                    cx,
                );
                view.set_corners(Some((px(24.), rgb(BEHIND).into())));
                view
            });
            cx.new(|_| Page(video))
        })?;
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into())?;
        image.save(out.join("yuzey.png"))?;

        let scale = image.width() as f32 / 400.;
        let at = |x: f32, y: f32| {
            let p = image.get_pixel((x * scale) as u32, (y * scale) as u32);
            [p[0], p[1], p[2]]
        };
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 4);
        let centres = [(120., 85.), (280., 85.), (120., 175.), (280., 175.)];
        let mut good = true;
        for ((x, y), (_, want)) in centres.into_iter().zip(QUADS) {
            let got = at(x, y);
            println!("({x}, {y}) beklenen {want:?} çizilen {got:?}");
            good &= near(got, want);
        }
        let behind = [0x20, 0x30, 0x40];
        for (x, y) in [(41.5, 41.5), (358.5, 41.5), (41.5, 218.5), (358.5, 218.5)] {
            let got = at(x, y);
            println!("köşe ({x}, {y}) çizilen {got:?}");
            good &= near(got, behind);
        }
        // Kenar ortası yüzeyde kalmalı.
        good &= !near(at(120., 41.5), behind);
        anyhow::ensure!(good, "renk ya da köşe yanlış");
        println!("yüzey yolu doğru");
        Ok(())
    }
}
