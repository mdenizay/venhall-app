//! Grafit koyu teması: web'deki `grafit.css` token'larının karşılıkları.

use gpui::{App, Hsla, Pixels, Rgba, px, rgb, rgba};
use gpui_component::theme::{Theme, ThemeMode};

pub const FONT: &str = "Geist";
pub const MONO: &str = "Geist Mono";

pub const BG_APP: u32 = 0x09090b;
pub const BG_SIDE: u32 = 0x0f1012;
pub const BG_MAIN: u32 = 0x131417;
pub const BG_RAISE: u32 = 0x1a1b1f;
pub const BG_POP: u32 = 0x1d1e23;
pub const BG_INPUT: u32 = 0x0f1012;
pub const FG: u32 = 0xededf0;
pub const FG_2: u32 = 0xa1a2ab;
pub const FG_3: u32 = 0x83858e;
pub const ACCENT: u32 = 0x7c6cf5;
pub const ACCENT_INK: u32 = 0xab9fff;
pub const FILL: u32 = 0x6c5ce7;
pub const FILL_HOVER: u32 = 0x5b4bdc;
pub const DANGER: u32 = 0xf0525a;
pub const DANGER_FILL: u32 = 0xd93a42;
pub const ONLINE: u32 = 0x3ecf8e;
pub const IDLE: u32 = 0xf0a020;
pub const WHITE: u32 = 0xffffff;

// Yarı saydam token'lar: 0xRRGGBBAA
pub const LINE: u32 = 0xffffff12;
pub const LINE_STRONG: u32 = 0xffffff1f;
pub const HOVER: u32 = 0xffffff09;
pub const SEL: u32 = 0xffffff13;
pub const ACCENT_SOFT: u32 = 0x7c6cf529;
pub const DANGER_SOFT: u32 = 0xf0525a26;
pub const ONLINE_SOFT: u32 = 0x3ecf8e24;
pub const IDLE_SOFT: u32 = 0xf0a02024;
pub const OVERLAY: u32 = 0x00000099;
pub const CLEAR: u32 = 0x00000000;

pub const R_XS: Pixels = px(4.);
pub const R_SM: Pixels = px(6.);
pub const R_MD: Pixels = px(8.);
pub const R_LG: Pixels = px(10.);
pub const R_XL: Pixels = px(14.);
pub const R_SRV: Pixels = px(12.);

pub const ROW: Pixels = px(32.);
pub const RAIL_W: Pixels = px(68.);
pub const SIDE_W: Pixels = px(244.);
pub const MEMBERS_W: Pixels = px(244.);
pub const HEADER_H: Pixels = px(52.);

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn a(hex: u32) -> Hsla {
    rgba(hex).into()
}

/// Web'deki `colorFor`: kimlikten sabit avatar rengi.
pub fn color_for(id: &str) -> Rgba {
    const COLORS: [u32; 5] = [FILL, ACCENT, 0x1f9d68, DANGER_FILL, FILL_HOVER];
    let mut hash = 0u32;
    for ch in id.chars() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as u32);
    }
    rgb(COLORS[(hash % COLORS.len() as u32) as usize])
}

/// Metin girişleri gpui-component temasını kullanır; token'larla eşitlenir.
pub fn install(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.font_family = FONT.into();
    theme.mono_font_family = MONO.into();
    theme.font_size = px(14.);
    theme.radius = R_MD;
    let colors = &mut theme.colors;
    colors.background = c(BG_INPUT);
    colors.foreground = c(FG);
    colors.muted = c(BG_RAISE);
    colors.muted_foreground = c(FG_3);
    colors.border = a(LINE_STRONG);
    colors.input = a(LINE_STRONG);
    colors.ring = c(ACCENT);
    colors.caret = c(FG);
    colors.selection = a(0x7c6cf566);
    colors.popover = c(BG_POP);
    colors.popover_foreground = c(FG);
    colors.accent = a(SEL);
    colors.accent_foreground = c(FG);
    colors.primary = c(FILL);
    colors.primary_foreground = c(WHITE);
    colors.scrollbar = a(CLEAR);
    colors.scrollbar_thumb = a(LINE_STRONG);
    colors.scrollbar_thumb_hover = c(FG_3);
}
