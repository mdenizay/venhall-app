//! Gerçek API: istekler tokio'da koşar, oturum anahtarı yalnızca anahtar zincirinde durur.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::channel::oneshot;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use venhall_client::api::OutgoingMessage;
use venhall_client::session::SessionStore;
use venhall_client::types::{Gif, Me, Message, Server, ServerDetail, VoiceAction, VoiceToken};
use venhall_client::ws::{self, WsEvent};
use venhall_client::{Api, CancellationToken, auth};

use super::{Backend, Task};
use crate::voice::Voice;

pub struct Live {
    handle: Handle,
    base: String,
    store: Arc<dyn SessionStore>,
    api: Arc<Mutex<Option<Api>>>,
    /// İstek 401 alırsa arayüze `Unauthorized` bu kanaldan bildirilir.
    events: Arc<Mutex<Option<UnboundedSender<WsEvent>>>>,
    voice: Rc<dyn Voice>,
}

impl Live {
    pub fn new(
        handle: Handle,
        base: impl Into<String>,
        store: Arc<dyn SessionStore>,
        voice: Rc<dyn Voice>,
    ) -> Self {
        Self {
            handle,
            base: base.into(),
            store,
            api: Arc::default(),
            events: Arc::default(),
            voice,
        }
    }

    fn api(&self) -> Option<Api> {
        self.api.lock().ok().and_then(|api| api.clone())
    }

    fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = Result<T, String>> + Send + 'static,
    ) -> Task<T> {
        let task = self.handle.spawn(future);
        async move { task.await.map_err(|_| "İşlem yarıda kaldı".to_owned())? }.boxed()
    }

    /// Oturum açıkken istek yapar.
    fn call<T, F, Fut>(&self, f: F) -> Task<T>
    where
        T: Send + 'static,
        F: FnOnce(Api) -> Fut,
        Fut: Future<Output = Result<T, venhall_client::ApiError>> + Send + 'static,
    {
        let request = self.api().map(f);
        let events = self.events.clone();
        self.spawn(async move {
            match request {
                Some(request) => request.await.map_err(|e| {
                    if e.is_unauthorized()
                        && let Some(tx) = events.lock().ok().and_then(|tx| tx.clone())
                    {
                        let _ = tx.send(WsEvent::Unauthorized);
                    }
                    e.message
                }),
                None => Err("Oturum kapalı".into()),
            }
        })
    }
}

