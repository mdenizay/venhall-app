use std::fmt;

/// Oturum anahtarı. `Debug` değeri gizler, `Display` ve `Serialize` bilerek yoktur.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// Başlığa konamayacak (boş, boşluklu, ASCII dışı) değeri reddeder.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        let ok = !value.is_empty() && value.len() <= 4096;
        (ok && value.bytes().all(|b| b.is_ascii_graphic())).then_some(Self(value))
    }

    /// Ham değer; yalnızca anahtar zinciri ve `Authorization` başlığı için.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}
