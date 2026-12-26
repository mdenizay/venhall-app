# Venhall

[Venhall](https://venhall.com) sesli sohbetinin yerel masaüstü uygulaması. macOS ve Windows için, tamamen Rust.
İçinde tarayıcı motoru yok; arayüz ekran kartında [GPUI](https://www.gpui.rs) ile çizilir.

- Sesli kanallar, ekran paylaşımı, kamera
- Klavye tıklamalarını hedefleyen mikrofon filtresi: Kapalı, Standart, Güçlü
- Bas-konuş ve uygulama arka plandayken de çalışan kısayollar
- Metin kanalları: yanıt, tepki, GIF

## Kurulum

[Son sürüm](../../releases/latest) sayfasından indir:

- **macOS 12.3+**: `.dmg` (Apple Silicon ve Intel)
- **Windows 10+ (x64)**: `.exe`. Kurulum dosyası henüz imzalı olmadığı için SmartScreen uyarı gösterebilir.

Giriş tarayıcıda, mevcut Venhall hesabınla yapılır.

## Geliştirme

Gerekenler: güncel kararlı Rust; macOS'ta Xcode, Windows'ta Visual Studio C++ araçları. İlk derleme
WebRTC paketini (yaklaşık 270 MB) indirir.

```sh
cargo run -p venhall
cargo test --workspace
```

Mimari: [docs/architecture.md](docs/architecture.md).

## Sürüm çıkarma

Sürüm numarasını `Cargo.toml` ve `packaging/Packager.toml` içinde yükselt, `v<sürüm>` etiketini gönder.
GitHub Actions iki platformu derler, macOS paketini imzalayıp noterler ve ikisi de başarılıysa yayınlar.

## Lisans

[MIT](LICENSE)
