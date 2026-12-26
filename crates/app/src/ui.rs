//! Grafit bileşenleri: düğme, simge düğmesi, avatar, menü satırı, anahtar, ipucu.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Div, ElementId, FontWeight, Hsla, MouseButton,
    ObjectFit, Pixels, RenderImage, SharedString, Stateful, Window, canvas, div, img, px, relative,
    svg,
};

use crate::format::initials;
use crate::theme::*;

pub fn icon(name: &str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pl_2().pt_2().child(
            div()
                .font_family(FONT)
                .px_2()
                .py_1()
                .rounded(R_SM)
                .bg(c(BG_POP))
                .border_1()
                .border_color(a(LINE_STRONG))
                .text_size(px(12.))
                .text_color(c(FG))
                .shadow_md()
                .child(self.0.clone()),
        )
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// `.btn`; küçük boy için `.h(px(30.))`, büyük için `.h(px(42.))` eklenir.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
) -> Stateful<Div> {
    let (bg, hover, fg, line) = match kind {
        Kind::Primary => (a_solid(FILL), a_solid(FILL_HOVER), c(WHITE), a(CLEAR)),
        Kind::Secondary => (a_solid(BG_RAISE), a_solid(BG_POP), c(FG), a(LINE_STRONG)),
        Kind::Ghost => (a(CLEAR), a(SEL), c(FG_2), a(CLEAR)),
        Kind::Danger => (a_solid(DANGER_FILL), a_solid(0xc2323a), c(WHITE), a(CLEAR)),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_2()
        .h(px(36.))
        .px(px(14.))
        .rounded(R_MD)
        .border_1()
        .border_color(line)
        .bg(bg)
        .hover(move |s| s.bg(hover))
        .cursor_pointer()
        .text_color(fg)
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

fn a_solid(hex: u32) -> Hsla {
    c(hex)
}

/// `.ib`: 32x32 simge düğmesi.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString> + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded(R_SM)
        .cursor_pointer()
        .hover(|s| s.bg(a(SEL)))
        .tooltip(tooltip(label))
        .child(icon(name, 18., c(FG_2)))
}

#[derive(Clone, Copy, Default)]
pub struct AvatarStyle {
    pub speaking: bool,
    /// Çevrimiçi noktası ve noktanın halka rengi.
    pub presence: Option<(bool, u32)>,
}

pub fn avatar(
    id: &str,
    name: &str,
    image: Option<Arc<RenderImage>>,
    size: f32,
    style: AvatarStyle,
) -> Div {
    let font = match size as u32 {
        0..=20 => 9.,
        21..=24 => 10.,
        25..=32 => 12.,
        33..=40 => 14.,
        41..=56 => 19.,
        _ => 26.,
    };
    let face: AnyElement = match image {
        Some(image) => img(image)
            .size_full()
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div()
            .size_full()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(color_for(id))
            .text_size(px(font))
            .line_height(relative(1.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c(WHITE))
            .child(initials(name))
            .into_any_element(),
    };
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(face)
        .when(style.speaking, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(-4.))
                    .left(px(-4.))
                    .size(px(size + 8.))
                    .rounded_full()
                    .border_2()
                    .border_color(c(ONLINE)),
            )
        })
        .when_some(style.presence, |d, (online, ring)| {
            d.child(
                div()
                    .absolute()
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .size(px(14.))
                    .rounded_full()
                    .border(px(3.))
                    .border_color(c(ring))
                    .bg(if online { c(ONLINE) } else { c(FG_3) }),
            )
        })
}

/// `.switch`
pub fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .relative()
        .w(px(36.))
        .h(px(20.))
        .rounded(px(10.))
        .cursor_pointer()
        .bg(if on { c(FILL) } else { a(LINE_STRONG) })
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if on { 18. } else { 2. }))
                .size(px(16.))
                .rounded_full()
                .bg(c(WHITE)),
        )
}

/// `.check`
pub fn checkbox(on: bool) -> Div {
    div()
        .flex_none()
        .size(px(18.))
        .rounded(px(5.))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .border_color(if on { c(FILL) } else { a(LINE_STRONG) })
        .bg(if on { c(FILL) } else { a(CLEAR) })
        .when(on, |d| d.child(icon("check", 12., c(WHITE))))
}

pub fn badge(count: u32) -> Div {
    div()
        .flex_none()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(5.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(c(DANGER_FILL))
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(c(WHITE))
        .child(count.min(99).to_string())
}

/// `.menu` kutusu.
pub fn menu(width: Pixels) -> Div {
    div()
        .w(width)
        .p(px(6.))
        .flex()
        .flex_col()
        .rounded(R_LG)
        .bg(c(BG_POP))
        .border_1()
        .border_color(a(LINE_STRONG))
        .shadow_xl()
        .text_color(c(FG))
}

/// `.mi`
pub fn menu_item(
    id: impl Into<ElementId>,
    icon_name: &str,
    label: impl Into<SharedString>,
    danger: bool,
) -> Stateful<Div> {
    let color = if danger { c(DANGER) } else { c(FG_2) };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(32.))
        .px_2()
        .rounded(R_SM)
        .cursor_pointer()
        .text_size(px(13.5))
        .text_color(color)
        .hover(move |s| s.bg(if danger { a(DANGER_SOFT) } else { a(SEL) }))
        .child(icon(icon_name, 16., color))
        .child(label.into())
}

pub fn separator() -> Div {
    div().h(px(1.)).mx(px(4.)).my(px(6.)).bg(a(LINE))
}

/// `.over`: küçük büyük harfli başlık (metin çağırandan büyük harfle gelir).
pub fn overline(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(FG_3))
        .child(text.into())
}

/// Ortalanmış boş durum.
pub fn empty_state(icon_name: &str, title: &str, hint: &str) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_8()
        .child(icon(icon_name, 32., c(FG_3)))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_color(c(FG_3))
                .text_size(px(13.))
                .child(hint.to_owned()),
        )
}

/// `.slider`: tıklama ve sürüklemede 0..=1 bildirir.
pub fn slider(
    id: impl Into<ElementId>,
    fraction: f32,
    on_set: impl Fn(&f32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let on_set = Rc::new(on_set);
    let fraction = fraction.clamp(0., 1.);
    let at = |bounds: &Cell<Bounds<Pixels>>, x: Pixels| {
        let b = bounds.get();
        ((x - b.origin.x) / b.size.width.max(px(1.))).clamp(0., 1.)
    };
    let (measure, down, drag) = (bounds.clone(), bounds.clone(), bounds);
    let on_drag = on_set.clone();
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(20.))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(a(LINE_STRONG))
                .child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(c(ACCENT)),
                ),
        )
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(relative(fraction))
                .ml(px(-8.))
                .size(px(16.))
                .rounded_full()
                .bg(c(WHITE))
                .shadow_sm(),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            on_set(&at(&down, event.position.x), window, cx)
        })
        .on_mouse_move(move |event, window, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                on_drag(&at(&drag, event.position.x), window, cx)
            }
        })
}
