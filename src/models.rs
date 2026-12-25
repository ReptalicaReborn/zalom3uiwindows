//! Shared strongly-typed data models mirroring `zalom3ui`'s Rust core & Android `Models.kt`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::utils::{fold_for_search, now_ms};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatus {
    pub state: String,
    #[serde(default)]
    pub qr_image: Option<String>,
    #[serde(default)]
    pub scanned_by: Option<String>,
    #[serde(default)]
    pub own_id: Option<String>,
    #[serde(default)]
    pub own_name: Option<String>,
    #[serde(default)]
    pub own_avatar: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub retrying: bool,
    #[serde(default)]
    pub resuming: bool,
    #[serde(default)]
    pub logged_out_reason: Option<String>,
}

impl SessionStatus {
    pub fn is_logged_in(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "disconnected" | "paused")
    }

    pub fn is_paused(&self) -> bool {
        self.state == "paused"
    }

    pub fn connecting_with_saved_session(&self) -> bool {
        self.state == "logging_in" && self.resuming && self.qr_image.is_none()
    }

    /// The core is on its way to another state by itself, so this status goes stale on its own.
    pub fn is_settling(&self) -> bool {
        self.state == "starting" || self.connecting_with_saved_session()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadRef {
    pub kind: String,
    pub id: String,
}

impl ThreadRef {
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            id: id.into(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }

    /// The chat with this [`Self::key`].
    pub fn from_key(key: &str) -> Option<Self> {
        let (kind, id) = key.split_once(':')?;
        Some(Self::new(kind, id))
    }
}

/// The chats that the user hid in Zalo, which lists them only for a PIN. Nothing may tell of them
/// until it was entered, other than of the chats in [`DesktopSettings::hidden_chats`], which are
/// just put aside.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ConcealedChats {
    /// Zalo hasn't answered yet, so any chat may be one of them.
    #[default]
    Unknown,
    Known(ConcealedList),
    /// There is no way to find out.
    Unavailable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConcealedList {
    /// The MD5 sum of the PIN, in hex, as Zalo gives it out for its clients to check against.
    pub pin_md5: String,
    /// The chats by their [`ThreadRef::key`].
    pub chats: BTreeSet<String>,
}

impl ConcealedChats {
    /// Whether nothing may tell of the chat with this [`ThreadRef::key`].
    pub fn conceals(&self, key: &str) -> bool {
        match self {
            Self::Unknown => true,
            Self::Known(list) => list.chats.contains(key),
            Self::Unavailable => false,
        }
    }

    /// Whether `typed` is the PIN they are hidden behind.
    pub fn is_pin(&self, typed: &str) -> bool {
        let typed = typed.trim();
        matches!(self, Self::Known(list) if !typed.is_empty()
            && list.pin_md5.eq_ignore_ascii_case(&zalo_proto::md5_hex(typed.as_bytes())))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallLogInfo {
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub missed: bool,
    #[serde(default)]
    pub outgoing: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollRef {
    pub poll_id: i64,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub event: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollVoter {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOption {
    pub id: i64,
    pub text: String,
    #[serde(default)]
    pub votes: i32,
    #[serde(default)]
    pub voted: bool,
    #[serde(default)]
    pub voters: Vec<PollVoter>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollDetail {
    pub poll_id: i64,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub creator_id: String,
    #[serde(default)]
    pub creator_name: String,
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub expired: bool,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub allow_multiple: bool,
    #[serde(default)]
    pub allow_add_options: bool,
    #[serde(default)]
    pub anonymous: bool,
    #[serde(default)]
    pub results_hidden: bool,
    #[serde(default)]
    pub total_votes: i32,
    #[serde(default)]
    pub voter_count: i32,
    #[serde(default)]
    pub my_votes: Vec<i64>,
    #[serde(default = "default_true")]
    pub can_vote: bool,
    #[serde(default)]
    pub can_add_options: bool,
    #[serde(default)]
    pub can_close: bool,
    #[serde(default)]
    pub options: Vec<PollOption>,
}

impl PollDetail {
    /// An option's part of all votes; none while the poll keeps its results to itself.
    pub fn share(&self, option: &PollOption) -> f32 {
        if self.results_hidden || self.total_votes <= 0 {
            return 0.0;
        }
        (option.votes as f32 / self.total_votes as f32).clamp(0.0, 1.0)
    }

    pub fn votes_label(&self) -> String {
        match self.total_votes {
            _ if self.results_hidden => "Vote to see results".to_string(),
            ..=0 => "No votes yet".to_string(),
            1 => "1 vote".to_string(),
            n => format!("{n} votes"),
        }
    }

    pub fn set_my_votes(&mut self, votes: Vec<i64>) {
        for option in &mut self.options {
            option.voted = votes.contains(&option.id);
        }
        self.my_votes = votes;
    }

    /// Picks `option_id`, or takes it back where several can be picked. Returns all that are now.
    pub fn choose(&mut self, option_id: i64) -> Vec<i64> {
        let mut votes = if self.allow_multiple { self.my_votes.clone() } else { Vec::new() };
        match votes.iter().position(|id| *id == option_id) {
            Some(at) => {
                votes.remove(at);
            }
            None => votes.push(option_id),
        }
        votes.sort_unstable();
        self.set_my_votes(votes.clone());
        votes
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StickerRef {
    pub id: i64,
    #[serde(default)]
    pub cat_id: i64,
    #[serde(default)]
    pub r#type: i32,
}

const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "m4v", "mov", "webm", "3gp", "mkv"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub file_ext: Option<String>,
    #[serde(default)]
    pub sticker: Option<StickerRef>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub call: Option<CallLogInfo>,
    #[serde(default)]
    pub poll: Option<PollRef>,
    #[serde(default)]
    pub action_label: Option<String>,
    #[serde(default)]
    pub otp: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
}

impl Attachment {
    /// Which call this is the record of. `is_self`: the user sent it.
    pub fn call_label(&self, is_self: bool) -> &'static str {
        let call = self.call.clone().unwrap_or_default();
        match (call.video, call.missed, call.outgoing || is_self) {
            (true, true, _) => "Missed video call",
            (false, true, _) => "Missed voice call",
            (true, false, true) => "Outgoing video call",
            (false, false, true) => "Outgoing voice call",
            (true, false, false) => "Incoming video call",
            (false, false, false) => "Incoming voice call",
        }
    }

    /// Stands for the attachment where that isn't shown: in the chat list, in a notification.
    /// `is_self`: the user sent it.
    pub fn label(&self, is_self: bool) -> String {
        let title = self.title.as_deref().map(str::trim).filter(|title| !title.is_empty());
        match self.kind.as_deref() {
            Some("photo") => "📷 Photo".to_string(),
            Some("video") => "🎬 Video".to_string(),
            Some("gif") => "GIF".to_string(),
            Some("sticker") => "Sticker".to_string(),
            Some("voice") => "🎤 Voice message".to_string(),
            Some("call") => format!("📞 {}", self.call_label(is_self)),
            Some("poll") => format!("📊 {}", title.unwrap_or("Poll")),
            Some("contact") => format!("👤 {}", title.unwrap_or("Contact")),
            Some("location") => format!("📍 {}", title.unwrap_or("Location")),
            Some("link" | "embed") => format!("🔗 {}", title.unwrap_or("Link")),
            Some("file") => format!("📎 {}", title.unwrap_or("File")),
            _ => format!("📎 {}", title.unwrap_or("Attachment")),
        }
    }

    pub fn remote_thumb(&self) -> Option<&str> {
        self.thumb
            .as_deref()
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    }

    pub fn remote_href(&self) -> Option<&str> {
        self.href
            .as_deref()
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    }

    /// The links its picture can be had from, starting with the one to draw in a chat.
    fn picture_links(&self) -> [Option<&str>; 2] {
        let preview = self.remote_thumb();
        let file = self.remote_href().filter(|_| self.clip_url().is_none());
        match self.kind.as_deref() {
            Some("sticker") => [preview, None],
            // The preview of a GIF stands still.
            Some("gif") => [file, preview],
            Some("photo" | "video") => [preview, file],
            _ => [None, None],
        }
    }

    pub fn display_image_url(&self) -> Option<&str> {
        self.picture_links().into_iter().flatten().next()
    }

    /// Another link to the picture at `url`, if that is one of its links.
    pub fn other_picture_url(&self, url: &str) -> Option<&str> {
        let links = self.picture_links();
        links.contains(&Some(url)).then(|| links.into_iter().flatten().find(|link| *link != url))?
    }

    /// The file behind a video, or behind a GIF that Zalo delivers as one. It takes a video player:
    /// it can't be shown as a picture.
    pub fn clip_url(&self) -> Option<&str> {
        let href = self.remote_href()?;
        let is_clip = match self.kind.as_deref() {
            Some("video") => true,
            Some("gif") => {
                let path = href.split(['?', '#']).next().unwrap_or(href);
                let ext = path.rsplit('/').next().and_then(|file| file.rsplit_once('.'));
                ext.is_some_and(|(_, ext)| VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
            }
            _ => false,
        };
        is_clip.then_some(href)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub msg_id: String,
    #[serde(default)]
    pub from_id: String,
    #[serde(default)]
    pub from_name: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    pub uid: String,
    pub pos: usize,
    pub len: usize,
}

/// The core sends signed positions. One it can't place (negative) must only cost that highlight,
/// not the message, let alone the whole list it arrives in.
fn de_mentions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Mention>, D::Error> {
    #[derive(Deserialize)]
    struct Wire {
        #[serde(default)]
        uid: String,
        #[serde(default)]
        pos: i64,
        #[serde(default)]
        len: i64,
    }
    Ok(Vec::<Wire>::deserialize(d)?
        .into_iter()
        .filter_map(|m| {
            Some(Mention {
                uid: m.uid,
                pos: usize::try_from(m.pos).ok()?,
                len: usize::try_from(m.len).ok().filter(|len| *len > 0)?,
            })
        })
        .collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSummary {
    pub key: String,
    pub emoji: String,
    #[serde(default)]
    pub count: i32,
    #[serde(default)]
    pub mine: bool,
    #[serde(default)]
    pub people: i32,
    #[serde(default)]
    pub mine_count: i32,
}

impl ReactionSummary {
    /// Someone's own text or emoji rather than one of Zalo's reactions. The core repeats a custom
    /// reaction as both key and emoji, which tells the typed word "kiss" from the 😘 keyed `kiss`.
    pub fn is_custom(&self) -> bool {
        !zalo_server::types::REACTIONS
            .iter()
            .any(|r| r.key == self.key && r.emoji == self.emoji)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub cli_msg_id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub thread_kind: String,
    #[serde(default)]
    pub from_id: String,
    #[serde(default)]
    pub from_name: String,
    #[serde(default)]
    pub is_self: bool,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub msg_type: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachment: Option<Attachment>,
    #[serde(default)]
    pub quote: Option<Quote>,
    #[serde(default, deserialize_with = "de_mentions")]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub recalled: bool,
    #[serde(default)]
    pub recalled_text: Option<String>,
    #[serde(default)]
    pub recalled_attachment: Option<Attachment>,
    #[serde(default)]
    pub reactions: Vec<ReactionSummary>,
    #[serde(default)]
    pub mentions_me: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub seen_count: Option<i32>,
    #[serde(default)]
    pub otp: Option<String>,
}

impl ChatMessage {
    /// The message that the core sent as `value`. At least its text, if there is something in it
    /// that this app doesn't know.
    pub fn from_core(value: &Value) -> Self {
        Self::deserialize(value).unwrap_or_else(|_| Self {
            text: value.get("text").and_then(Value::as_str).unwrap_or_default().to_string(),
            recalled: value.get("recalled").and_then(Value::as_bool).unwrap_or_default(),
            ..Default::default()
        })
    }

    pub fn thread_key(&self) -> String {
        format!("{}:{}", self.thread_kind, self.thread_id)
    }

    pub fn is_plain_text(&self) -> bool {
        !self.recalled && self.attachment.is_none() && (self.msg_type.is_empty() || self.msg_type == "webchat")
    }

    /// The message as it was before it was recalled, if the core kept it.
    pub fn kept_original(&self) -> Option<ChatMessage> {
        if !self.recalled || (self.recalled_text.is_none() && self.recalled_attachment.is_none()) {
            return None;
        }
        Some(ChatMessage {
            recalled: false,
            text: self.recalled_text.clone().unwrap_or_default(),
            attachment: self.recalled_attachment.clone(),
            ..self.clone()
        })
    }

    /// The picture to load for it.
    pub fn picture_url(&self) -> Option<&str> {
        self.attachment.as_ref().or(self.recalled_attachment.as_ref())?.display_image_url()
    }

    /// Whether a double-click may react to it. One still being sent has no id to react to.
    pub fn takes_reactions(&self) -> bool {
        !self.recalled && !self.is_call() && !self.id.starts_with("pending-")
    }

    fn is_call(&self) -> bool {
        self.attachment.as_ref().is_some_and(|a| a.kind.as_deref() == Some("call"))
    }

    /// What Zalo itself says in the chat. It comes as a message of somebody in there, but nobody
    /// wrote it.
    pub fn notice(&self) -> Option<String> {
        if self.recalled || self.is_call() {
            return None;
        }
        let poll = self.attachment.as_ref().and_then(|a| a.poll.as_ref());
        if let Some(poll) = poll.filter(|poll| poll.event.is_some()) {
            // Somebody voted, or closed it. The poll itself is further up.
            let who = if self.is_self { "You" } else { self.from_name.trim() };
            return Some(match (who, one_line(&poll.question).as_str()) {
                ("", "") => "Poll updated".to_string(),
                ("", question) => format!("Poll updated: {question}"),
                (who, "") => format!("{who} updated a poll"),
                (who, question) => format!("{who} updated the poll: {question}"),
            });
        }
        if self.msg_type == "chat.call.feedback" {
            return Some("Call audio issue?".to_string());
        }
        let from_zalo = matches!(self.msg_type.as_str(), "chat.system" | "chat.notice" | "group.event");
        if !from_zalo && self.text.len() > 200 {
            return None;
        }
        let text = one_line(&self.text);
        let known = zalo_notice_in_english(&text, from_zalo);
        known.or_else(|| (from_zalo && !text.is_empty()).then_some(text))
    }

    /// Stands for the message where that isn't shown itself: in a notification, as a quote.
    pub fn in_words(&self) -> String {
        if self.recalled {
            return "Message recalled".to_string();
        }
        if let Some(notice) = self.notice() {
            return notice;
        }
        let attachment = self.attachment.as_ref();
        match (shown_text(self), attachment.and_then(|att| att.kind.as_deref())) {
            (Some(caption), Some("photo")) => format!("📷 {caption}"),
            (Some(caption), Some("video")) => format!("🎬 {caption}"),
            (Some(text), _) => text,
            (None, _) => attachment.map(|att| att.label(self.is_self)).unwrap_or_default(),
        }
    }

    /// [`Self::in_words`] in one line, as the chat list shows it.
    pub fn preview(&self) -> String {
        one_line(&self.in_words())
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What Zalo writes into a chat by itself, in English. `from_zalo`: nobody else can have written it.
fn zalo_notice_in_english(text: &str, from_zalo: bool) -> Option<String> {
    let name = |name: &str| name.trim().to_string();
    if from_zalo {
        if let Some(who) = text.strip_suffix(" đã tham gia nhóm") {
            return Some(format!("{} joined the group", name(who)));
        }
        if let Some(who) = text.strip_suffix(" đã rời khỏi nhóm").filter(|who| fold_for_search(who) != "ban") {
            return Some(format!("{} left the group", name(who)));
        }
    }
    if let Some(who) = text.strip_prefix("Bạn vừa kết bạn với ").filter(|who| !who.ends_with('?')) {
        return Some(format!("You are now connected with {}", name(who)));
    }
    let english = match fold_for_search(text).as_str() {
        "am thanh cuoc goi co van de" | "am thanh cuoc goi co van de?" => "Call audio issue?",
        "dang nhap zalo tren may tinh thanh cong" => "Logged in to Zalo on PC",
        "ban tro thanh thanh vien cua cong dong" => "You joined the community",
        "cac ban da tro thanh ban be" | "cac ban da ket ban tren zalo" => "You are now connected on Zalo",
        "ban da roi khoi nhom" => "You left the group",
        _ => return None,
    };
    Some(english.to_string())
}

/// Returns the user-authored caption for a frameless photo/GIF/video message, stripping synthetic
/// `zalo-server` placeholders like `"[Photo]"`, `"[Video]"`, `"[GIF]"`, or local device URIs.
pub fn effective_media_caption(msg: &ChatMessage) -> Option<String> {
    if let Some(clean) = zalo_server::types::sanitize_caption(&msg.text) {
        if !clean.starts_with("[Photo] ")
            && !clean.starts_with("[Video] ")
            && !clean.starts_with("[GIF] ")
        {
            return Some(clean);
        }
    }
    msg.attachment
        .as_ref()
        .filter(|a| matches!(a.kind.as_deref(), Some("photo" | "gif" | "video")))
        .and_then(|a| a.title.as_deref())
        .and_then(zalo_server::types::sanitize_caption)
}

/// Returns the body text to render below a regular (non-frameless) attachment card, suppressing
/// synthetic `zalo-server` preview labels (`"[Voice message]"`, `"[File]"`, `"[Poll] ..."`,
/// `"[Link] ..."`, `"[Call] ..."`, etc.) when the rich card itself is already displayed.
pub fn effective_attachment_body_text(msg: &ChatMessage) -> Option<String> {
    let trimmed = msg.text.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let Some(att) = msg.attachment.as_ref() else {
        return Some(trimmed.to_string());
    };
    let kind = att.kind.as_deref().unwrap_or("");
    let is_rich_card = matches!(
        kind,
        "photo"
            | "gif"
            | "video"
            | "sticker"
            | "voice"
            | "file"
            | "link"
            | "embed"
            | "contact"
            | "location"
            | "call"
            | "poll"
    );
    if !is_rich_card {
        return Some(trimmed.to_string());
    }
    let clean = zalo_server::types::sanitize_caption(trimmed)?;
    let synthetic_prefix = match kind {
        "poll" => clean.starts_with("[Poll] "),
        "link" | "embed" => clean.starts_with("[Link] "),
        "file" => clean.starts_with("[File] "),
        "call" => clean.starts_with("[Call] "),
        "voice" => clean.starts_with("[Voice"),
        "location" => clean.starts_with("[Location] "),
        "contact" => clean.starts_with("[Contact] "),
        "photo" => clean.starts_with("[Photo] "),
        "video" => clean.starts_with("[Video] "),
        "gif" => clean.starts_with("[GIF] "),
        _ => false,
    };
    if synthetic_prefix {
        return None;
    }
    if att.title.as_deref().is_some_and(|t| t.trim() == clean)
        || att.href.as_deref().is_some_and(|h| h.trim() == clean)
    {
        return None;
    }
    Some(clean)
}

/// The text that the bubble of `msg` shows, next to what is attached.
pub fn shown_text(msg: &ChatMessage) -> Option<String> {
    match msg.attachment.as_ref().and_then(|a| a.kind.as_deref()) {
        Some("photo" | "gif" | "video") => effective_media_caption(msg),
        _ => effective_attachment_body_text(msg),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub last_message: Option<ChatMessage>,
    #[serde(default)]
    pub unread: i32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted_until: Option<i64>,
    #[serde(default)]
    pub is_official_account: bool,
}

impl ThreadSummary {
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }

    pub fn thread_ref(&self) -> ThreadRef {
        ThreadRef::new(self.kind.clone(), self.id.clone())
    }

    pub fn is_muted(&self) -> bool {
        self.muted_until.is_some()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessagesResponse {
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub avatar: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendRequest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub time: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundUser {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub is_friend: bool,
    #[serde(default)]
    pub requested: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StickerInfo {
    pub id: i64,
    #[serde(default)]
    pub cat_id: i64,
    #[serde(default)]
    pub r#type: i32,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSearchHit {
    pub thread_id: String,
    pub thread_kind: String,
    #[serde(default)]
    pub thread_name: String,
    pub message: ChatMessage,
}

impl MessageSearchHit {
    pub fn thread_key(&self) -> String {
        format!("{}:{}", self.thread_kind, self.thread_id)
    }
}

/// Reply of `GET /api/search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    #[serde(default)]
    pub results: Vec<MessageSearchHit>,
}

/// One Zalo chat label. Saving replaces the account's whole label list, so every field the core
/// sends is kept here: a field dropped on the way back is a field erased on Zalo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLabel {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub text_key: String,
    #[serde(default)]
    pub offset: Option<i64>,
    #[serde(default)]
    pub create_time: Option<i64>,
    /// The chats wearing this label.
    #[serde(default)]
    pub threads: Vec<ThreadRef>,
}

impl ChatLabel {
    pub fn has_thread(&self, kind: &str, id: &str) -> bool {
        self.threads.iter().any(|t| t.kind == kind && t.id == id)
    }

    pub fn set_thread(&mut self, thread: &ThreadRef, on: bool) {
        if !on {
            self.threads.retain(|t| t != thread);
        } else if !self.has_thread(&thread.kind, &thread.id) {
            self.threads.push(thread.clone());
        }
    }
}

/// Reply of `GET`/`PUT /api/labels`, and the body of the `PUT`: the whole list and the version
/// it was read at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelList {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(default)]
    pub labels: Vec<ChatLabel>,
}

/// An entry of a group's board: a note, a pinned message or a poll.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardNoteItem {
    #[serde(default)]
    pub id: String,
    /// `"note"`, `"pinned_message"`, `"poll"` or `"other"`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub creator_id: String,
    #[serde(default)]
    pub create_time: i64,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupLinkInfo {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub link: Option<String>,
}

/// Zalo rings for less than a minute; a call that never said it ended is over by then.
pub const CALL_RINGS_FOR: Duration = Duration::from_secs(60);

/// A call that rings here: what an `incoming` call event is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IncomingCall {
    pub call_id: String,
    pub caller_id: String,
    pub video: bool,
    /// A group call. Those can't be answered here, only in the Zalo app.
    pub group: bool,
    pub caller_name: Option<String>,
    pub display_name: Option<String>,
    pub group_name: Option<String>,
}

impl IncomingCall {
    /// Reads the `call` of a `{"type":"call"}` event, if it says that a call comes in.
    pub fn from_event(call: &serde_json::Value) -> Option<Self> {
        if call.get("type")?.as_str()? != "incoming" {
            return None;
        }
        let call = Self::deserialize(call.get("call").unwrap_or(call)).ok()?;
        (!call.call_id.is_empty()).then_some(call)
    }

    pub fn caller(&self) -> &str {
        [&self.caller_name, &self.display_name]
            .into_iter()
            .flatten()
            .map(|name| name.trim())
            .find(|name| !name.is_empty())
            .unwrap_or("Someone")
    }

    /// "Lan is calling in Family", for a call that is only announced.
    pub fn announcement(&self) -> String {
        match self.group_name.as_deref().filter(|name| self.group && !name.trim().is_empty()) {
            Some(group) => format!("{} is calling in {group}", self.caller()),
            None => format!("{} is calling", self.caller()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveCall {
    pub call_id: String,
    pub caller_id: String,
    #[serde(default)]
    pub caller_name: String,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub state: String, // "incoming" | "calling" | "ringing" | "connecting" | "connected"
    #[serde(default)]
    pub connected_at: Option<i64>,
    #[serde(default)]
    pub outgoing: bool,
    #[serde(default)]
    pub peer_muted: bool,
    #[serde(default)]
    pub peer_camera_on: bool,
    /// When a call that rings here is over at the latest, in epoch milliseconds.
    #[serde(skip)]
    pub rings_until: i64,
}

impl ActiveCall {
    /// A call that rings here and hasn't been answered yet.
    pub fn ringing_here(call: IncomingCall) -> Self {
        Self {
            caller_name: call.caller().to_string(),
            call_id: call.call_id,
            caller_id: call.caller_id,
            video: call.video,
            state: "incoming".to_string(),
            peer_camera_on: call.video,
            rings_until: now_ms() + CALL_RINGS_FOR.as_millis() as i64,
            ..Default::default()
        }
    }

    pub fn rings_here(&self) -> bool {
        self.state == "incoming"
    }

    pub fn is_connected(&self) -> bool {
        self.state == "connected"
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySyncCounts {
    #[serde(default)]
    pub imported: i64,
    #[serde(default)]
    pub duplicates: i64,
    #[serde(default)]
    pub skipped: i64,
    #[serde(default)]
    pub recalled: i64,
    #[serde(default)]
    pub conversations: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySyncStatus {
    /// `"idle"`, `"waiting_for_phone"`, `"downloading"`, `"importing"`, `"done"` or `"failed"`.
    #[serde(default)]
    pub state: String,
    /// Overall progress in percent.
    #[serde(default)]
    pub progress: u8,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub expected_messages: Option<i64>,
    #[serde(default)]
    pub counts: Option<HistorySyncCounts>,
    #[serde(default)]
    pub log: Vec<String>,
}

impl HistorySyncStatus {
    /// A transfer is under way, so it can be cancelled but not started.
    pub fn is_running(&self) -> bool {
        matches!(self.state.as_str(), "waiting_for_phone" | "downloading" | "importing")
    }

    pub fn is_failed(&self) -> bool {
        self.state == "failed"
    }

    /// The headline for the current state.
    pub fn title(&self) -> &'static str {
        match self.state.as_str() {
            "waiting_for_phone" => "Waiting for your phone",
            "downloading" => "Downloading messages",
            "importing" => "Importing messages",
            "done" => "Sync complete",
            "failed" => "Sync failed",
            _ => "Ready to sync",
        }
    }

    /// Progress in `0.0..=1.0`.
    pub fn fraction(&self) -> f32 {
        f32::from(self.progress.min(100)) / 100.0
    }

    /// What is going on, what came of it, or why it stopped.
    pub fn summary(&self) -> String {
        let detail = self.detail.trim();
        match self.state.as_str() {
            "failed" => match self.error.as_deref().map(str::trim) {
                Some(error) if !error.is_empty() => error.to_string(),
                _ => "Something went wrong.".to_string(),
            },
            "waiting_for_phone" => {
                "On your phone, open Zalo and tap Allow when it asks to transfer messages.".to_string()
            }
            "downloading" | "importing" if detail.is_empty() => "Working…".to_string(),
            "downloading" | "importing" => detail.to_string(),
            "done" if !detail.is_empty() => detail.to_string(),
            "done" => match &self.counts {
                None => "Done.".to_string(),
                Some(c) if c.imported == 0 => "No new messages were found on your phone.".to_string(),
                Some(c) => format!("Added {} messages from {} chats.", c.imported, c.conversations),
            },
            _ => "Copies the chat history on your phone to this account's chats here.".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorePrefs {
    #[serde(default)]
    pub keep_recalled: bool,
    #[serde(default = "default_true")]
    pub read_receipts: bool,
    #[serde(default = "default_true")]
    pub send_typing: bool,
}

/// What a fresh core does, shown until the real preferences are loaded.
impl Default for CorePrefs {
    fn default() -> Self {
        Self {
            keep_recalled: false,
            read_receipts: true,
            send_typing: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn label(&self) -> &'static str {
        match self {
            ThemeMode::System => "System default",
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChatAccent {
    #[default]
    Ultramarine,
    Gold,
    Crimson,
    Forest,
    Plum,
    Teal,
    Slate,
}

impl ChatAccent {
    pub const ALL: [ChatAccent; 7] = [
        ChatAccent::Ultramarine,
        ChatAccent::Gold,
        ChatAccent::Crimson,
        ChatAccent::Forest,
        ChatAccent::Plum,
        ChatAccent::Teal,
        ChatAccent::Slate,
    ];

    pub fn key(&self) -> &'static str {
        match self {
            ChatAccent::Ultramarine => "ultramarine",
            ChatAccent::Gold => "gold",
            ChatAccent::Crimson => "crimson",
            ChatAccent::Forest => "forest",
            ChatAccent::Plum => "plum",
            ChatAccent::Teal => "teal",
            ChatAccent::Slate => "slate",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ChatAccent::Ultramarine => "Ultramarine",
            ChatAccent::Gold => "Gold",
            ChatAccent::Crimson => "Crimson",
            ChatAccent::Forest => "Forest",
            ChatAccent::Plum => "Plum",
            ChatAccent::Teal => "Teal",
            ChatAccent::Slate => "Slate",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "gold" | "reptdoc_gold" => ChatAccent::Gold,
            "crimson" => ChatAccent::Crimson,
            "forest" => ChatAccent::Forest,
            "plum" => ChatAccent::Plum,
            "teal" => ChatAccent::Teal,
            "slate" => ChatAccent::Slate,
            _ => ChatAccent::Ultramarine,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceSettings {
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default)]
    pub dynamic_color: bool,
    #[serde(default)]
    pub accent: ChatAccent,
    #[serde(default)]
    pub tinted_background: bool,
    #[serde(default)]
    pub amoled_black: bool,
    #[serde(default)]
    pub ultra_expressive: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            dynamic_color: false,
            accent: ChatAccent::Ultramarine,
            tinted_background: false,
            amoled_black: false,
            ultra_expressive: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    #[serde(default = "default_true")]
    pub on_device: bool,
    #[serde(default)]
    pub server_url: String,
    #[serde(default)]
    pub token: String,
}

impl ServerSettings {
    /// The address of `path_and_query` on the remote server, which may be given without a scheme.
    pub fn url(&self, path_and_query: &str) -> Result<String, String> {
        self.address(["http", "https"], path_and_query)
    }

    /// The same for a WebSocket.
    pub fn ws_url(&self, path_and_query: &str) -> Result<String, String> {
        self.address(["ws", "wss"], path_and_query)
    }

    fn address(&self, [plain, secure]: [&str; 2], path_and_query: &str) -> Result<String, String> {
        let server = self.server_url.trim().trim_end_matches('/');
        if server.is_empty() {
            return Err("Remote server URL is not configured".to_string());
        }
        let (scheme, host) = server.split_once("://").unwrap_or(("http", server));
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "http" | "ws" => plain,
            "https" | "wss" => secure,
            _ => return Err(format!("Remote server URL has to begin with http:// or https://, not {scheme}://")),
        };
        let path = path_and_query.trim_start_matches('/');
        Ok(format!("{scheme}://{host}/{path}"))
    }

    pub fn bearer(&self) -> Option<&str> {
        Some(self.token.trim()).filter(|token| !token.is_empty())
    }
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            on_device: true,
            server_url: String::new(),
            token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedMessage {
    pub id: String,
    pub thread_key: String,
    pub thread_name: String,
    pub from_name: String,
    pub text: String,
    pub ts: i64,
    pub saved_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickReplyTemplate {
    pub id: String,
    pub shortcut: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMessageItem {
    pub id: String,
    pub kind: String,
    pub thread_id: String,
    #[serde(default)]
    pub thread_name: String,
    pub text: String,
    pub send_at: i64,
    /// It was refused and won't be tried again.
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub last_error: String,
}

impl ScheduledMessageItem {
    pub fn thread_key(&self) -> String {
        format!("{}:{}", self.kind, self.thread_id)
    }

    /// When it will be sent, or why it wasn't.
    pub fn status(&self) -> String {
        if self.failed {
            format!("not sent: {}", self.last_error)
        } else {
            crate::utils::format_when(self.send_at, crate::utils::now_ms())
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderItem {
    pub id: String,
    pub thread_key: String,
    #[serde(default)]
    pub thread_name: String,
    pub text: String,
    pub remind_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettings {
    #[serde(default)]
    pub server: ServerSettings,
    #[serde(default)]
    pub appearance: AppearanceSettings,
    #[serde(default)]
    pub chat_accents: HashMap<String, ChatAccent>,
    #[serde(default)]
    pub drafts: HashMap<String, String>,
    /// Who was picked to be mentioned in them, as `(uid, name)`.
    #[serde(default)]
    pub draft_mentions: HashMap<String, Vec<(String, String)>>,
    /// How long the messages sent to a chat are to stay there, in ms, where they are to disappear.
    #[serde(default)]
    pub message_timers: HashMap<String, u64>,
    #[serde(default)]
    pub hidden_chats: HashSet<String>,
    /// The user knows that the chats they hid in Zalo aren't hidden here.
    #[serde(default)]
    pub hidden_chats_notice_read: bool,
    #[serde(default)]
    pub hide_official_accounts: bool,
    #[serde(default)]
    pub reduced_motion: bool,
    /// "Low memory mode": draw with the CPU (tiny-skia) instead of the GPU. Read once at startup,
    /// before the window exists, so a change applies after a restart.
    #[serde(default)]
    pub software_rendering: bool,
    #[serde(default = "default_true")]
    pub eco_tray_mode: bool,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub start_minimized: bool,
    /// Check GitHub Releases in the background and download new versions automatically.
    #[serde(default = "default_true")]
    pub auto_update: bool,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notification_sound: bool,
    #[serde(default)]
    pub hide_notification_previews: bool,
    #[serde(default)]
    pub app_lock_enabled: bool,
    #[serde(default)]
    pub app_lock_pin_hash: String,
    #[serde(default = "default_lock_timeout")]
    pub app_lock_timeout_secs: u64,
    /// Windows Hello (face, fingerprint, Windows PIN) unlocks the app lock, with or without an app PIN.
    #[serde(default)]
    pub app_lock_windows_hello: bool,
    #[serde(default)]
    pub perf_overlay: bool,
    // Extras (all off by default)
    #[serde(default)]
    pub double_click_react: bool,
    #[serde(default)]
    pub custom_reactions: bool,
    #[serde(default)]
    pub saved_messages_enabled: bool,
    #[serde(default)]
    pub saved_messages: Vec<SavedMessage>,
    #[serde(default)]
    pub labels_enabled: bool,
    #[serde(default)]
    pub quick_replies_enabled: bool,
    #[serde(default)]
    pub quick_replies: Vec<QuickReplyTemplate>,
    #[serde(default)]
    pub notes_reminders_enabled: bool,
    #[serde(default)]
    pub chat_notes: HashMap<String, String>,
    #[serde(default)]
    pub translation_enabled: bool,
    #[serde(default)]
    pub translation_endpoint: String,
    #[serde(default)]
    pub alerts_enabled: bool,
    #[serde(default)]
    pub alert_keywords: Vec<String>,
    #[serde(default)]
    pub quiet_hours_enabled: bool,
    #[serde(default = "default_quiet_start")]
    pub quiet_start_min: u32,
    #[serde(default = "default_quiet_end")]
    pub quiet_end_min: u32,
    #[serde(default)]
    pub vip_chats: HashSet<String>,
    /// Ids of the people blocked from here. The core can't tell who is.
    #[serde(default)]
    pub blocked_users: HashSet<String>,
    #[serde(default)]
    pub message_requests_enabled: bool,
    /// Chats that are no message requests: the user wrote in them, or moved them to the main list.
    #[serde(default)]
    pub moved_to_main: HashSet<String>,
    #[serde(default)]
    pub sticker_extras_enabled: bool,
    /// Newest first.
    #[serde(default)]
    pub recent_stickers: Vec<StickerInfo>,
    #[serde(default)]
    pub favorite_stickers: Vec<StickerInfo>,
    #[serde(default)]
    pub my_sticker_paths: Vec<String>,
    #[serde(default)]
    pub scheduled_enabled: bool,
    #[serde(default)]
    pub call_recording_enabled: bool,
    #[serde(default = "default_true")]
    pub call_recording_beep: bool,
    /// The microphone and speaker for calls and voice messages, by name. `None` is the system's default.
    #[serde(default)]
    pub input_device: Option<String>,
    #[serde(default)]
    pub output_device: Option<String>,
    #[serde(default)]
    pub wallpaper_path: Option<String>,
    #[serde(default)]
    pub per_chat_wallpapers: HashMap<String, String>,
    #[serde(default)]
    pub data_saver: bool,
    #[serde(default)]
    pub hide_previews: bool,
    #[serde(default)]
    pub hide_messages: bool,
    #[serde(default)]
    pub hide_avatars: bool,
    #[serde(default)]
    pub hide_names: bool,
}

fn default_lock_timeout() -> u64 {
    60
}
fn default_quiet_start() -> u32 {
    22 * 60
}
fn default_quiet_end() -> u32 {
    7 * 60
}

impl DesktopSettings {
    /// App lock is on and has a way to unlock it: an app PIN, Windows Hello, or both.
    pub fn app_lock_configured(&self) -> bool {
        self.app_lock_enabled && (!self.app_lock_pin_hash.is_empty() || self.app_lock_windows_hello)
    }
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            server: ServerSettings::default(),
            appearance: AppearanceSettings::default(),
            chat_accents: HashMap::new(),
            drafts: HashMap::new(),
            draft_mentions: HashMap::new(),
            message_timers: HashMap::new(),
            hidden_chats: HashSet::new(),
            hidden_chats_notice_read: false,
            hide_official_accounts: false,
            reduced_motion: false,
            software_rendering: false,
            eco_tray_mode: true,
            autostart: false,
            start_minimized: false,
            auto_update: true,
            notifications_enabled: true,
            notification_sound: true,
            hide_notification_previews: false,
            app_lock_enabled: false,
            app_lock_pin_hash: String::new(),
            app_lock_timeout_secs: 60,
            app_lock_windows_hello: false,
            perf_overlay: false,
            double_click_react: false,
            custom_reactions: false,
            saved_messages_enabled: false,
            saved_messages: Vec::new(),
            labels_enabled: false,
            quick_replies_enabled: false,
            quick_replies: Vec::new(),
            notes_reminders_enabled: false,
            chat_notes: HashMap::new(),
            translation_enabled: false,
            translation_endpoint: String::new(),
            alerts_enabled: false,
            alert_keywords: Vec::new(),
            quiet_hours_enabled: false,
            quiet_start_min: 22 * 60,
            quiet_end_min: 7 * 60,
            vip_chats: HashSet::new(),
            blocked_users: HashSet::new(),
            message_requests_enabled: false,
            moved_to_main: HashSet::new(),
            sticker_extras_enabled: false,
            recent_stickers: Vec::new(),
            favorite_stickers: Vec::new(),
            my_sticker_paths: Vec::new(),
            scheduled_enabled: false,
            call_recording_enabled: false,
            call_recording_beep: true,
            input_device: None,
            output_device: None,
            wallpaper_path: None,
            per_chat_wallpapers: HashMap::new(),
            data_saver: false,
            hide_previews: false,
            hide_messages: false,
            hide_avatars: false,
            hide_names: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Sent,
    Delivered,
    Read,
}

impl DeliveryState {
    pub fn for_message(msg: &ChatMessage) -> Option<Self> {
        if !msg.is_self || msg.recalled {
            return None;
        }
        if msg.status.as_deref() == Some("seen") || msg.seen_count.unwrap_or(0) > 0 {
            Some(DeliveryState::Read)
        } else if msg.status.as_deref() == Some("delivered") {
            Some(DeliveryState::Delivered)
        } else if msg.status.as_deref() == Some("sent") {
            Some(DeliveryState::Sent)
        } else {
            None
        }
    }
}

/// The quick reaction bar: `(key, emoji)` pairs of the core's [`zalo_server::types::REACTIONS`].
pub const QUICK_REACTIONS: [(&str, &str); 6] = [
    ("heart", "❤️"),
    ("like", "👍"),
    ("haha", "😆"),
    ("wow", "😮"),
    ("cry", "😭"),
    ("angry", "😡"),
];

/// The mute dialog: what each row says, and the `duration` the core takes for it (`None` unmutes).
pub const MUTE_OPTIONS: [(&str, Option<&str>); 5] = [
    ("1 hour", Some("1h")),
    ("4 hours", Some("4h")),
    ("Until 8:00 AM", Some("8am")),
    ("Until I turn it back on", Some("forever")),
    ("Unmute", None),
];

/// How long the messages sent to a chat can be made to stay there: in words, and in ms.
pub const MESSAGE_TIMERS: [(&str, u64); 5] = [
    ("1 minute", 60_000),
    ("1 hour", 3_600_000),
    ("1 day", 86_400_000),
    ("7 days", 604_800_000),
    ("30 days", 2_592_000_000),
];

/// One of [`MESSAGE_TIMERS`] in words.
pub fn message_timer_label(ms: u64) -> &'static str {
    MESSAGE_TIMERS.iter().find(|(_, timer)| *timer == ms).map_or("a while", |(label, _)| label)
}

/// Whether `key` names one of Zalo's own reactions, as opposed to typed text or an emoji.
pub fn is_standard_reaction(key: &str) -> bool {
    zalo_server::types::reaction_code(key).is_some()
}

#[cfg(test)]
mod app_lock_tests {
    use super::DesktopSettings;

    #[test]
    fn app_lock_needs_a_pin_or_windows_hello() {
        let mut s = DesktopSettings::default();
        s.app_lock_enabled = true;
        assert!(!s.app_lock_configured(), "nothing can open it");
        s.app_lock_windows_hello = true;
        assert!(s.app_lock_configured(), "Windows Hello alone");
        s.app_lock_windows_hello = false;
        s.app_lock_pin_hash = "hash".to_string();
        assert!(s.app_lock_configured(), "PIN alone");
        s.app_lock_enabled = false;
        assert!(!s.app_lock_configured(), "switched off");
    }

    #[test]
    fn older_settings_files_have_windows_hello_off() {
        let mut json = serde_json::to_value(DesktopSettings::default()).unwrap();
        assert!(json.as_object_mut().unwrap().remove("appLockWindowsHello").is_some());
        let s: DesktopSettings = serde_json::from_value(json).unwrap();
        assert!(!s.app_lock_windows_hello);
    }

    #[test]
    fn start_minimized_and_notification_sound_defaults_match_older_settings() {
        let defaults = DesktopSettings::default();
        assert!(!defaults.start_minimized);
        assert!(defaults.notification_sound);

        let mut json = serde_json::to_value(&defaults).unwrap();
        let obj = json.as_object_mut().unwrap();
        assert!(obj.remove("startMinimized").is_some());
        assert!(obj.remove("notificationSound").is_some());

        let parsed: DesktopSettings = serde_json::from_value(json).unwrap();
        assert!(!parsed.start_minimized);
        assert!(parsed.notification_sound);
    }
}

/// The models against the core's own types: what it sends must arrive, and what is sent back must
/// mean the same to it.
#[cfg(test)]
mod concealed_chats_tests {
    use super::*;

    #[test]
    fn only_the_pin_opens_and_only_what_is_hidden_is_concealed() {
        let list = ConcealedList {
            pin_md5: zalo_proto::md5_hex(b"0042").to_uppercase(),
            chats: ["group:2".to_string()].into(),
        };
        let known = ConcealedChats::Known(list);
        assert!(known.conceals("group:2") && !known.conceals("user:2"));
        assert!(known.is_pin("0042") && known.is_pin(" 0042 "));
        for other in ["", " ", "42", "00420"] {
            assert!(!known.is_pin(other), "{other}");
        }
        // Nothing opens chats that came without a PIN.
        assert!(!ConcealedChats::Known(Default::default()).is_pin(""));
        assert!(ConcealedChats::Unknown.conceals("user:2") && !ConcealedChats::Unknown.is_pin("0042"));
        assert!(!ConcealedChats::Unavailable.conceals("group:2"));

        for chats in [known, ConcealedChats::Unknown, ConcealedChats::Unavailable] {
            let sent = serde_json::to_string(&chats).unwrap();
            assert_eq!(serde_json::from_str::<ConcealedChats>(&sent).unwrap(), chats, "{sent}");
        }
    }
}

#[cfg(test)]
mod core_contract_tests {
    use super::*;
    use serde_json::json;
    use zalo_server::session::{labels, MuteOption};
    use zalo_server::types as core;

    /// `value` as the core serializes it, read into one of our models.
    fn read<T: serde::de::DeserializeOwned>(value: impl Serialize) -> T {
        serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
    }

    #[test]
    fn a_label_list_survives_being_saved() {
        let label = labels::to_app_label(&json!({
            "id": 7, "text": "Work", "textKey": "LABEL_WORK", "color": "#f00", "emoji": "💼", "offset": 2,
            "createTime": 1_700_000_000_000i64, "conversations": ["u111", "g222"],
        }));
        let mut list: LabelList = read(json!({ "version": 3, "lastUpdateTime": 1, "labels": [label] }));
        assert_eq!(list.version, Some(3));
        assert!(list.labels[0].has_thread("user", "111") && list.labels[0].has_thread("group", "222"));
        assert!(!list.labels[0].has_thread("group", "111"), "a user and a group may share an id");

        let (saved, version) = labels::parse_put_body(&serde_json::to_vec(&list).unwrap()).unwrap();
        assert_eq!((serde_json::to_value(&saved).unwrap(), version), (json!([label]), Some(3)));

        let chat = ThreadRef { kind: "user".into(), id: "333".into() };
        list.labels[0].set_thread(&chat, true);
        list.labels[0].set_thread(&chat, true);
        assert_eq!(list.labels[0].threads.len(), 3);
        list.labels[0].set_thread(&chat, false);
        assert!(!list.labels[0].has_thread("user", "333"));
    }

    #[test]
    fn every_quick_reaction_is_one_of_zalos() {
        for (key, emoji) in QUICK_REACTIONS {
            assert!(
                core::REACTIONS.iter().any(|r| r.key == key && r.emoji == emoji),
                "the core doesn't know {key} {emoji}"
            );
        }
    }

    #[test]
    fn a_reaction_chip_knows_typed_text_from_zalos_reactions() {
        let chip = |key: &str, emoji: &str| ReactionSummary {
            key: key.to_string(),
            emoji: emoji.to_string(),
            ..Default::default()
        };
        let standard = core::REACTIONS.iter().find(|r| r.key == "kiss").unwrap();
        assert!(!chip(standard.key, standard.emoji).is_custom());
        assert!(chip("kiss", "kiss").is_custom(), "someone typed the word");
        assert!(chip("🦆", "🦆").is_custom());
    }

    #[test]
    fn every_mute_choice_is_accepted() {
        for (label, duration) in MUTE_OPTIONS {
            assert!(duration.is_none_or(|d| MuteOption::parse(d).is_some()), "{label}: {duration:?}");
        }
    }

    #[test]
    fn a_board_entry_keeps_its_kind_date_and_pin() {
        let note: BoardNoteItem = read(core::BoardItem {
            id: "1".into(),
            kind: "note".into(),
            title: "Lunch at noon".into(),
            creator_id: "9".into(),
            create_time: 1_700_000_000_000,
            pinned: true,
        });
        assert_eq!((note.kind.as_str(), note.create_time, note.pinned), ("note", 1_700_000_000_000, true));
    }

    #[test]
    fn history_sync_states_match_the_core() {
        let status = |state, detail: &str, error: Option<&str>, counts| -> HistorySyncStatus {
            read(core::HistorySyncStatus {
                state,
                progress: 40,
                error: error.map(str::to_string),
                detail: detail.into(),
                expected_messages: Some(10),
                counts,
                log: vec!["one line".into()],
            })
        };
        use core::SyncState::*;
        for state in [WaitingForPhone, Downloading, Importing] {
            assert!(status(state, "", None, None).is_running(), "{state:?}");
        }
        for state in [Idle, Done, Failed] {
            assert!(!status(state, "", None, None).is_running(), "{state:?}");
        }
        let failed = status(Failed, "", Some("The phone did not confirm"), None);
        assert!(failed.is_failed());
        assert_eq!(failed.summary(), "The phone did not confirm");
        assert_eq!((failed.fraction(), failed.log.len()), (0.4, 1));

        let counts = core::HistorySyncCounts { imported: 12, conversations: 3, ..Default::default() };
        assert_eq!(status(Done, "", None, Some(counts)).summary(), "Added 12 messages from 3 chats.");
    }

    #[test]
    fn a_mention_that_cannot_be_placed_only_loses_its_highlight() {
        let list: Vec<ChatMessage> = read(json!([
            { "id": "a", "threadId": "1", "threadKind": "group", "ts": 1, "text": "@Đức hi",
              "mentions": [{ "uid": "9", "pos": -1, "len": 3 }, { "uid": "8", "pos": 0, "len": 4 }] },
            { "id": "b", "threadId": "1", "threadKind": "group", "ts": 2, "text": "hi" },
        ]));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].mentions.iter().map(|m| m.uid.as_str()).collect::<Vec<_>>(), ["8"]);
    }

    #[test]
    fn preferences_start_the_way_the_core_does() {
        // Shown until the real ones are loaded, and once written back over them.
        assert_eq!(
            CorePrefs::default(),
            CorePrefs { keep_recalled: false, read_receipts: true, send_typing: true }
        );
        let older: DesktopSettings = serde_json::from_value(json!({})).unwrap();
        assert!(older.call_recording_beep, "recording must not be silent unless chosen");
    }

    fn attachment(kind: &str, href: &str) -> Attachment {
        read(json!({ "kind": kind, "href": href }))
    }

    #[test]
    fn a_video_is_played_and_not_shown_as_a_picture() {
        for (kind, href) in [
            ("video", "https://v.example/clip"),
            ("video", "https://v.example/clip.mp4?token=a.jpg"),
            ("gif", "https://v.example/dance.MP4#t=1"),
        ] {
            let clip = attachment(kind, href);
            assert_eq!((clip.clip_url(), clip.display_image_url()), (Some(href), None), "{href}");
        }
        for (kind, href) in [("gif", "https://v.example/dance.gif?as=x.mp4"), ("photo", "https://v.example/a.mp4")] {
            let picture = attachment(kind, href);
            assert_eq!((picture.clip_url(), picture.display_image_url()), (None, Some(href)), "{href}");
        }
        let still = Attachment { thumb: Some("https://v.example/still.jpg".into()), ..attachment("video", "https://v.example/clip.mp4") };
        assert_eq!(still.display_image_url(), Some("https://v.example/still.jpg"));
        assert_eq!(attachment("video", "file:///clip.mp4").clip_url(), None);
    }

    #[test]
    fn a_picture_can_be_had_from_two_links() {
        let [small, big] = ["https://p.example/small", "https://p.example/big.gif"];
        // A photo is drawn from its preview. That of a GIF stands still.
        for (kind, first, other) in [("photo", small, big), ("gif", big, small)] {
            let picture = Attachment { thumb: Some(small.into()), ..attachment(kind, big) };
            assert_eq!(picture.display_image_url(), Some(first), "{kind}");
            assert_eq!(picture.other_picture_url(first), Some(other), "{kind}");
            assert_eq!(picture.other_picture_url(other), Some(first), "{kind}");
            assert_eq!(picture.other_picture_url("https://p.example/another"), None);
        }
        let clip = Attachment { thumb: Some(small.into()), ..attachment("video", big) };
        assert_eq!((clip.display_image_url(), clip.other_picture_url(small)), (Some(small), None));
        assert_eq!(attachment("photo", big).other_picture_url(big), None);
    }

    #[test]
    fn a_recalled_message_shows_what_the_core_kept_of_it() {
        let recalled = json!({
            "id": "m1", "threadId": "1", "threadKind": "user", "fromId": "1", "ts": 1,
            "text": "Message recalled", "recalled": true,
        });
        let nothing_kept: ChatMessage = read(&recalled);
        assert!(nothing_kept.kept_original().is_none() && nothing_kept.picture_url().is_none());

        let mut photo = recalled;
        photo["recalledAttachment"] = json!({ "kind": "photo", "href": "https://p.example/a.jpg" });
        let photo: ChatMessage = read(photo);
        assert_eq!(photo.picture_url(), Some("https://p.example/a.jpg"));
        let original = photo.kept_original().unwrap();
        assert!(!original.recalled && original.attachment.is_some());
        assert_eq!(original.text, "", "not the note that it was recalled");
    }

    #[test]
    fn a_poll_counts_votes_and_can_keep_them_to_itself() {
        let option = |id: i64, votes: i64| json!({ "id": id, "text": "A", "votes": votes, "voted": id == 1 });
        let mut poll: PollDetail = read(json!({
            "pollId": 5, "totalVotes": 4, "allowMultiple": true, "myVotes": [1], "options": [option(1, 3), option(2, 1)],
        }));
        assert_eq!((poll.votes_label().as_str(), poll.share(&poll.options[0])), ("4 votes", 0.75));
        assert_eq!(poll.choose(2), [1, 2]);
        assert_eq!(poll.choose(1), [2]);
        assert!(!poll.options[0].voted && poll.options[1].voted);
        poll.allow_multiple = false;
        assert_eq!(poll.choose(1), [1]);

        poll.results_hidden = true;
        assert_eq!((poll.votes_label().as_str(), poll.share(&poll.options[0])), ("Vote to see results", 0.0));
    }

    #[test]
    fn what_zalo_itself_says_is_told_from_what_people_write() {
        let notice = |msg_type: &str, text: &str| {
            let message = ChatMessage { msg_type: msg_type.into(), text: text.into(), ..Default::default() };
            message.notice()
        };
        for (msg_type, text, english) in [
            ("chat.call.feedback", "", "Call audio issue?"),
            ("webchat", "  Âm   thanh cuộc gọi có vấn đề?  ", "Call audio issue?"),
            ("webchat", "Đăng nhập Zalo trên máy tính thành công", "Logged in to Zalo on PC"),
            ("webchat", "Bạn trở thành thành viên của cộng đồng", "You joined the community"),
            ("webchat", "Các bạn đã trở thành bạn bè", "You are now connected on Zalo"),
            ("webchat", "Bạn đã rời khỏi nhóm", "You left the group"),
            ("webchat", "Bạn vừa kết bạn với   Minh ", "You are now connected with Minh"),
            ("chat.system", "An đã tham gia nhóm", "An joined the group"),
            ("group.event", "Bình đã rời khỏi nhóm", "Bình left the group"),
            ("group.event", "Bạn đã rời khỏi nhóm", "You left the group"),
            ("chat.notice", " Server\nnotice ", "Server notice"),
        ] {
            assert_eq!(notice(msg_type, text).as_deref(), Some(english), "{msg_type}: {text}");
        }
        for (msg_type, text) in [
            ("webchat", ""),
            ("chat.system", "   "),
            ("webchat", "Hello there!"),
            ("webchat", "Bạn ơi tối nay rảnh không qua nhà mình chơi nhé"),
            ("webchat", "Bạn vừa kết bạn với ai thế?"),
            ("webchat", "Hôm qua An đã rời khỏi nhóm"),
            ("webchat", "Âm thanh cuộc gọi có vấn đề, gọi lại nhé"),
            ("chat.photo", "[Photo]"),
            ("chat.list.action", "Xác nhận đơn hàng"),
        ] {
            assert_eq!(notice(msg_type, text), None, "{msg_type}: {text}");
        }

        let feedback = || ChatMessage { msg_type: "chat.call.feedback".into(), ..Default::default() };
        assert_eq!(ChatMessage { recalled: true, ..feedback() }.notice(), None);
        let call = Some(Attachment { kind: Some("call".into()), ..Default::default() });
        assert_eq!(ChatMessage { attachment: call, ..feedback() }.notice(), None);
    }

    #[test]
    fn a_vote_is_a_notice_and_the_poll_is_not() {
        let poll = |event: Option<&str>, is_self: bool, from: &str| {
            let message = json!({
                "isSelf": is_self, "fromName": from, "text": "[Poll] Lunch   where?",
                "attachment": { "kind": "poll", "title": "Lunch where?",
                                "poll": { "pollId": 7, "question": " Lunch   where? ", "event": event } },
            });
            read::<ChatMessage>(message)
        };
        assert_eq!(poll(Some("vote"), true, "Me").preview(), "You updated the poll: Lunch where?");
        assert_eq!(poll(Some("vote"), false, "An").preview(), "An updated the poll: Lunch where?");
        assert_eq!(poll(Some("close"), false, "").preview(), "Poll updated: Lunch where?");
        assert_eq!(poll(None, false, "An").notice(), None);
        assert_eq!(poll(None, false, "An").preview(), "📊 Lunch where?");
    }

    #[test]
    fn what_is_attached_has_a_name_in_the_chat_list() {
        let preview = |text: &str, attachment: Value| {
            read::<ChatMessage>(json!({ "text": text, "attachment": attachment })).preview()
        };
        for (text, attachment, shown) in [
            ("[Photo]", json!({ "kind": "photo" }), "📷 Photo"),
            ("[Photo]", json!({ "kind": "photo", "title": "At the\nlake" }), "📷 At the lake"),
            ("[Video]", json!({ "kind": "video" }), "🎬 Video"),
            ("[Sticker]", json!({ "kind": "sticker" }), "Sticker"),
            ("[Voice message]", json!({ "kind": "voice" }), "🎤 Voice message"),
            ("[File] a.pdf", json!({ "kind": "file", "title": "a.pdf" }), "📎 a.pdf"),
            ("[Location]", json!({ "kind": "location" }), "📍 Location"),
            ("[Contact]", json!({ "kind": "contact" }), "👤 Contact"),
            ("[Link] News", json!({ "kind": "link", "title": "News" }), "🔗 News"),
            ("Look at https://a.example", json!({ "kind": "link", "title": "News" }), "Look at https://a.example"),
            ("[Missed video call]", json!({ "kind": "call", "call": { "video": true, "missed": true } }), "📞 Missed video call"),
            ("[Drawing]", json!({ "kind": "other" }), "[Drawing]"),
            ("Hi\nthere", Value::Null, "Hi there"),
            ("", Value::Null, ""),
        ] {
            assert_eq!(preview(text, attachment), shown);
        }
    }

    #[test]
    fn the_text_of_a_message_survives_what_this_app_does_not_know() {
        let message = ChatMessage::from_core(&json!({ "id": "1", "text": "Hi", "reactions": "new kind", "ts": 1 }));
        assert_eq!(message.preview(), "Hi");
        let message = ChatMessage::from_core(&json!({ "text": "Gone", "reactions": 1, "recalled": true }));
        assert_eq!(message.preview(), "Message recalled");
    }
}
