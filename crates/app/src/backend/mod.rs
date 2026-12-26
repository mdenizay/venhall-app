//! Arayüzün sunucuyla konuştuğu tek yer. `live` gerçek API'yi, `demo` bellek verisini kullanır.

pub mod demo;
pub mod live;

use std::rc::Rc;

use futures::channel::oneshot;
use futures::future::BoxFuture;
use tokio::sync::mpsc::UnboundedReceiver;
use venhall_client::CancellationToken;
use venhall_client::api::OutgoingMessage;
use venhall_client::types::{Gif, Me, Message, Server, ServerDetail, VoiceAction, VoiceToken};
use venhall_client::ws::WsEvent;

use crate::voice::Voice;

/// Hata metni kullanıcıya gösterilebilir (Türkçe).
pub type Task<T> = BoxFuture<'static, Result<T, String>>;

pub trait Backend {
    /// Saklı oturum varsa kullanıcıyı döndürür.
    fn restore(&self) -> Task<Option<Me>>;
    /// Tarayıcıda açılacak adres `open` üzerinden bildirilir.
    fn login(&self, cancel: CancellationToken, open: oneshot::Sender<String>) -> Task<Me>;
    fn logout(&self) -> Task<()>;
    /// Canlı olay akışı; bırakılınca bağlantı kapanır.
    fn connect(&self) -> Option<UnboundedReceiver<WsEvent>>;

    fn servers(&self) -> Task<Vec<Server>>;
    fn server(&self, server_id: &str) -> Task<ServerDetail>;
    fn messages(&self, channel_id: &str, before: Option<&str>, limit: u32) -> Task<Vec<Message>>;
    fn send(&self, channel_id: &str, message: OutgoingMessage) -> Task<Message>;
    fn edit(&self, message_id: &str, content: &str) -> Task<Message>;
    fn delete(&self, message_id: &str) -> Task<()>;
    fn react(&self, message_id: &str, emoji: &str, add: bool) -> Task<Message>;
    /// `None`: GIF araması bu sunucuda kapalı.
    fn gifs(&self, query: &str) -> Task<Option<Vec<Gif>>>;
    fn image(&self, url: &str) -> Task<Vec<u8>>;
    fn voice_token(&self, channel_id: &str) -> Task<VoiceToken>;
    fn moderate(&self, channel_id: &str, user_id: &str, action: VoiceAction) -> Task<()>;

    fn voice(&self) -> Rc<dyn Voice>;
}
