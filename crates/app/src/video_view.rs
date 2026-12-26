//! Tek bir görüntü: kendi karesini bekler ve yalnızca kendini yeniden çizer.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, Corners, Hsla, Pixels, Task, Window, canvas,
    point, px, quad, size,
};

use crate::voice::{Feed, Picture, VideoKind, Voice};

pub struct VideoView {
    identity: String,
    kind: VideoKind,
    voice: Rc<dyn Voice>,
    feed: Feed,
    picture: Option<Picture>,
    /// Motora son bildirilen fiziksel boyut.
    size: (u32, u32),
    /// Kenarları kırp (kamera) ya da tamamını sığdır (ekran).
    cover: bool,
    /// Köşe yuvarlama ve arkadaki zemin; `None` ise köşeler düz.
    corners: Option<(Pixels, Hsla)>,
    task: Option<Task<()>>,
}

impl VideoView {
    pub fn new(
        identity: String,
        kind: VideoKind,
        voice: Rc<dyn Voice>,
        feed: Feed,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this: &mut Self, cx| this.drop_picture(cx))
            .detach();
        let picture = match &feed {
            Feed::Still(picture) => Some(picture.clone()),
            Feed::Live(_) => None,
        };
        Self {
            identity,
            kind,
            voice,
            feed,
            picture,
            size: (0, 0),
            cover: kind == VideoKind::Camera,
            corners: None,
            task: None,
        }
    }

    pub fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    pub fn set_corners(&mut self, corners: Option<(Pixels, Hsla)>) {
        self.corners = corners;
    }

    fn drop_picture(&mut self, cx: &mut App) {
        if let Some(Picture::Image(old)) = self.picture.take() {
            cx.drop_image(old, None);
        }
    }

    /// Görünmeyen görüntünün kareleri dönüştürülmez.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        let Feed::Live(slot) = &self.feed else {
            return;
        };
        if !active {
            self.task = None;
            return;
        }
        if self.task.is_some() {
            return;
        }
        let slot = slot.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut seen = 0;
            loop {
                let waiting = slot.clone();
                // Bekleme ve dönüştürme arayüz dışında; arada gelen kareler atlanır.
                let next = cx
                    .background_spawn(async move {
                        waiting.changed(seen).await?;
                        let picture = waiting.take_newer(&mut seen).and_then(Picture::from_frame);
                        Some((seen, picture))
                    })
                    .await;
                let Some((version, picture)) = next else {
                    break;
                };
                seen = version;
                let Some(picture) = picture else {
                    continue;
                };
                let applied = this.update(cx, |this, cx| {
                    let first = this.picture.is_none();
                    this.drop_picture(cx);
                    this.picture = Some(picture);
                    cx.notify();
                    first
                });
                if applied.is_err() {
                    break;
                }
            }
        }));
    }

    fn measured(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        let physical = |v: Pixels| (f32::from(v) * scale).round().max(0.) as u32;
        let next = (physical(bounds.size.width), physical(bounds.size.height));
        if next != self.size && next.0 > 0 && next.1 > 0 {
            self.size = next;
            self.voice
                .set_video_size(&self.identity, self.kind, next.0, next.1);
        }
    }
}

/// Resmin en boy oranını koruyarak `area` içine yerleşimi.
fn fit(area: Bounds<Pixels>, (w, h): (u32, u32), cover: bool) -> Bounds<Pixels> {
    if w == 0 || h == 0 {
        return area;
    }
    let (aw, ah) = (f32::from(area.size.width), f32::from(area.size.height));
    let (sx, sy) = (aw / w as f32, ah / h as f32);
    let scale = if cover { sx.max(sy) } else { sx.min(sy) };
    let (fw, fh) = (w as f32 * scale, h as f32 * scale);
    Bounds::new(
        point(
            area.origin.x + px((aw - fw) / 2.),
            area.origin.y + px((ah - fh) / 2.),
        ),
        size(px(fw), px(fh)),
    )
}

pub(crate) fn paint(
    area: Bounds<Pixels>,
    picture: &Picture,
    cover: bool,
    corners: Option<(Pixels, Hsla)>,
    window: &mut Window,
) {
    let target = fit(area, picture.size(), cover);
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        match picture {
            Picture::Image(image) => {
                let _ =
                    window.paint_image(target, target, Corners::default(), image.clone(), 0, false);
            }
            #[cfg(target_os = "macos")]
            Picture::Surface(frame) => window.paint_surface(target, frame.pixel_buffer.clone()),
        }
        // Yüzeylerin köşe yarıçapı yok: köşeleri zemin rengindeki bir çerçeveyle örteriz.
        if let Some((radius, behind)) = corners {
            window.paint_quad(quad(
                area.dilate(radius),
                radius * 2.,
                gpui::transparent_black(),
                radius,
                behind,
                BorderStyle::Solid,
            ));
        }
    });
}

impl Render for VideoView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let picture = self.picture.clone();
        let (cover, corners) = (self.cover, self.corners);
        canvas(
            move |bounds, window, cx| {
                let scale = window.scale_factor();
                view.update(cx, |this, _| this.measured(bounds, scale));
            },
            move |bounds, _, window, _| {
                if let Some(picture) = &picture {
                    paint(bounds, picture, cover, corners, window);
                }
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contain_letterboxes_and_cover_fills() {
        let area = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(100.)));
        let inside = fit(area, (100, 100), false);
        assert_eq!(
            (inside.origin.x, inside.size.width, inside.size.height),
            (px(50.), px(100.), px(100.))
        );
        let over = fit(area, (100, 100), true);
        assert_eq!(
            (over.origin.y, over.size.width, over.size.height),
            (px(-50.), px(200.), px(200.))
        );
    }
}
