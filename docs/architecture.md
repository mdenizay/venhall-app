# Mimari

Venhall'ın yerel masaüstü istemcisi: macOS ve Windows, tamamen Rust, webview yok.
Arayüz metinleri Türkçe; kod ve tanımlayıcılar İngilizce; yorumlar kısa ve Türkçe.

## Kapsam

Var: tarayıcıdan giriş, sunucu ve kanal listesi, sesli sohbet, ekran paylaşımı, kamera, metin
kanalları (yanıt, tepki, GIF), bas-konuş, genel kısayollar, gürültü filtresi.
Yok: D&D (`campaign` alanı dolu ses kanalları hiç gösterilmez), ortak müzik.

## Katmanlar

| Crate | İş | Bağımlı olamaz |
| --- | --- | --- |
| `crates/dsp` | Mikrofon filtresi | diğer crate'ler |
| `crates/dsp-wasm` | Filtrenin web sürümü | `dsp` dışındakiler |
| `crates/client` | Venhall API'si, WebSocket, giriş, oturum saklama, durum | gpui, livekit |
| `crates/voice` | LiveKit odası, ses hattı, ekran ve kamera | gpui, `client` |
| `crates/app` | GPUI arayüzü, kısayollar, ayarlar, paketleme | |

`client` ve `voice` tokio üzerinde çalışır; arayüz tek bir runtime kurup `Handle` verir. Arayüze
yalnızca kanal üzerinden olay gider. Ses geri çağrılarında kilit, ayırma ve G/Ç yapılmaz.

## `client`

- `Api::new(base_url, token)`: tipli REST çağrıları; hata `ApiError { status, message }`.
- `auth::login(base_url, open_browser) -> Token`: PKCE + `127.0.0.1` geri dönüşü, 3 dakika sınır, iptal edilebilir.
- `session::SessionStore`: oturum saklama arayüzü; `KeychainStore` işletim sistemi anahtar zinciri, `MemoryStore` test ve demo için.
- `ws::connect(..) -> Receiver<WsEvent>`: ping, artan aralıkla yeniden bağlanma; `Connected` olayında
  arayüz veriyi baştan çeker. Bilinmeyen olaylar yok sayılır.
- `state::State`: olaylarla güncellenen saf durum; `visible_channels()` D&D odalarını eler.

## `voice`

`VoiceEngine::new(Handle, VoiceConfig) -> (VoiceEngine, UnboundedReceiver<VoiceEvent>)`. Metotlar beklemez;
sonuç olayla gelir.

- Oda: `join(url, token)` (her çağrı yeniden bağlanır), `leave`, `set_mic(bool)`, `set_mic_standby(bool)` (bas-konuş:
  aygıt açık kalır, ilk hece kesilmez), `set_deafened(bool)`, `shutdown().await`.
- Ses: `set_filter(mode, sensitivity)`, `set_processing(echo, auto_gain)`, `set_input_device`, `set_output_device`
  (`None` = sistem varsayılanı), `set_volume(identity, 0..=2)`, `set_local_mute`, `start_mic_test(monitor)`, `stop_mic_test`.
- Görüntü: `start_screen(ScreenSourceId)`, `stop_screen`, `start_camera(device)`, `stop_camera`,
  `subscribe_video(identity, kind, bool)`, `set_video_size(identity, kind, w, h)`.
- Serbest işlevler: `screen_sources`, `screen_thumbnail`, `cameras` (async, tokio içinde), `permission::{microphone, camera,
  screen, request_screen}`.
- Olaylar: `Status(Idle|Connecting|Connected|Reconnecting|Failed)`, `Local(LocalState)`, `Participants(Vec<Participant>)`
  (tam liste), `Speaking(Vec<identity>)`, `MicLevel`, `VideoAdded/VideoRemoved`, `DevicesChanged`, `InputOpened/OutputOpened`
  (`fallback`: seçilen aygıt yok), `MicStarted { delay_ms }`, `Error(VoiceError)`.
- Kurulamayan bağlantı `Error` ardından `Failed`, sonradan kopan bağlantı `Idle` ve `Error(Disconnected(..))` ile biter.
- Görüntü karesi: her parça için yalnızca son kareyi tutan `VideoSlot`; arayüz çizerken okur, geciken kare atılır.

Mikrofon hattı (48 kHz mono, 10 ms):
`cpal girişi -> halka tampon -> yeniden örnekleme -> APM (yankı) -> venhall-dsp -> kazanç -> kapı -> LiveKit`.
WebRTC'nin gürültü engelleyicisi ve kazancı kapalıdır: kazanç filtreden önce olursa tuş seslerini filtreyi aşacak
kadar yükseltir. Yerine `venhall_dsp::AutoGain` çalışır; düzeyi süren konuşmadan öğrenir ve filtre açıkken yalnızca
konuşmaya uygular (web de aynısını kullanır). Mikrofon, susturulunca 3 saniye sonra kapanır. Çalma hattı uzaktaki
sesleri karıştırır, kişi başı düzeyi uygular, sınırlar ve aynı karışımı yankı engelleyiciye referans olarak verir.

LiveKit uyumu: oda = kanal kimliği, kimlik = kullanıcı kimliği, metadata `{avatarUrl}`, `deafened`
özniteliği `"1"`/`"0"`. Mikrofon yayın izni yoksa kullanıcı sunucuda susturulmuştur.

## Güvenlik

Oturum anahtarı yalnızca anahtar zincirinde durur; günlüğe, adrese ya da ayar dosyasına yazılmaz.
Anahtar yalnızca yapılandırılmış API kaynağına gönderilir. Repo herkese açıktır: sır ve kişisel veri girmez.
