//! Shared strongly-typed data models mirroring `zalom3ui`'s Rust core & Android `Models.kt`.

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};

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

    pub fn display_image_url(&self) -> Option<&str> {
        match self.kind.as_deref() {
            Some("sticker") => self.remote_thumb(),
            Some("photo") => self.remote_thumb().or_else(|| self.remote_href()),
            Some("gif" | "video") => self.remote_thumb().or_else(|| self.remote_href()),
            _ => None,
        }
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    #[serde(default)]
    pub cli_msg_id: String,
    pub thread_id: String,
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
    #[serde(default)]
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
    pub fn thread_key(&self) -> String {
        format!("{}:{}", self.thread_kind, self.thread_id)
    }

    pub fn is_plain_text(&self) -> bool {
        !self.recalled && self.attachment.is_none() && (self.msg_type.is_empty() || self.msg_type == "webchat")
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLabel {
    pub id: i64,
    pub text: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub conversations: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardNoteItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub creator_id: String,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupLinkInfo {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub link: Option<String>,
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySyncStatus {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub imported: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorePrefs {
    #[serde(default)]
    pub keep_recalled: bool,
    #[serde(default = "default_true")]
    pub read_receipts: bool,
    #[serde(default = "default_true")]
    pub send_typing: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    #[serde(default = "default_true")]
    pub on_device: bool,
    #[serde(default)]
    pub server_url: String,
    #[serde(default)]
    pub token: String,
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
    #[serde(default)]
    pub hidden_chats: HashSet<String>,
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
    #[serde(default)]
    pub message_requests_enabled: bool,
    #[serde(default)]
    pub moved_to_main: HashSet<String>,
    #[serde(default)]
    pub sticker_extras_enabled: bool,
    #[serde(default)]
    pub favorite_stickers: Vec<StickerInfo>,
    #[serde(default)]
    pub my_sticker_paths: Vec<String>,
    #[serde(default)]
    pub scheduled_enabled: bool,
    #[serde(default)]
    pub call_recording_enabled: bool,
    #[serde(default)]
    pub call_recording_beep: bool,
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
            hidden_chats: HashSet::new(),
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
            message_requests_enabled: false,
            moved_to_main: HashSet::new(),
            sticker_extras_enabled: false,
            favorite_stickers: Vec::new(),
            my_sticker_paths: Vec::new(),
            scheduled_enabled: false,
            call_recording_enabled: false,
            call_recording_beep: true,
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

pub const QUICK_REACTIONS: [(&str, &str); 6] = [
    ("heart", "❤️"),
    ("like", "👍"),
    ("haha", "😆"),
    ("wow", "😮"),
    ("sad", "😭"),
    ("angry", "😡"),
];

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
