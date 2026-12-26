//! Paylaşılan sözleşmedeki (`schemas.ts`) metin kuralları.

/// Sunucu sınırı; JavaScript `string.length` (UTF-16 birimi) ile sayılır.
pub const MESSAGE_MAX: usize = 2000;
pub const EMOJI_MAX: usize = 32;
const GIF_URL_MAX: usize = 500;

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `String.prototype.trim` davranışı (Rust'ınkinden U+0085 ve U+FEFF farkı var).
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentError {
    Empty,
    TooLong,
}

impl ContentError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Mesaj boş olamaz",
            Self::TooLong => "Mesaj en çok 2000 karakter olabilir",
        }
    }
}

/// Gönderilecek (kırpılmış) metni döndürür.
pub fn validate_content(text: &str) -> Result<&str, ContentError> {
    let text = js_trim(text);
    match utf16_len(text) {
        0 => Err(ContentError::Empty),
        n if n > MESSAGE_MAX => Err(ContentError::TooLong),
        _ => Ok(text),
    }
}

/// Mesajın tamamı Giphy medya adresiyse görsel olarak gösterilir (`isGifUrl`).
pub fn is_gif_url(content: &str) -> bool {
    if utf16_len(content) > GIF_URL_MAX || content.contains("..") {
        return false;
    }
    let Some(rest) = content.strip_prefix("https://media") else {
        return false;
    };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let Some(path) = rest.strip_prefix(".giphy.com/media/") else {
        return false;
    };
    let Some(stem) = path
        .strip_suffix(".gif")
        .or_else(|| path.strip_suffix(".webp"))
    else {
        return false;
    };
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.=-/".contains(&b))
}
