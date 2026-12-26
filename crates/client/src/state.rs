//! Olaylarla güncellenen saf durum; G/Ç yapmaz.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::content::js_trim;
use crate::types::{
    Channel, ChannelType, Me, Member, Message, Server, ServerDetail, ServerEvent, User,
    VoiceParticipant,
};

/// Geçmişi henüz yüklenmemiş kanalda tutulan canlı mesaj sayısı.
const UNLOADED_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingStatus {
    Sending,
    Failed(String),
}

/// Sunucu onayı beklenen mesaj.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub local_id: u64,
    pub content: String,
    pub reply_to: Option<String>,
    pub whisper_to: Option<String>,
    pub status: PendingStatus,
}

#[derive(Debug, Default)]
pub struct Feed {
    server_id: Option<String>,
    /// Eskiden yeniye, kimlikler tekil.
    pub messages: Vec<Message>,
    /// Her zaman `messages`'tan sonra çizilir.
    pub pending: Vec<Pending>,
    /// Daha eski mesaj olabilir.
    pub has_more: bool,
    /// Geçmiş en az bir kez yüklendi.
    pub loaded: bool,
    deleted: HashSet<String>,
}

/// Bir olayın neyi değiştirdiği.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    None,
    /// Sunucu listesindeki bir kayıt.
    Servers,
    /// Kanal, üye, ses ya da çevrimiçilik.
    Server(String),
    /// Birden çok sunucu (çevrimiçilik).
    Presence,
    Messages(String),
    ServerRemoved(String),
    /// Listede olmayan sunucudan olay geldi; `Api::servers` yeniden çekilmeli.
    ServersStale,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MemberGroups<'a> {
    pub online: Vec<&'a Member>,
    pub offline: Vec<&'a Member>,
}

#[derive(Debug, Default)]
pub struct State {
    me: Option<Me>,
    servers: Vec<Server>,
    details: HashMap<String, ServerDetail>,
    feeds: HashMap<String, Feed>,
    next_local_id: u64,
}