impl Backend for Live {
    fn restore(&self) -> Task<Option<Me>> {
        let (base, store, slot) = (self.base.clone(), self.store.clone(), self.api.clone());
        self.spawn(async move {
            let loaded = {
                let (store, base) = (store.clone(), base.clone());
                tokio::task::spawn_blocking(move || store.load(&base))
                    .await
                    .map_err(|_| "Oturum okunamadı".to_owned())?
                    .map_err(|e| e.to_string())?
            };
            let Some(token) = loaded else {
                return Ok(None);
            };
            let api = Api::new(&base, token).map_err(|e| e.message)?;
            match api.me().await {
                Ok(me) => {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(api);
                    }
                    Ok(Some(me))
                }
                Err(e) if e.is_unauthorized() => {
                    let _ = tokio::task::spawn_blocking(move || store.clear(&base)).await;
                    Ok(None)
                }
                Err(e) => Err(e.message),
            }
        })
    }

    fn login(&self, cancel: CancellationToken, open: oneshot::Sender<String>) -> Task<Me> {
        let (base, store, slot) = (self.base.clone(), self.store.clone(), self.api.clone());
        self.spawn(async move {
            let token = auth::login(
                &base,
                move |url| {
                    open.send(url.to_owned())
                        .map_err(|_| std::io::Error::other("pencere kapandı"))
                },
                cancel,
            )
            .await
            .map_err(|e| e.to_string())?;
            let api = Api::new(&base, token.clone()).map_err(|e| e.message)?;
            let me = api.me().await.map_err(|e| e.message)?;
            // Saklanamazsa oturum yalnızca bu çalıştırma boyunca sürer.
            let _ = tokio::task::spawn_blocking(move || store.save(&base, &token)).await;
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(api);
            }
            Ok(me)
        })
    }

    fn logout(&self) -> Task<()> {
        let (base, store) = (self.base.clone(), self.store.clone());
        let api = self.api.lock().ok().and_then(|mut api| api.take());
        self.spawn(async move {
            if let Some(api) = api {
                // Sunucuya ulaşılamasa da yerel anahtar silinir.
                let _ = api.logout().await;
            }
            tokio::task::spawn_blocking(move || store.clear(&base))
                .await
                .map_err(|_| "Oturum silinemedi".to_owned())?
                .map_err(|e| e.to_string())
        })
    }

    fn connect(&self) -> Option<UnboundedReceiver<WsEvent>> {
        let api = self.api()?;
        let mut inner = ws::connect(&self.handle, &api);
        let (tx, rx) = unbounded_channel();
        // Arayüz alıcıyı bırakınca iletme görevi biter.
        if let Ok(mut events) = self.events.lock() {
            *events = Some(tx.clone());
        }
        self.handle.spawn(async move {
            loop {
                tokio::select! {
                    () = tx.closed() => break,
                    event = inner.recv() => match event {
                        Some(event) => if tx.send(event).is_err() { break },
                        None => break,
                    },
                }
            }
        });
        Some(rx)
    }

    fn servers(&self) -> Task<Vec<Server>> {
        self.call(|api| async move { api.servers().await })
    }

    fn server(&self, server_id: &str) -> Task<ServerDetail> {
        let id = server_id.to_owned();
        self.call(|api| async move { api.server(&id).await })
    }

    fn messages(&self, channel_id: &str, before: Option<&str>, limit: u32) -> Task<Vec<Message>> {
        let (id, before) = (channel_id.to_owned(), before.map(str::to_owned));
        self.call(move |api| async move { api.messages(&id, before.as_deref(), limit).await })
    }

    fn send(&self, channel_id: &str, message: OutgoingMessage) -> Task<Message> {
        let id = channel_id.to_owned();
        self.call(|api| async move { api.send_message(&id, &message).await })
    }

    fn edit(&self, message_id: &str, content: &str) -> Task<Message> {
        let (id, content) = (message_id.to_owned(), content.to_owned());
        self.call(|api| async move { api.edit_message(&id, &content).await })
    }

    fn delete(&self, message_id: &str) -> Task<()> {
        let id = message_id.to_owned();
        self.call(|api| async move { api.delete_message(&id).await })
    }

    fn react(&self, message_id: &str, emoji: &str, add: bool) -> Task<Message> {
        let (id, emoji) = (message_id.to_owned(), emoji.to_owned());
        self.call(move |api| async move {
            if add {
                api.add_reaction(&id, &emoji).await
            } else {
                api.remove_reaction(&id, &emoji).await
            }
        })
    }

    fn gifs(&self, query: &str) -> Task<Option<Vec<Gif>>> {
        let query = query.to_owned();
        self.call(|api| async move {
            match api.gifs(&query).await {
                Ok(gifs) => Ok(Some(gifs)),
                Err(e) if e.status == Some(404) => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    fn image(&self, url: &str) -> Task<Vec<u8>> {
        let url = url.to_owned();
        self.call(|api| async move { api.image(&url).await })
    }

    fn voice_token(&self, channel_id: &str) -> Task<VoiceToken> {
        let id = channel_id.to_owned();
        self.call(|api| async move { api.voice_token(&id).await })
    }

    fn moderate(&self, channel_id: &str, user_id: &str, action: VoiceAction) -> Task<()> {
        let (channel, user) = (channel_id.to_owned(), user_id.to_owned());
        self.call(move |api| async move { api.moderate_voice(&channel, &user, action).await })
    }

    fn voice(&self) -> Rc<dyn Voice> {
        self.voice.clone()
    }
}
