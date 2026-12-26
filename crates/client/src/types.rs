//! Sözleşme tipleri. Bilinmeyen alanlar yok sayılır, bilinmeyen enum değerleri `Unknown` olur.

use std::collections::HashMap;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};

use crate::content::is_gif_url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Admin,
    Member,
    #[serde(other)]
    Unknown,
}

impl Role {
    /// `ROLE_RANK`; bilinmeyen rol yetkisiz sayılır.
    pub fn rank(self) -> u8 {
        match self {
            Self::Owner => 2,
            Self::Admin => 1,
            Self::Member | Self::Unknown => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelType {
    Text,
    Voice,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub username: Option<String>,
    /// Göreli (`/api/avatars/..`) ya da tam adres; `Api::image` ikisini de alır.
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub is_admin: bool,
    #[serde(default)]
    pub has_avatar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub server_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ChannelType,
    #[serde(default)]
    pub position: i64,
    /// D&D kampanyası var mı; içeriği okunmaz.
    #[serde(default, rename = "campaign", deserialize_with = "present")]
    pub has_campaign: bool,
}

fn present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Option::<IgnoredAny>::deserialize(d)?.is_some())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub user: User,
    #[serde(default)]
    pub nickname: Option<String>,
    pub role: Role,
    #[serde(default)]
    pub joined_at: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub has_server_avatar: bool,
}

impl Member {
    /// Sunucuda görünen ad.
    pub fn display_name(&self) -> &str {
        self.nickname.as_deref().unwrap_or(&self.user.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceParticipant {
    pub user_id: String,
    #[serde(default)]
    pub server_muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDetail {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub created_at: String,
    pub my_role: Role,
    pub channels: Vec<Channel>,
    pub members: Vec<Member>,
    /// Kanal kimliği → katılımcılar.
    #[serde(default)]
    pub voice: HashMap<String, Vec<VoiceParticipant>>,
}

impl ServerDetail {
    pub fn server(&self) -> Server {
        Server {
            id: self.id.clone(),
            name: self.name.clone(),
            owner_id: self.owner_id.clone(),
            created_at: self.created_at.clone(),
        }
    }
}

/// Şekli tanınmayan D&D içeriği mesajın tamamını düşürmesin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Payload<T> {
    Known(T),
    Unknown(Ignored),
}

/// İçeriği atılan değer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ignored;

impl<'de> Deserialize<'de> for Ignored {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        IgnoredAny::deserialize(d)?;
        Ok(Self)
    }
}

impl<T> Payload<T> {
    pub fn known(&self) -> Option<&T> {
        match self {
            Self::Known(value) => Some(value),
            Self::Unknown(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiceGroup {
    pub count: i64,
    pub sides: i64,
    /// 1 ya da -1.
    pub sign: i64,
    pub rolls: Vec<i64>,
    #[serde(default)]
    pub dropped: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RollResult {
    pub expr: String,
    #[serde(default)]
    pub groups: Vec<DiceGroup>,
    #[serde(default)]
    pub modifier: i64,
    pub total: i64,
    #[serde(default)]
    pub label: Option<String>,
    /// `normal`, `advantage`, `disadvantage`.
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ActivityActor {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ActivitySubject {
    /// `character` ya da `stash`.
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ActivityItem {
    pub name: String,
    pub qty: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Coins {
    pub cp: i64,
    pub sp: i64,
    pub ep: i64,
    pub gp: i64,
    pub pp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Activity {
    pub actor: ActivityActor,
    pub subject: ActivitySubject,
    /// `added`, `removed`, `coins`, `starting`.
    pub kind: String,
    #[serde(default)]
    pub items: Vec<ActivityItem>,
    #[serde(default)]
    pub coins: Coins,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpellCard {
    pub name: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReplyPreview {
    pub id: String,
    pub author: User,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    pub emoji: String,
    pub user_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub author: User,
    pub content: String,
    #[serde(default)]
    pub roll: Option<Payload<RollResult>>,
    #[serde(default)]
    pub activity: Option<Payload<Activity>>,
    #[serde(default)]
    pub spell: Option<Payload<SpellCard>>,
    /// Gizli zar: yalnızca atan görür.
    #[serde(default)]
    pub secret: bool,
    /// Fısıltı alıcısının kimliği.
    #[serde(default)]
    pub whisper_to: Option<String>,
    #[serde(default)]
    pub reply_to: Option<ReplyPreview>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    pub created_at: String,
    #[serde(default)]
    pub edited_at: Option<String>,
}

/// Mesajın nasıl çizileceği.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageBody<'a> {
    Text(&'a str),
    Gif(&'a str),
    Roll(&'a RollResult),
    Activity(&'a Activity),
    Spell(&'a SpellCard),
    /// Bu sürümün tanımadığı içerik; atlanabilir.
    Unsupported,
}

/// `Public` olmayan mesaj arayüzde mutlaka işaretlenmeli.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility<'a> {
    Public,
    /// Yalnızca yazar görür.
    Secret,
    /// Yalnızca yazar ve `to` görür.
    Whisper {
        to: &'a str,
    },
}

impl Message {
    pub fn body(&self) -> MessageBody<'_> {
        if let Some(roll) = &self.roll {
            return roll
                .known()
                .map_or(MessageBody::Unsupported, MessageBody::Roll);
        }
        if let Some(spell) = &self.spell {
            return spell
                .known()
                .map_or(MessageBody::Unsupported, MessageBody::Spell);
        }
        if let Some(activity) = &self.activity {
            return activity
                .known()
                .map_or(MessageBody::Unsupported, MessageBody::Activity);
        }
        if is_gif_url(&self.content) {
            MessageBody::Gif(&self.content)
        } else {
            MessageBody::Text(&self.content)
        }
    }

    pub fn visibility(&self) -> Visibility<'_> {
        match &self.whisper_to {
            _ if self.secret => Visibility::Secret,
            Some(to) => Visibility::Whisper { to },
            None => Visibility::Public,
        }
    }

    /// Web'deki `canEdit` kuralı: kendi düz metin mesajı.
    pub fn can_edit(&self, me: &str) -> bool {
        self.author.id == me && matches!(self.body(), MessageBody::Text(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gif {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// Mesaj içeriği olarak gönderilir.
    pub url: String,
    pub preview_url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct VoiceToken {
    pub url: String,
    pub token: String,
}

impl std::fmt::Debug for VoiceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceToken")
            .field("url", &self.url)
            .field("token", &"***")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceAction {
    Mute,
    Unmute,
    Disconnect,
}

/// `/api/ws` olayları; D&D ve bilinmeyen olaylar `Unknown` olur.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "t")]
pub enum ServerEvent {
    #[serde(rename = "ready", rename_all = "camelCase")]
    Ready { user_id: String },
    #[serde(rename = "pong")]
    Pong,
    #[serde(rename = "message.created", rename_all = "camelCase")]
    MessageCreated {
        server_id: String,
        message: Box<Message>,
    },
    #[serde(rename = "message.updated", rename_all = "camelCase")]
    MessageUpdated {
        server_id: String,
        message: Box<Message>,
    },
    #[serde(rename = "message.deleted", rename_all = "camelCase")]
    MessageDeleted {
        server_id: String,
        channel_id: String,
        id: String,
    },
    #[serde(rename = "channel.created")]
    ChannelCreated { channel: Channel },
    #[serde(rename = "channel.updated")]
    ChannelUpdated { channel: Channel },
    #[serde(rename = "channel.deleted", rename_all = "camelCase")]
    ChannelDeleted { server_id: String, id: String },
    #[serde(rename = "member.joined", rename_all = "camelCase")]
    MemberJoined { server_id: String, member: Member },
    #[serde(rename = "member.updated", rename_all = "camelCase")]
    MemberUpdated { server_id: String, member: Member },
    #[serde(rename = "member.left", rename_all = "camelCase")]
    MemberLeft { server_id: String, user_id: String },
    #[serde(rename = "server.updated")]
    ServerUpdated { server: Server },
    /// Sunucu silindi ya da bu kullanıcı çıkarıldı.
    #[serde(rename = "server.removed")]
    ServerRemoved { id: String },
    #[serde(rename = "voice.state", rename_all = "camelCase")]
    VoiceState {
        server_id: String,
        channel_id: String,
        participants: Vec<VoiceParticipant>,
    },
    #[serde(rename = "presence", rename_all = "camelCase")]
    Presence { user_id: String, online: bool },
    #[serde(other)]
    Unknown,
}