/// Mesaj kimlikleri `bigint` metni: önce uzunluk, sonra sözlük sırası.
pub fn compare_ids(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// `localeCompare(.., "tr")` için yaklaşık sıralama anahtarı.
fn turkish_key(text: &str) -> Vec<(u8, u32)> {
    const ALPHABET: &str = "abcçdefgğhıijklmnoöpqrsştuüvwxyz";
    text.chars()
        .map(|c| match c {
            'I' => 'ı',
            'İ' => 'i',
            _ => c.to_lowercase().next().unwrap_or(c),
        })
        .map(|c| match ALPHABET.chars().position(|a| a == c) {
            Some(index) => (2, index as u32),
            None if c.is_numeric() => (1, c as u32),
            None if c.is_alphabetic() => (3, c as u32),
            None => (0, c as u32),
        })
        .collect()
}

impl Feed {
    /// Sıralı ve tekil ekler; silinmiş mesaj geri gelmez.
    fn upsert(&mut self, mut message: Message) {
        if self.deleted.contains(&message.id) {
            return;
        }
        if message
            .reply_to
            .as_ref()
            .is_some_and(|r| self.deleted.contains(&r.id))
        {
            message.reply_to = None;
        }
        match self
            .messages
            .binary_search_by(|m| compare_ids(&m.id, &message.id))
        {
            Ok(index) => self.messages[index] = message,
            Err(index) => self.messages.insert(index, message),
        }
    }

    fn delete(&mut self, id: &str) {
        self.deleted.insert(id.to_owned());
        self.messages.retain(|m| m.id != id);
        for message in &mut self.messages {
            if message.reply_to.as_ref().is_some_and(|r| r.id == id) {
                message.reply_to = None;
            }
        }
    }

    /// Canlı olayla gelen kendi mesajımız, bekleyen kaydı varsa onun yerine geçer.
    fn settle_pending(&mut self, message: &Message) {
        let reply_to = message.reply_to.as_ref().map(|r| r.id.as_str());
        let matched = self.pending.iter().position(|p| {
            p.status == PendingStatus::Sending
                && js_trim(&p.content) == message.content
                && p.reply_to.as_deref() == reply_to
                && (p.whisper_to.is_none() || p.whisper_to == message.whisper_to)
        });
        if let Some(index) = matched {
            self.pending.remove(index);
        }
    }
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn me(&self) -> Option<&Me> {
        self.me.as_ref()
    }

    pub fn set_me(&mut self, me: Me) {
        self.me = Some(me);
    }

    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    /// Listede olmayan sunucuların verisi atılır.
    pub fn set_servers(&mut self, servers: Vec<Server>) {
        let gone: Vec<String> = self
            .details
            .keys()
            .chain(self.servers.iter().map(|s| &s.id))
            .filter(|id| !servers.iter().any(|s| &s.id == *id))
            .cloned()
            .collect();
        for id in gone {
            self.remove_server(&id);
        }
        self.servers = servers;
    }

    pub fn server(&self, server_id: &str) -> Option<&ServerDetail> {
        self.details.get(server_id)
    }

    pub fn set_server_detail(&mut self, mut detail: ServerDetail) {
        detail.channels.sort_by_key(|c| c.position);
        self.feeds.retain(|channel_id, feed| {
            feed.server_id.as_deref() != Some(&detail.id)
                || detail.channels.iter().any(|c| &c.id == channel_id)
        });
        match self.servers.iter_mut().find(|s| s.id == detail.id) {
            Some(server) => *server = detail.server(),
            None => self.servers.push(detail.server()),
        }
        self.details.insert(detail.id.clone(), detail);
    }

    fn remove_server(&mut self, server_id: &str) {
        let detail = self.details.remove(server_id);
        self.servers.retain(|s| s.id != server_id);
        self.feeds.retain(|channel_id, feed| {
            feed.server_id.as_deref() != Some(server_id)
                && !detail
                    .as_ref()
                    .is_some_and(|d| d.channels.iter().any(|c| &c.id == channel_id))
        });
    }

    /// Metin ve ses kanalları, `position` sırasıyla; D&D ses odaları ve bilinmeyen türler hariç.
    pub fn visible_channels(&self, server_id: &str) -> Vec<&Channel> {
        let Some(detail) = self.details.get(server_id) else {
            return Vec::new();
        };
        detail
            .channels
            .iter()
            .filter(|c| match c.kind {
                ChannelType::Text => true,
                ChannelType::Voice => !c.has_campaign,
                ChannelType::Unknown => false,
            })
            .collect()
    }

    pub fn voice_participants(&self, server_id: &str, channel_id: &str) -> &[VoiceParticipant] {
        self.details
            .get(server_id)
            .and_then(|d| d.voice.get(channel_id))
            .map_or(&[], Vec::as_slice)
    }

    pub fn member(&self, server_id: &str, user_id: &str) -> Option<&Member> {
        self.details
            .get(server_id)?
            .members
            .iter()
            .find(|m| m.user.id == user_id)
    }

    /// Web üye listesi: rol (yüksek önce), sonra ad. Oturum sahibi her zaman çevrimiçi.
    pub fn member_groups(&self, server_id: &str) -> MemberGroups<'_> {
        let mut groups = MemberGroups::default();
        let Some(detail) = self.details.get(server_id) else {
            return groups;
        };
        let me = self.me.as_ref().map(|m| m.id.as_str());
        let mut members: Vec<&Member> = detail.members.iter().collect();
        members.sort_by_cached_key(|m| {
            (
                std::cmp::Reverse(m.role.rank()),
                turkish_key(m.display_name()),
            )
        });
        for member in members {
            if member.online || Some(member.user.id.as_str()) == me {
                groups.online.push(member);
            } else {
                groups.offline.push(member);
            }
        }
        groups
    }

    pub fn feed(&self, channel_id: &str) -> Option<&Feed> {
        self.feeds.get(channel_id)
    }

    /// Sayfalamada `before` değeri.
    pub fn oldest_id(&self, channel_id: &str) -> Option<&str> {
        let feed = self.feeds.get(channel_id)?;
        feed.messages.first().map(|m| m.id.as_str())
    }

    fn feed_mut(&mut self, channel_id: &str) -> &mut Feed {
        let server_id = self
            .details
            .values()
            .find(|d| d.channels.iter().any(|c| c.id == channel_id))
            .map(|d| d.id.clone());
        let feed = self.feeds.entry(channel_id.to_owned()).or_default();
        if server_id.is_some() {
            feed.server_id = server_id;
        }
        feed
    }

    /// En yeni sayfa (`before` olmadan): ilk yükleme ve yeniden bağlanma sonrası.
    ///
    /// Sayfanın kapsadığı aralıkta olup sayfada bulunmayan mesajlar silinmiş sayılır;
    /// sayfadan yeni olanlar (istek sırasında gelenler) korunur.
    pub fn set_latest(&mut self, channel_id: &str, page: Vec<Message>, limit: u32) {
        let full = page.len() >= limit as usize;
        let feed = self.feed_mut(channel_id);
        let oldest = page.iter().map(|m| &m.id).min_by(|a, b| compare_ids(a, b));
        let newest = page.iter().map(|m| &m.id).max_by(|a, b| compare_ids(a, b));
        let mut older_kept = false;
        match (oldest, newest) {
            (Some(oldest), Some(newest)) => {
                // Eski sayfalar ancak arada boşluk yoksa korunur.
                let contiguous = full && feed.messages.iter().any(|m| &m.id == oldest);
                feed.messages.retain(|m| {
                    if compare_ids(&m.id, newest) == Ordering::Greater {
                        true
                    } else {
                        let keep = contiguous && compare_ids(&m.id, oldest) == Ordering::Less;
                        older_kept |= keep;
                        keep
                    }
                });
            }
            _ if feed.loaded => feed.messages.clear(),
            _ => {}
        }
        if !older_kept {
            feed.has_more = full;
        }
        feed.loaded = true;
        for message in page {
            feed.upsert(message);
        }
    }

    /// `before` ile istenen daha eski sayfa.
    pub fn prepend_older(&mut self, channel_id: &str, page: Vec<Message>, limit: u32) {
        let feed = self.feed_mut(channel_id);
        feed.has_more = page.len() >= limit as usize;
        for message in page {
            // Canlı olayla güncellenmiş kopya sayfadakinden yenidir.
            if !feed.messages.iter().any(|m| m.id == message.id) {
                feed.upsert(message);
            }
        }
    }

    /// REST yanıtındaki güncel mesaj (düzenleme, tepki).
    pub fn apply_message(&mut self, message: Message) {
        if let Some(feed) = self.feeds.get_mut(&message.channel_id)
            && feed.messages.iter().any(|m| m.id == message.id)
        {
            feed.upsert(message);
        }
    }

    /// Silme isteği başarılı olunca.
    pub fn remove_message(&mut self, channel_id: &str, message_id: &str) {
        self.feed_mut(channel_id).delete(message_id);
    }

    /// Gönderilen mesajı hemen gösterir; dönen kimlik `confirm`/`fail` için.
    pub fn add_pending(
        &mut self,
        channel_id: &str,
        content: &str,
        reply_to: Option<String>,
        whisper_to: Option<String>,
    ) -> u64 {
        self.next_local_id += 1;
        let local_id = self.next_local_id;
        self.feed_mut(channel_id).pending.push(Pending {
            local_id,
            content: content.to_owned(),
            reply_to,
            whisper_to,
            status: PendingStatus::Sending,
        });
        local_id
    }

    /// `send_message` yanıtı. Olay önce geldiyse mesaj yinelenmez.
    pub fn confirm_pending(&mut self, local_id: u64, message: Message) {
        let feed = self.feed_mut(&message.channel_id);
        feed.pending.retain(|p| p.local_id != local_id);
        feed.upsert(message);
    }

    pub fn fail_pending(&mut self, local_id: u64, error: &str) {
        let pending = self.feeds.values_mut().flat_map(|f| &mut f.pending);
        if let Some(p) = pending.into_iter().find(|p| p.local_id == local_id) {
            p.status = PendingStatus::Failed(error.to_owned());
        }
    }

    /// Başarısız mesajı kaldırır (vazgeçme ya da yeniden deneme öncesi).
    pub fn remove_pending(&mut self, local_id: u64) {
        for feed in self.feeds.values_mut() {
            feed.pending.retain(|p| p.local_id != local_id);
        }
    }

    pub fn apply(&mut self, event: &ServerEvent) -> Change {
        use ServerEvent as E;
        match event {
            E::Ready { .. } | E::Pong | E::Unknown => Change::None,
            E::MessageCreated { server_id, message } => {
                let mine = self.me.as_ref().is_some_and(|m| m.id == message.author.id);
                let feed = self.feed_mut(&message.channel_id);
                feed.server_id = Some(server_id.clone());
                // Onaylanmış mesajın yankısı aynı metinli sıradaki kaydı düşürmesin.
                if mine && !feed.messages.iter().any(|m| m.id == message.id) {
                    feed.settle_pending(message);
                }
                feed.upsert((**message).clone());
                if !feed.loaded && feed.messages.len() > UNLOADED_LIMIT {
                    feed.messages.remove(0);
                }
                Change::Messages(message.channel_id.clone())
            }
            E::MessageUpdated { message, .. } => {
                let Some(feed) = self.feeds.get_mut(&message.channel_id) else {
                    return Change::None;
                };
                // Yüklenmemiş eski bir mesaj araya boşlukla eklenmesin.
                let older_than_loaded = feed.has_more
                    && feed
                        .messages
                        .first()
                        .is_some_and(|m| compare_ids(&message.id, &m.id) == Ordering::Less);
                if older_than_loaded {
                    return Change::None;
                }
                feed.upsert((**message).clone());
                Change::Messages(message.channel_id.clone())
            }
            E::MessageDeleted {
                server_id,
                channel_id,
                id,
            } => {
                let feed = self.feed_mut(channel_id);
                feed.server_id = Some(server_id.clone());
                feed.delete(id);
                Change::Messages(channel_id.clone())
            }
            E::ChannelCreated { channel } => self.detail(&channel.server_id, |d| {
                d.channels.retain(|c| c.id != channel.id);
                d.channels.push(channel.clone());
                d.channels.sort_by_key(|c| c.position);
            }),
            E::ChannelUpdated { channel } => self.detail(&channel.server_id, |d| {
                if let Some(c) = d.channels.iter_mut().find(|c| c.id == channel.id) {
                    *c = channel.clone();
                }
                d.channels.sort_by_key(|c| c.position);
            }),
            E::ChannelDeleted { server_id, id } => {
                self.feeds.remove(id);
                self.detail(server_id, |d| {
                    d.channels.retain(|c| &c.id != id);
                    d.voice.remove(id);
                })
            }
            E::MemberJoined { server_id, member } => self.detail(server_id, |d| {
                d.members.retain(|m| m.user.id != member.user.id);
                d.members.push(member.clone());
            }),
            E::MemberUpdated { server_id, member } => {
                self.patch_authors(server_id, &member.user);
                self.detail(server_id, |d| {
                    if let Some(m) = d.members.iter_mut().find(|m| m.user.id == member.user.id) {
                        *m = member.clone();
                    }
                })
            }
            E::MemberLeft { server_id, user_id } => self.detail(server_id, |d| {
                d.members.retain(|m| &m.user.id != user_id);
            }),
            E::ServerUpdated { server } => {
                let Some(known) = self.servers.iter_mut().find(|s| s.id == server.id) else {
                    return Change::ServersStale;
                };
                *known = server.clone();
                if let Some(d) = self.details.get_mut(&server.id) {
                    d.name.clone_from(&server.name);
                    d.owner_id.clone_from(&server.owner_id);
                }
                Change::Servers
            }
            E::ServerRemoved { id } => {
                self.remove_server(id);
                Change::ServerRemoved(id.clone())
            }
            E::VoiceState {
                server_id,
                channel_id,
                participants,
            } => self.detail(server_id, |d| {
                d.voice.insert(channel_id.clone(), participants.clone());
            }),
            E::Presence { user_id, online } => {
                let mut change = Change::None;
                let members = self.details.values_mut().flat_map(|d| &mut d.members);
                for member in members.filter(|m| &m.user.id == user_id) {
                    member.online = *online;
                    change = Change::Presence;
                }
                change
            }
        }
    }

    fn detail(&mut self, server_id: &str, patch: impl FnOnce(&mut ServerDetail)) -> Change {
        match self.details.get_mut(server_id) {
            Some(detail) => {
                patch(detail);
                Change::Server(server_id.to_owned())
            }
            None if self.servers.iter().any(|s| s.id == server_id) => Change::None,
            None => Change::ServersStale,
        }
    }

    /// Fotoğraf ya da ad değişince yüklü mesajların yazarı da güncellenir.
    fn patch_authors(&mut self, server_id: &str, user: &User) {
        let feeds = self
            .feeds
            .values_mut()
            .filter(|f| f.server_id.as_deref() == Some(server_id));
        for message in feeds.flat_map(|f| &mut f.messages) {
            if message.author.id == user.id {
                message.author = user.clone();
            }
            if let Some(reply) = &mut message.reply_to
                && reply.author.id == user.id
            {
                reply.author = user.clone();
            }
        }
    }
}
