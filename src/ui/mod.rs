//! Root of the native GPUI Material 3 Expressive app: `ZaloApp` (state), `Message`, boot,
//! dispatch, and the root view that composes the screens and their transitions.
//!
//! Architecture: an Elm-style controller (`update.rs`: message in, state changed, [`Task`] out)
//! drives GPUI views. Screens are plain functions of `&ZaloApp` that build GPUI elements and wire
//! clicks to messages with [`ZaloApp::on_click`]. Text fields are controlled through
//! [`runtime::Inputs`]. Motion follows M3 Expressive springs (`motion.rs`).

pub mod call_overlay;
pub mod chat;
pub mod chat_info;
pub mod composer;
pub mod demo;
pub mod icons;
pub mod login;
pub mod modals;
pub mod motion;
pub mod pictures;
pub mod runtime;
pub mod settings;
pub mod theme;
pub mod thread_list;
pub mod titlebar;
pub mod typography;
pub mod update;
pub mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{
    div, px, size, AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, ClickEvent, Context,
    Entity, ExternalPaths, Global, InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment,
    ListState, ModifiersChangedEvent, MouseMoveEvent, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, TitlebarOptions, Window, WindowAppearance, WindowBounds,
    WindowOptions,
};

use crate::backend::relay::RelayStatusDto;
use crate::backend::tray::{spawn_system_tray, TrayHandle};
pub use crate::backend::windows_hello::{HelloAvailability, HelloOutcome};
use crate::backend::{BackendEvent, DesktopBackend, StorageBreakdown};
use crate::models::{
    ActiveCall, BoardNoteItem, ChatAccent, ChatLabel, ChatMessage, CorePrefs, DesktopSettings,
    FoundUser, FriendRequest, GroupLinkInfo, GroupMember, HistorySyncStatus, MessageSearchHit,
    Person, PollDetail, ReminderItem, ScheduledMessageItem, SessionStatus, StickerInfo, ThemeMode,
    ThreadRef, ThreadSummary,
};
use crate::utils::now_ms;
use motion::{Enter, Motion};
pub use runtime::{Effect, InputOptions, Inputs, Modifiers, Task};
use theme::{hex, M3Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadFilter {
    All,
    Unread,
    Groups,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    /// The category list Settings opens on (Android's `SettingsPage.TOP`).
    Top,
    Appearance,
    Privacy,
    Notifications,
    Chats,
    Extras,
    Connection,
    Account,
    Developer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsTab {
    Friends,
    Received,
    Sent,
    FindPhone,
    NewGroup,
    JoinLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerPanel {
    None,
    Attachments,
    Stickers,
    Emoji,
    ContactCard,
}

#[derive(Debug, Clone)]
pub enum ActiveModal {
    Contacts { tab: ContactsTab },
    Forward { msg_ids: Vec<String> },
    CreatePoll,
    HistorySync,
    SavedMessages,
    Lightbox { url: String, title: String },
    MuteThread(ThreadRef),
    DeleteThread(ThreadRef),
    RemoveMember { group_id: String, user_id: String, name: String },
    ScheduleSend,
    SetReminder {
        thread_key: String,
        thread_name: String,
        text: String,
    },
    AddGroupMembers {
        group_id: String,
        group_name: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct UploadProgressState {
    pub upload_id: String,
    pub sent: u64,
    pub total: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct ThreadInfoState {
    pub members: Vec<GroupMember>,
    pub deputies: Vec<String>,
    pub creator_id: Option<String>,
    pub last_online: Option<i64>,
    pub common_groups: Vec<ThreadSummary>,
    pub board_notes: Vec<BoardNoteItem>,
    pub group_link: Option<GroupLinkInfo>,
    pub ttl_ms: u64,
    /// Your standing in this group (`ownRole` from the core); `None` until known.
    pub own_role: Option<GroupRole>,
    /// What this group's settings keep plain members from doing.
    pub locks: GroupLocks,
}

/// Why a Windows Hello prompt is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloPurpose {
    Unlock,
    /// Confirms Windows Hello works before turning it on for the app lock.
    Enable,
}

/// Your standing in a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupRole {
    Owner,
    Deputy,
    Member,
}

impl GroupRole {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "owner" => Some(Self::Owner),
            "deputy" => Some(Self::Deputy),
            "member" => Some(Self::Member),
            _ => None,
        }
    }
}

/// A group's member restrictions, from Zalo's group `setting` (1 = members may not; the owner and
/// deputies always may).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupLocks {
    /// `blockName`: change the group's name and picture.
    pub rename: bool,
    /// `setTopicOnly`: pin messages, notes and polls to the top of the chat.
    pub pin: bool,
    /// `lockCreatePost`: create notes and reminders.
    pub create_note: bool,
    /// `lockCreatePoll`: create polls.
    pub create_poll: bool,
    /// `lockSendMsg`: send messages.
    pub send: bool,
}

impl GroupLocks {
    pub fn from_settings(settings: &serde_json::Value) -> Self {
        let on = |key: &str| {
            settings.get(key).is_some_and(|v| match v {
                serde_json::Value::Bool(b) => *b,
                serde_json::Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                serde_json::Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
                _ => false,
            })
        };
        Self {
            rename: on("blockName"),
            pin: on("setTopicOnly"),
            create_note: on("lockCreatePost"),
            create_poll: on("lockCreatePoll"),
            send: on("lockSendMsg"),
        }
    }
}

/// What you may do in a group, so the UI offers only actions Zalo will accept. While the role is
/// unknown (info not loaded yet), everything is offered and Zalo has the last word.
impl ThreadInfoState {
    #[cfg(test)]
    fn group(role: GroupRole, locks: GroupLocks) -> Self {
        Self {
            own_role: Some(role),
            locks,
            ..Default::default()
        }
    }

    /// Owner or deputy.
    pub fn is_admin(&self) -> bool {
        !matches!(self.own_role, Some(GroupRole::Member))
    }
    /// Only the owner appoints or removes deputies.
    pub fn can_manage_deputies(&self) -> bool {
        matches!(self.own_role, None | Some(GroupRole::Owner))
    }
    /// Turning the invite link on or off is for the owner and deputies.
    pub fn can_manage_link(&self) -> bool {
        self.is_admin()
    }
    /// Removing members from a group is for the owner and deputies.
    pub fn can_remove_members(&self) -> bool {
        self.is_admin()
    }
    pub fn can_rename_group(&self) -> bool {
        self.is_admin() || !self.locks.rename
    }
    /// Pinned notes are created and pinned in one step, so both must be allowed.
    pub fn can_pin_note(&self) -> bool {
        self.is_admin() || !(self.locks.create_note || self.locks.pin)
    }
    pub fn can_create_poll(&self) -> bool {
        self.is_admin() || !self.locks.create_poll
    }
    pub fn can_send(&self) -> bool {
        self.is_admin() || !self.locks.send
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    Tick,
    /// The window's close button (hide to tray or quit).
    WindowCloseRequested,
    /// The window gained (`true`) or lost keyboard focus.
    WindowFocusChanged(bool),
    /// Files dropped onto the window.
    FileDropped(PathBuf),
    /// A key pressed anywhere in the window (shortcuts, Escape). `key` is GPUI's key name
    /// (`"k"`, `"escape"`, `"enter"`…).
    KeyPressed { key: String, modifiers: Modifiers },
    Backend(BackendEvent),

    // Auth / session
    StatusLoaded(Result<SessionStatus, String>),
    StartQrLogin,
    RetryConnection,
    /// Re-reads the session status quietly while it is settling.
    PollStatus,
    ToggleLoginHelp,
    Logout,
    RestartCore,
    PauseListener,
    ResumeListener,

    // App lock
    PinInputChanged(String),
    SubmitPinUnlock,
    PinSetupInputChanged(String),
    SaveAppLockPin,
    ToggleAppLock(bool),
    SetAppLockTimeout(u64),
    /// The startup Windows Hello availability check finished.
    HelloAvailabilityChecked(HelloAvailability),
    /// Show the Windows Hello prompt, to unlock or to confirm turning it on.
    RunWindowsHello(HelloPurpose),
    HelloFinished { purpose: HelloPurpose, outcome: HelloOutcome },
    /// Settings → Privacy: unlock with Windows Hello on / off.
    SetAppLockWindowsHello(bool),
    LockNow,

    // Threads & global search
    ThreadsLoaded(Result<Vec<ThreadSummary>, String>),
    // Only completions of WS-triggered fetches may release their refresh slots.
    WsThreadsLoaded(Result<Vec<ThreadSummary>, String>),
    WsMessagesLoaded(ThreadRef, Result<Vec<ChatMessage>, String>),
    SetThreadFilter(ThreadFilter),
    SelectLabelFilter(Option<i64>),
    LabelsLoaded(Result<Vec<ChatLabel>, String>),
    ToggleGlobalSearch,
    /// Opens or closes the chat list's overflow (⋮) menu.
    ToggleListMenu,
    GlobalSearchChanged(String),
    SearchHitsLoaded(Result<Vec<MessageSearchHit>, String>),
    ToggleHiddenSection,
    ToggleRequestsSection,
    ToggleThreadMenu(String),
    SelectThread(ThreadRef),
    CloseActiveThread,
    MarkAllRead,
    MarkThreadRead(ThreadRef),
    MarkThreadUnread(ThreadRef),
    TogglePinThread { tref: ThreadRef, pinned: bool },
    OpenMuteModal(ThreadRef),
    MuteThread { tref: ThreadRef, duration: String },
    ToggleHideThread(String),
    MoveRequestToMain(String),
    OpenDeleteModal(ThreadRef),
    ConfirmDeleteThread(ThreadRef),
    ToggleVipChat(String),

    // Messages & composer
    MessagesLoaded {
        key: String,
        prepend: bool,
        requested_before: Option<i64>,
        res: Result<Vec<ChatMessage>, String>,
    },
    LoadOlderMessages(ThreadRef),
    ToggleInChatSearch,
    InChatSearchChanged(String),
    InChatSearchPrev,
    InChatSearchNext,
    InChatSearchSubmit,
    ToggleChatInfo,
    /// Floating "scroll to bottom" button in the chat timeline.
    ScrollChatToBottom,
    ThreadInfoLoaded {
        key: String,
        info: ThreadInfoState,
    },
    ComposerTextChanged(String),
    ComposerSubmit,
    SendMessage,
    SendMessageResult {
        tref: ThreadRef,
        temp_id: String,
        orig_text: String,
        orig_mentions: Vec<(String, String)>,
        orig_reply: Option<ChatMessage>,
        res: Result<Option<String>, String>,
    },
    StartReply(ChatMessage),
    CancelReply,
    InsertMention { uid: String, name: String },
    ApplyQuickReply(String),
    ToggleComposerPanel(ComposerPanel),
    SetComposerPanel(ComposerPanel),
    AppendEmoji(String),
    PickAttachmentFile,
    UploadFileSelected(Option<PathBuf>),
    PasteClipboardImage,
    ToggleVoiceRecording,
    SendContactCard { tref: ThreadRef, user_id: String },
    StickerSearchChanged(String),
    SearchStickers,
    StickersLoaded(Result<Vec<StickerInfo>, String>),
    SendSticker { tref: ThreadRef, sticker: StickerInfo },

    // Message actions
    ToggleMessageActions(String),
    PeekMessage(String),
    SendReaction {
        tref: ThreadRef,
        msg_id: String,
        reaction: String,
        custom: bool,
    },
    CustomReactInputChanged(String),
    SendCustomReaction { tref: ThreadRef, msg_id: String },
    CopyText(String),
    OpenExternalUrl(String),
    RecallMessage { tref: ThreadRef, msg_id: String },
    DeleteMessage { tref: ThreadRef, msg_id: String },
    BookmarkMessage {
        thread_key: String,
        thread_name: String,
        msg: ChatMessage,
    },
    RemoveSavedMessage(String),
    OpenSavedMessages,
    TranslateMessage { msg_id: String, text: String },
    TranslationLoaded { msg_id: String, text: String },
    PinMessageAsNote { group_id: String, text: String },
    StartMultiSelect(String),
    ToggleSelectMessage(String),
    ExitMultiSelect,
    BatchForwardSelected,
    BatchDeleteSelected,

    // Polls
    FetchPoll(i64),
    PollLoaded(Result<PollDetail, String>),
    VotePollOption { poll_id: i64, option_id: i64 },
    PollNewOptionChanged { poll_id: i64, text: String },
    AddPollOption(i64),
    LockPoll(i64),
    OpenCreatePollModal,
    PollQuestionChanged(String),
    PollOptionInputChanged { index: usize, text: String },
    AddPollDraftOption,
    SetPollAllowMultiple(bool),
    SetPollAllowAdd(bool),
    SetPollAnonymous(bool),
    SetPollHideVotePreview(bool),
    SetPollExpiryHours(Option<u64>),
    SubmitCreatePoll,

    // Chat Info actions
    SetChatAccent {
        thread_key: String,
        accent: Option<ChatAccent>,
    },
    PickChatWallpaper(Option<String>),
    WallpaperPicked {
        thread_key: Option<String>,
        path: Option<PathBuf>,
    },
    ClearChatWallpaper(Option<String>),
    UpdateChatNote { thread_key: String, note: String },
    ToggleThreadLabel { label_id: i64, thread_id: String },
    SetThreadTtl { tref: ThreadRef, ttl_ms: u64 },
    AliasInputChanged(String),
    SaveFriendAlias(String),
    BlockUser { user_id: String, block: bool },
    RemoveFriend(String),
    GroupRenameInputChanged(String),
    RenameGroup(String),
    GroupNoteInputChanged(String),
    CreateGroupNote(String),
    ToggleGroupLink { group_id: String, enable: bool },
    ToggleGroupDeputy {
        group_id: String,
        user_id: String,
        add: bool,
    },
    OpenAddGroupMembers {
        group_id: String,
        group_name: String,
    },
    ToggleAddGroupMember(String),
    ConfirmAddGroupMembers,
    OpenRemoveMember { group_id: String, user_id: String, name: String },
    ConfirmRemoveMember,
    LeaveGroup { group_id: String, silent: bool },
    ExportChat {
        tref: ThreadRef,
        thread_name: String,
        format: String,
    },

    // Contacts, Friend Requests, Forward, Lightbox, History Sync, Schedule, Reminder
    CloseModal,
    OpenContacts(ContactsTab),
    FriendsLoaded(Result<Vec<Person>, String>),
    FriendRequestsLoaded {
        received: Vec<FriendRequest>,
        sent: Vec<FriendRequest>,
    },
    OpenUserThread { user_id: String, name: String },
    AcceptFriendRequest(String),
    RejectFriendRequest(String),
    CancelSentFriendRequest(String),
    PhoneQueryChanged(String),
    FindUserByPhone,
    FoundUserLoaded(Result<FoundUser, String>),
    SendFriendRequest(String),
    NewGroupNameChanged(String),
    ToggleNewGroupMember(String),
    CreateGroup,
    JoinLinkInputChanged(String),
    JoinGroupByLink,
    JoinGroupByLinkResult(Result<Option<String>, String>),
    OpenForwardModal(Vec<String>),
    ToggleForwardTarget(String),
    ConfirmForward,
    OpenLightbox { url: String, title: String },
    CopyImageToClipboard(String),
    LightboxStep(isize),
    LightboxZoom(f32),
    SaveMediaToDisk { url: String, suggested_name: String },
    /// Save an attachment to Downloads (once) and open it in its default app.
    OpenAttachment { url: String, name: String, ext: Option<String> },
    AttachmentOpened { url: String, result: Result<String, String> },
    OpenHistorySyncModal,
    HistorySyncLoaded(Result<HistorySyncStatus, String>),
    StartHistorySync,
    CancelHistorySync,
    OpenScheduleModal,
    ScheduleDelayChanged(String),
    ConfirmScheduleSend,
    RemoveScheduledMessage(String),
    OpenReminderModal {
        thread_key: String,
        thread_name: String,
        text: String,
    },
    ReminderDelayChanged(String),
    ConfirmSetReminder {
        thread_key: String,
        thread_name: String,
        text: String,
    },
    RemoveReminder(String),

    // Calls
    StartCall { user_id: String, video: bool },
    CallLoaded(Result<ActiveCall, String>),
    AnswerCall { call_id: String, video: bool },
    DeclineCall(String),
    HangUpCall,
    ToggleCallMute,
    ToggleCallCamera,
    SelectInputDevice(String),
    SelectOutputDevice(String),
    RefreshAudioDevices,

    // Settings
    OpenSettings(bool),
    SelectSettingsPage(SettingsPage),
    TapAppearancePreview,
    SetAccent(ChatAccent),
    SetDynamicColor(bool),
    SetThemeMode(ThemeMode),
    SetTintedBackground(bool),
    SetAmoledBlack(bool),
    SetReducedMotion(bool),
    SetSoftwareRendering(bool),
    SetUltraExpressive(bool),
    SetNotificationsEnabled(bool),
    SetHideNotifPreviews(bool),
    SetHideOfficialAccounts(bool),
    CorePrefsLoaded(Result<CorePrefs, String>),
    SetKeepRecalled(bool),
    SetReadReceipts(bool),
    SetSendTyping(bool),
    SetHidePreviews(bool),
    SetHideMessages(bool),
    SetHideAvatars(bool),
    SetHideNames(bool),
    SetDoubleClickReact(bool),
    SetCustomReactions(bool),
    SetSavedMessagesEnabled(bool),
    SetLabelsEnabled(bool),
    SetQuickRepliesEnabled(bool),
    QuickReplyShortcutChanged(String),
    QuickReplyTextChanged(String),
    AddQuickReply,
    RemoveQuickReply(String),
    SetNotesRemindersEnabled(bool),
    SetTranslationEnabled(bool),
    SetTranslationEndpoint(String),
    SetAlertsEnabled(bool),
    AlertKeywordInputChanged(String),
    AddAlertKeyword,
    RemoveAlertKeyword(String),
    SetQuietHoursEnabled(bool),
    SetMessageRequestsEnabled(bool),
    SetStickerExtrasEnabled(bool),
    SetScheduledEnabled(bool),
    SetCallRecordingEnabled(bool),
    SetCallRecordingBeep(bool),
    SetDataSaver(bool),
    BackupPasswordChanged(String),
    ExportBackup,
    RestoreBackup,

    // Connection & Relay
    SetServerOnDevice(bool),
    SetRemoteServerUrl(String),
    SetRemoteServerToken(String),
    ApplyServerSettings,
    RelayStatusLoaded(Result<RelayStatusDto, String>),
    ToggleRelay(bool),
    RelayHostChanged(String),
    RelayPortChanged(String),
    RelayCustomUrlChanged(String),
    ApplyRelayConfig { regenerate_token: bool },
    SelectRelayUrl(String),
    SetEcoTrayMode(bool),
    SetAutostart(bool),
    SetStartMinimized(bool),
    SetNotificationSound(bool),

    // Developer
    SetPerfOverlay(bool),
    SetReplayMode(String),
    FetchDebugLog(String),
    ClearDebugLog(String),
    DebugLogLoaded { title: String, content: String },

    // Inline voice note playback
    ToggleVoicePlayback {
        msg_id: String,
        url: String,
        duration_ms: u64,
    },
    VoicePlaybackResult(Result<(), String>),
    StopVoicePlayback,
    CycleVoiceSpeed,
    SeekVoicePlayback {
        msg_id: String,
        fraction: f32,
    },

    // In-app GitHub Releases auto-updater
    CheckForUpdates,
    /// Silent background check (shortly after launch, then every 6 hours).
    AutoCheckForUpdates,
    UpdateChecked {
        res: Result<crate::backend::updater::ReleaseInfo, String>,
        auto: bool,
    },
    DownloadUpdate,
    UpdateDownloaded {
        info: Box<crate::backend::updater::ReleaseInfo>,
        auto: bool,
        res: Result<crate::backend::updater::PreparedUpdate, String>,
    },
    /// "Restart to update": install the downloaded version and relaunch.
    LaunchUpdate,
    UpdateApplied(Result<(), String>),
    SetAutoUpdate(bool),

    // Media cache & misc
    StorageBreakdownLoaded(StorageBreakdown),
    ClearMediaCache,
    MediaCacheCleared(Result<(u64, StorageBreakdown), String>),
    ImageLoaded { url: String, picture: Result<pictures::Decoded, String> },
    ActionResult(Result<String, String>),

    // 2-process daemon synchronization
    DaemonBootstrapLoaded(Result<crate::backend::daemon_ipc::DaemonBootstrapDto, String>),
    ScheduledListLoaded(Result<serde_json::Value, String>),
    RemindersListLoaded(Result<serde_json::Value, String>),
    RelayQrLoaded {
        url: String,
        res: Result<crate::backend::relay::RelayQrDto, String>,
    },
    CoreRestarted(Result<bool, String>),
    ResyncAfterLag,
    SystemAccentLoaded(Option<String>),
    AudioDevicesLoaded {
        inputs: Vec<String>,
        outputs: Vec<String>,
    },
    ClipboardImageReady {
        tref: ThreadRef,
        res: Result<Option<(String, PathBuf)>, String>,
    },
    FinishQuit,
}

/// A single derived value, shared across renders until its inputs change.
struct Memo<K, V>(std::cell::RefCell<Option<(K, V)>>);

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self(std::cell::RefCell::new(None))
    }
}

impl<K: PartialEq, V: Clone> Memo<K, V> {
    fn get(&self, key: K, build: impl FnOnce() -> V) -> V {
        if let Some((prev, value)) = self.0.borrow().as_ref() {
            if *prev == key {
                return value.clone();
            }
        }
        let value = build();
        self.0.replace(Some((key, value.clone())));
        value
    }
}

pub struct ZaloApp {
    pub backend: DesktopBackend,
    pub _tray: Option<TrayHandle>,
    pub remote_ws_task: Option<tokio::task::JoinHandle<()>>,

    pub settings: DesktopSettings,
    pub core_prefs: CorePrefs,
    pub status: SessionStatus,
    pub core_starting_since: i64,
    pub core_error: Option<String>,
    pub system_dark: bool,
    pub system_accent_hex: Option<String>,
    pub window_width: f32,
    pub window_height: f32,
    /// The open window, or `None` while closed to the tray.
    pub window: Option<AnyWindowHandle>,
    /// Whether the window has keyboard focus (false while it is behind others or hidden to the tray).
    pub window_focused: bool,
    /// Hidden to the tray by the close button (eco tray mode); timers stop and memory is released.
    pub hidden_to_tray: bool,

    pub login_help_expanded: bool,
    pub app_locked: bool,
    pub pin_input: String,
    pub pin_error: Option<String>,
    pub last_activity_ms: i64,
    /// Windows Hello on this PC (`None` until checked at startup).
    pub hello_availability: Option<HelloAvailability>,
    /// A Windows Hello prompt is showing.
    pub hello_in_progress: bool,
    /// Windows Hello was already offered for the current lock (it isn't offered again by itself
    /// after the user cancels; the lock screen's button still works).
    pub hello_prompted: bool,
    /// The window's HWND, which the Windows Hello prompt is parented to (`None` while closed).
    pub hwnd: Option<isize>,

    pub settings_open: bool,
    pub settings_page: SettingsPage,
    pub preview_tap_count: u8,
    pub pin_setup_input: String,
    pub new_quick_reply_shortcut: String,
    pub new_quick_reply_text: String,
    pub new_alert_keyword: String,
    pub backup_password: String,
    pub relay_status: Option<RelayStatusDto>,
    pub relay_host_input: String,
    pub relay_port_input: String,
    pub relay_custom_url_input: String,
    pub debug_log_title: String,
    pub debug_log_text: String,
    pub replay_mode: String,
    pub update_state: crate::backend::updater::UpdateState,

    pub threads: Vec<ThreadSummary>,
    pub filter: ThreadFilter,
    pub active_label_id: Option<i64>,
    pub labels: Vec<ChatLabel>,
    pub search_open: bool,
    /// The chat list's overflow (⋮) menu is showing.
    pub list_menu_open: bool,
    pub search_query: String,
    pub search_hits: Vec<MessageSearchHit>,
    pub hidden_expanded: bool,
    pub requests_expanded: bool,
    pub thread_menu_open: Option<String>,

    pub active_thread: Option<ThreadRef>,
    pub messages_by_thread: HashMap<String, Vec<ChatMessage>>,
    pub loading_older_threads: HashSet<String>,
    pub no_more_history_threads: HashSet<String>,
    pub polls: HashMap<i64, PollDetail>,
    pub poll_new_option: HashMap<i64, String>,
    pub typing_by_thread: HashMap<String, (String, i64)>,
    pub upload_progress_by_thread: HashMap<String, UploadProgressState>,
    pub composer_text: String,
    /// `(uid, name)` pairs chosen from the `@mention` picker so `SendMessage` computes UTF-16
    /// offsets and sends real Zalo mentions.
    pub composer_mentions: Vec<(String, String)>,
    pub drafts_dirty: bool,
    pub reply_to: Option<ChatMessage>,
    pub composer_panel: ComposerPanel,
    pub in_chat_search_open: bool,
    pub in_chat_search_query: String,
    pub in_chat_search_cursor: usize,
    pub keyboard_modifiers: Modifiers,
    pub expanded_msg_id: Option<String>,
    pub custom_react_input: String,
    pub multi_select_mode: bool,
    pub selected_msg_ids: HashSet<String>,
    pub peeked_msg_ids: HashSet<String>,
    pub translations: HashMap<String, String>,
    pub recording_voice: bool,
    pub recording_started_ms: i64,
    pub sticker_query: String,
    pub sticker_results: Vec<StickerInfo>,

    pub chat_info_open: bool,
    pub thread_info: HashMap<String, ThreadInfoState>,
    pub group_rename_input: String,
    pub group_note_input: String,
    pub alias_input: String,

    pub active_modal: Option<ActiveModal>,
    pub friends: Vec<Person>,
    pub friend_requests: Vec<FriendRequest>,
    pub sent_requests: Vec<FriendRequest>,
    pub phone_query: String,
    pub found_user: Option<FoundUser>,
    pub new_group_name: String,
    pub new_group_members: HashSet<String>,
    pub add_group_member_targets: HashSet<String>,
    pub join_link_input: String,
    pub join_link_busy: bool,
    pub join_link_error: Option<String>,
    pub forward_targets: HashSet<String>,
    pub poll_question_input: String,
    pub poll_options_input: Vec<String>,
    pub poll_allow_multiple: bool,
    pub poll_allow_add: bool,
    pub poll_anonymous: bool,
    pub poll_hide_vote_preview: bool,
    pub poll_expiry_hours: Option<u64>,
    pub history_sync: HistorySyncStatus,
    pub schedule_delay_mins: String,
    pub reminder_delay_mins: String,
    pub scheduled_items: Vec<ScheduledMessageItem>,
    pub reminder_items: Vec<ReminderItem>,

    pub active_call: Option<ActiveCall>,
    pub call_muted: bool,
    pub call_camera_on: bool,
    pub call_video_frame: Option<crate::backend::call_media::CallVideoFrame>,
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,
    pub selected_input_device: Option<String>,
    pub selected_output_device: Option<String>,

    pub storage_breakdown: StorageBreakdown,
    /// Downloaded pictures by URL, decoded and kept under a memory budget (see `pictures.rs`).
    pub pictures: pictures::PictureStore,
    pub image_inflight: HashSet<String>,
    /// Attachment links being downloaded to open, so a double click downloads once.
    pub attachments_opening: HashSet<String>,
    /// Pictures whose last download or decode failed (shown as an error, not a spinner).
    pub image_failed: HashSet<String>,
    pub lightbox_gallery: Vec<(String, String)>,
    pub lightbox_index: usize,
    pub lightbox_zoom: f32,
    pub toast: Option<(String, i64)>,
    pub frame_count: u64,
    /// In 2-process daemon mode, close-during-active-call defers GUI exit until the call ends.
    pub exit_after_call: bool,
    /// True while the GUI's `/daemon/ws` connection to the background daemon is reconnecting.
    pub daemon_disconnected: bool,

    /// Serializes `PUT /daemon/settings` requests so rapid setting clicks (e.g. switching chat
    /// colors) always land in order and don't race against `SettingsSynced` pushes.
    pub settings_save_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// Number of local daemon settings saves currently in flight; while non-zero, echoed
    /// `SettingsSynced` snapshots from earlier saves are ignored so newer local edits stick.
    pub settings_save_inflight: std::sync::Arc<std::sync::atomic::AtomicUsize>,

    /// Demo mode (`ZALO_DEMO=1`): sample data, backend events ignored. See `demo.rs`.
    pub demo: bool,

    // ---- GPUI view state ----
    /// Controlled text fields (see `runtime::Inputs`).
    pub inputs: Inputs,
    /// Virtualized chat timeline (bottom-anchored, follows new messages). The chat view resets
    /// its item count to the number of display rows whenever they change.
    pub chat_list: ListState,
    /// Row count `chat_list` was last reset to, for which chat, and at which media load generation.
    pub chat_list_rows: std::cell::Cell<(usize, u64, u64)>,
    /// Set when older messages were prepended to the active thread so `chat_list` splices at `0..0`
    /// and shifts the scroll anchor instead of jumping back to row 0.
    pub chat_list_prepended: std::cell::Cell<bool>,
    /// True while the active chat's timeline is scrolled away from the newest message
    /// (drives the floating "scroll to bottom" button).
    pub chat_scrolled_up: bool,
    /// Incoming messages that arrived in the active thread while `chat_scrolled_up`.
    pub chat_unread_below: usize,
    // Revisions track collection writes. Cheap view options are part of the cache keys.
    chat_layout_rev: u64,
    chat_layout: chat::LayoutCache,
    chat_search: chat::SearchCache,
    chat_media_urls: update::MediaUrls,
    thread_items: thread_list::ItemsCache,
    unread_count: Memo<u64, usize>,
    thread_list_rev: u64,
    ws_refreshes: update::WsRefreshes,
    /// Re-measure virtualized rows when an image used by the active chat finishes decoding.
    pub chat_media_gen: u64,
    /// Snapshots kept while an overlay animates out after its state was cleared.
    pub last_modal: Option<ActiveModal>,
    pub last_toast: Option<String>,
    pub last_open_thread: Option<ThreadSummary>,
    last_title: String,
    last_theme_palette: Option<M3Palette>,
    window_subscriptions: Vec<Subscription>,
    _loops: Vec<gpui_kit::Task<()>>,
}

/// Holds the app entity so it outlives the window (closing to the tray drops the window).
struct AppEntity(#[allow(dead_code)] Entity<ZaloApp>);
impl Global for AppEntity {}

impl ZaloApp {
    /// Builds the app state in standalone single-process (or demo) mode. Call [`ZaloApp::start`]
    /// once the entity exists to begin fetching and listening.
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Demo mode keeps its own data folder, so it never touches the real session or settings.
        let backend = if demo::requested().is_some() {
            DesktopBackend::with_root_dir(std::env::temp_dir().join("zalom3ui-demo"))
        } else {
            DesktopBackend::new()
        };
        Self::with_backend(backend, cx)
    }

    /// Builds the app state against a specific [`DesktopBackend`] (single-process or daemon-attached).
    pub fn with_backend(backend: DesktopBackend, cx: &mut Context<Self>) -> Self {
        let daemon_mode = backend.is_daemon_mode();
        let settings = backend.load_desktop_settings();
        // Loaded asynchronously in `start()` so Linux `gdbus`/`gsettings` never stall window creation.
        let system_accent_hex = None;
        let app_locked = settings.app_lock_configured();

        // In 2-process daemon mode, the headless daemon owns the OS system tray icon and the
        // remote-server WebSocket; single-process mode owns them locally.
        let tray = if daemon_mode {
            None
        } else {
            let (tray_tx, mut tray_rx) = tokio::sync::broadcast::channel(32);
            let t = spawn_system_tray(tray_tx);
            let backend_tray = backend.clone();
            runtime::tokio_runtime().spawn(async move {
                while let Ok(ev) = tray_rx.recv().await {
                    backend_tray.emit_event(ev);
                }
            });
            t
        };

        let remote_ws_task =
            if !daemon_mode && !settings.server.on_device && !settings.server.server_url.is_empty()
            {
                Some(backend.spawn_remote_ws(settings.server.clone()))
            } else {
                None
            };

        let relay_status = if daemon_mode {
            None
        } else {
            backend.relay.get_status().ok()
        };
        let relay_host_input = relay_status
            .as_ref()
            .map(|r| r.host.clone())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let relay_port_input = relay_status
            .as_ref()
            .map(|r| r.port.to_string())
            .unwrap_or_else(|| "3000".to_string());

        // Populated asynchronously in `start()` so audio backend probing never stalls window startup.
        let input_devices = Vec::new();
        let output_devices = Vec::new();

        let scheduled_items: Vec<ScheduledMessageItem> =
            serde_json::from_value(backend.scheduler.scheduled_list()).unwrap_or_default();
        let reminder_items: Vec<ReminderItem> =
            serde_json::from_value(backend.scheduler.reminders_list()).unwrap_or_default();

        apply_motion_preference(settings.reduced_motion, cx);

        let chat_list = ListState::new(0, ListAlignment::Bottom, px(1200.0));
        chat_list.set_follow_mode(gpui_kit::FollowMode::Tail);
        let scroll_view = cx.weak_entity();
        chat_list.set_scroll_handler(move |ev, _window, cx| {
            // Only show "scroll to bottom" when at least one message lies below the viewport.
            let scrolled_up = ev.count > 0 && !ev.is_following_tail && ev.visible_range.end < ev.count;
            let _ = scroll_view.update(cx, |app, cx| {
                if app.chat_scrolled_up != scrolled_up {
                    app.chat_scrolled_up = scrolled_up;
                    if !scrolled_up {
                        app.chat_unread_below = 0;
                    }
                    cx.notify();
                }
            });
            if ev.count > 0 && !ev.is_following_tail && ev.visible_range.start <= 3 {
                let _ = scroll_view.update(cx, |app, cx| {
                    if let Some(tref) = app.active_thread.clone() {
                        let key = tref.key();
                        if !app.loading_older_threads.contains(&key)
                            && !app.no_more_history_threads.contains(&key)
                        {
                            app.dispatch(Message::LoadOlderMessages(tref), cx);
                        }
                    }
                });
            }
        });

        let now = now_ms();
        Self {
            backend: backend.clone(),
            _tray: tray,
            remote_ws_task,
            settings: settings.clone(),
            core_prefs: CorePrefs::default(),
            status: SessionStatus {
                state: "starting".to_string(),
                ..Default::default()
            },
            core_starting_since: now,
            core_error: None,
            system_dark: false,
            system_accent_hex,
            window_width: 1180.0,
            window_height: 760.0,
            window: None,
            window_focused: true,
            hidden_to_tray: false,
            login_help_expanded: false,
            app_locked,
            pin_input: String::new(),
            pin_error: None,
            last_activity_ms: now,
            hello_availability: None,
            hello_in_progress: false,
            hello_prompted: false,
            hwnd: None,
            settings_open: false,
            settings_page: SettingsPage::Top,
            preview_tap_count: 0,
            pin_setup_input: String::new(),
            new_quick_reply_shortcut: String::new(),
            new_quick_reply_text: String::new(),
            new_alert_keyword: String::new(),
            backup_password: String::new(),
            relay_status,
            relay_host_input,
            relay_port_input,
            relay_custom_url_input: String::new(),
            debug_log_title: String::new(),
            debug_log_text: String::new(),
            replay_mode: "null".to_string(),
            update_state: crate::backend::updater::UpdateState::Idle,
            threads: Vec::new(),
            filter: ThreadFilter::All,
            active_label_id: None,
            labels: Vec::new(),
            search_open: false,
            list_menu_open: false,
            search_query: String::new(),
            search_hits: Vec::new(),
            hidden_expanded: false,
            requests_expanded: false,
            thread_menu_open: None,
            active_thread: None,
            messages_by_thread: HashMap::new(),
            loading_older_threads: HashSet::new(),
            no_more_history_threads: HashSet::new(),
            polls: HashMap::new(),
            poll_new_option: HashMap::new(),
            typing_by_thread: HashMap::new(),
            upload_progress_by_thread: HashMap::new(),
            composer_text: String::new(),
            composer_mentions: Vec::new(),
            drafts_dirty: false,
            reply_to: None,
            composer_panel: ComposerPanel::None,
            in_chat_search_open: false,
            in_chat_search_query: String::new(),
            in_chat_search_cursor: 0,
            keyboard_modifiers: Modifiers::default(),
            expanded_msg_id: None,
            custom_react_input: String::new(),
            multi_select_mode: false,
            selected_msg_ids: HashSet::new(),
            peeked_msg_ids: HashSet::new(),
            translations: HashMap::new(),
            recording_voice: false,
            recording_started_ms: 0,
            sticker_query: String::new(),
            sticker_results: Vec::new(),
            chat_info_open: false,
            thread_info: HashMap::new(),
            group_rename_input: String::new(),
            group_note_input: String::new(),
            alias_input: String::new(),
            active_modal: None,
            friends: Vec::new(),
            friend_requests: Vec::new(),
            sent_requests: Vec::new(),
            phone_query: String::new(),
            found_user: None,
            new_group_name: String::new(),
            new_group_members: HashSet::new(),
            add_group_member_targets: HashSet::new(),
            join_link_input: String::new(),
            join_link_busy: false,
            join_link_error: None,
            forward_targets: HashSet::new(),
            poll_question_input: String::new(),
            poll_options_input: vec![String::new(), String::new()],
            poll_allow_multiple: false,
            poll_allow_add: true,
            poll_anonymous: false,
            poll_hide_vote_preview: false,
            poll_expiry_hours: None,
            history_sync: HistorySyncStatus::default(),
            schedule_delay_mins: "30".to_string(),
            reminder_delay_mins: "15".to_string(),
            scheduled_items,
            reminder_items,
            active_call: None,
            call_muted: false,
            call_camera_on: false,
            call_video_frame: None,
            input_devices,
            output_devices,
            selected_input_device: None,
            selected_output_device: None,
            storage_breakdown: StorageBreakdown::default(),
            pictures: pictures::PictureStore::default(),
            image_inflight: HashSet::new(),
            attachments_opening: HashSet::new(),
            image_failed: HashSet::new(),
            lightbox_gallery: Vec::new(),
            lightbox_index: 0,
            lightbox_zoom: 1.0,
            toast: None,
            frame_count: 0,
            exit_after_call: false,
            daemon_disconnected: false,
            settings_save_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            settings_save_inflight: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            demo: false,
            inputs: Inputs::default(),
            chat_list,
            chat_list_rows: std::cell::Cell::new((usize::MAX, 0, 0)),
            chat_list_prepended: std::cell::Cell::new(false),
            chat_scrolled_up: false,
            chat_unread_below: 0,
            chat_layout_rev: 1,
            chat_layout: Default::default(),
            chat_search: Default::default(),
            chat_media_urls: Default::default(),
            thread_items: Default::default(),
            unread_count: Default::default(),
            thread_list_rev: 1,
            ws_refreshes: Default::default(),
            chat_media_gen: 0,
            last_modal: None,
            last_toast: None,
            last_open_thread: None,
            last_title: String::new(),
            last_theme_palette: None,
            window_subscriptions: Vec::new(),
            _loops: Vec::new(),
        }
    }

    /// Starts the backend event listener and the housekeeping timer, and fetches the session.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = demo::requested() {
            demo::populate(self, &view);
            return;
        }
        // Backend events (Zalo socket, relay, calls, tray, daemon IPC) -> Message::Backend.
        let mut rx = self.backend.subscribe_events();
        self._loops.push(cx.spawn(async move |this, cx| loop {
            match rx.recv().await {
                Ok(ev) => {
                    if this
                        .update(cx, |app, cx| app.dispatch(Message::Backend(ev), cx))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!("UI event loop lagged by {skipped} events; resyncing");
                    if this
                        .update(cx, |app, cx| app.dispatch(Message::ResyncAfterLag, cx))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }));

        // While the saved session reconnects, ask for the status too: a missed `status` event would
        // otherwise leave the "Reconnecting" screen up until "Retry now" is pressed.
        self._loops.push(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            if this
                .update(cx, |app, cx| {
                    if app.status.is_settling() {
                        app.dispatch(Message::PollStatus, cx);
                    }
                })
                .is_err()
            {
                break;
            }
        }));

        // Background update checks: shortly after launch, then every 6 hours.
        self._loops.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(20)).await;
            loop {
                if this
                    .update(cx, |app, cx| app.dispatch(Message::AutoCheckForUpdates, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(6 * 60 * 60)).await;
            }
        }));

        // Housekeeping ticks at the interval `tick_interval` asks for (none while hidden).
        self._loops.push(cx.spawn(async move |this, cx| {
            let mut last_tick = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(interval) = this.read_with(cx, |app, _| app.tick_interval()) else {
                    break;
                };
                if let Some(interval) = interval {
                    if last_tick.elapsed() + Duration::from_millis(50) >= interval {
                        last_tick = Instant::now();
                        if this.update(cx, |app, cx| app.dispatch(Message::Tick, cx)).is_err() {
                            break;
                        }
                    }
                }
            }
        }));

        let accent_backend = self.backend.clone();
        let accent_task = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || accent_backend.system_accent_hex())
                    .await
                    .ok()
                    .flatten()
            },
            Message::SystemAccentLoaded,
        );
        let audio_backend = self.backend.clone();
        let audio_devices_task = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let inputs = audio_backend.call_media.list_input_devices();
                    let outputs = audio_backend.call_media.list_output_devices();
                    (inputs, outputs)
                })
                .await
                .unwrap_or_default()
            },
            |(inputs, outputs)| Message::AudioDevicesLoaded { inputs, outputs },
        );

        let init = if self.backend.is_daemon_mode() {
            let b = self.backend.clone();
            Task::batch(vec![
                Task::perform(
                    async move { b.bootstrap_from_daemon().await },
                    Message::DaemonBootstrapLoaded,
                ),
                self.check_windows_hello_task(),
                accent_task,
                audio_devices_task,
            ])
        } else {
            Task::batch(vec![
                self.fetch_status_task(),
                self.fetch_core_prefs_task(),
                self.check_windows_hello_task(),
                accent_task,
                audio_devices_task,
            ])
        };
        self.run_task(init, cx);
    }

    /// Runs one message through the controller and carries out the tasks it returns.
    pub fn dispatch(&mut self, message: Message, cx: &mut Context<Self>) {
        if self.demo && matches!(message, Message::Backend(_)) {
            return;
        }
        let reduced_before = self.settings.reduced_motion;
        let task = self.update(message);
        if self.settings.reduced_motion != reduced_before {
            apply_motion_preference(self.settings.reduced_motion, cx);
        }
        self.run_task(task, cx);
        cx.notify();
    }

    /// A click handler that dispatches `message` (for `.on_click(...)` on any stateful element).
    /// Non-`Noop` handlers stop event propagation so clicking an inner control (e.g. a link,
    /// photo, or overlay button) never also triggers an ancestor click handler.
    pub fn on_click(
        message: Message,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            if !matches!(message, Message::Noop) {
                cx.stop_propagation();
            }
            let _ = view.update(cx, |app, cx| app.dispatch(message.clone(), cx));
        }
    }

    /// A generic event handler that dispatches `message`, for listeners other than clicks
    /// (`on_mouse_down`, `on_hover`, …).
    pub fn on_event<E: ?Sized + 'static>(
        message: Message,
        cx: &Context<Self>,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_: &E, _: &mut Window, cx: &mut App| {
            if !matches!(message, Message::Noop) {
                cx.stop_propagation();
            }
            let _ = view.update(cx, |app, cx| app.dispatch(message.clone(), cx));
        }
    }

    pub(crate) fn run_task(&mut self, task: Task<Message>, cx: &mut Context<Self>) {
        match task {
            Task::None => {}
            Task::Done(message) => self.dispatch(message, cx),
            Task::Batch(tasks) => {
                for t in tasks {
                    self.run_task(t, cx);
                }
            }
            Task::Future(future) => {
                let handle = runtime::tokio_runtime().spawn(future);
                cx.spawn(async move |this, cx| {
                    if let Ok(message) = handle.await {
                        let _ = this.update(cx, |app, cx| app.dispatch(message, cx));
                    }
                })
                .detach();
            }
            Task::Effect(effect) => self.apply_effect(effect, cx),
        }
    }

    fn apply_effect(&mut self, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::FocusInput(key) => self.inputs.request_focus(key),
            Effect::ScrollChatToRow(row) => self.chat_list.scroll_to_reveal_item(row),
            Effect::ScrollChatToBottom => self.chat_list.scroll_to_end(),
            Effect::HideToTray => {
                if let Some(handle) = self.window.take() {
                    self.window_subscriptions.clear();
                    self.inputs.clear();
                    App::defer(cx, move |cx| {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    });
                }
            }
            Effect::ShowWindow => match self.window {
                Some(handle) => App::defer(cx, move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }),
                None => {
                    let entity = cx.entity();
                    App::defer(cx, move |cx| open_main_window(entity, cx));
                }
            },
            Effect::Quit => cx.quit(),
        }
    }

    /// The current motion scheme (Settings → Appearance: Ultra expressive, Reduced motion).
    pub fn motion(&self) -> Motion {
        Motion {
            expressive: self.settings.appearance.ultra_expressive,
            reduced: self.settings.reduced_motion,
        }
    }

    /// A downloaded picture ready for `img(ImageSource::Render(..))`, if it's in memory. A picture
    /// dropped to save memory returns `None` and is fetched again after this frame.
    pub fn image(&self, url: &str) -> Option<pictures::Picture> {
        self.pictures.get(url)
    }

    /// Whether the picture was downloaded, even if it's been dropped from memory since. Use this,
    /// not `image()`, to choose a layout, so the layout doesn't change while it comes back.
    pub fn has_image(&self, url: &str) -> bool {
        self.pictures.known(url)
    }

    /// Width and height of a downloaded picture's source.
    pub fn image_size(&self, url: &str) -> Option<(u32, u32)> {
        self.pictures.source_size(url)
    }

    /// Fetches the dropped pictures that drawing asked for (from the disk cache, normally).
    fn fetch_wanted_pictures(&mut self, cx: &mut Context<Self>) {
        for url in self.pictures.take_wanted() {
            let side = self.pictures.dropped_max_side(&url).unwrap_or(pictures::MAX_SIDE);
            if let Some(task) = self.queue_picture_fetch(&url, side) {
                self.run_task(task, cx);
            }
        }
    }

    /// The palette for the open chat, with its per-chat accent applied.
    pub fn chat_palette(&self, base: &M3Palette, thread_key: &str) -> M3Palette {
        match self.settings.chat_accents.get(thread_key).copied() {
            Some(acc) => base.with_chat_accent(
                &self.settings.appearance,
                self.system_dark,
                self.system_accent_hex.as_deref(),
                Some(acc),
            ),
            None => *base,
        }
    }

    /// Points gpui-component's theme (used inside text fields, scrollbars, popovers) at the M3
    /// palette and Roboto.
    fn sync_component_theme(&mut self, p: &M3Palette, cx: &mut App) {
        if self.last_theme_palette.as_ref() == Some(p) {
            return;
        }
        self.last_theme_palette = Some(*p);
        let theme = gpui_kit::component::Theme::global_mut(cx);
        theme.font_family = typography::ROBOTO.into();
        theme.font_size = px(15.0);
        theme.focus_ring = false;
        theme.shadow = false;
        let c = &mut theme.colors;
        c.foreground = p.on_surface.into();
        c.background = p.surface.into();
        c.muted = p.surface_container_high.into();
        c.muted_foreground = p.on_surface_variant.into();
        c.caret = p.primary.into();
        c.selection = p.primary.alpha(0.28).into();
        c.border = p.outline_variant.into();
        c.input = p.outline.into();
        c.ring = p.primary.into();
        c.primary = p.primary.into();
        c.primary_foreground = p.on_primary.into();
        c.popover = p.surface_container.into();
        c.popover_foreground = p.on_surface.into();
        c.accent = p.secondary_container.into();
        c.accent_foreground = p.on_secondary_container.into();
        c.scrollbar = theme::Color::TRANSPARENT.into();
        c.scrollbar_thumb = p.on_surface_variant.alpha(0.35).into();
        c.scrollbar_thumb_hover = p.on_surface_variant.alpha(0.55).into();
        c.link = p.primary.into();
        c.overlay = theme::SCRIM.into();
    }
}

/// The window's Win32 handle (`HWND`), to parent system prompts such as Windows Hello.
fn native_window_handle(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // `Window::window_handle` is also an inherent GPUI method: call the trait's.
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Settings → Reduced motion on: always reduce. Off: follow the system, like Android's animation
/// scale (Windows: Accessibility → Visual effects → Animation effects).
fn apply_motion_preference(reduced: bool, cx: &mut App) {
    use gpui_kit::base::{set_reduce_motion_preference, ReduceMotionPreference};
    let preference = if reduced {
        ReduceMotionPreference::Reduce
    } else {
        ReduceMotionPreference::System
    };
    set_reduce_motion_preference(preference, cx);
}

/// Opens (or re-opens, after the tray) the main window with `app` as its root view.
pub fn open_main_window(app: Entity<ZaloApp>, cx: &mut App) {
    let (w, h) = demo::window_size().unwrap_or((1180.0, 760.0));
    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(420.0), px(520.0))),
        titlebar: Some(TitlebarOptions {
            title: Some("Zalỏ".into()),
            ..Default::default()
        }),
        // Matches packaging/linux/zalom3ui.desktop so GNOME/KDE pair the window with its launcher.
        app_id: Some(if cfg!(target_os = "linux") { "zalom3ui" } else { "com.zalom3ui.windows" }.into()),
        ..Default::default()
    };
    let view = app.clone();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        let on_close = view.clone();
        window.on_window_should_close(cx, move |_, cx| {
            on_close.update(cx, |app, cx| app.dispatch(Message::WindowCloseRequested, cx));
            // The controller closes the window itself (to the tray) or quits.
            false
        });
        view.update(cx, |app, cx| {
            app.window_subscriptions = vec![
                cx.observe_window_activation(window, |app, window, cx| {
                    let active = window.is_window_active();
                    if active != app.window_focused {
                        app.dispatch(Message::WindowFocusChanged(active), cx);
                    }
                }),
                cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            ];
        });
        view
    });
    match opened {
        Ok((handle, _)) => app.update(cx, |app, cx| {
            app.window = Some(handle);
            if app.hidden_to_tray {
                app.dispatch(Message::WindowFocusChanged(true), cx);
            }
        }),
        Err(err) => tracing::error!("Failed to open the main window: {err}"),
    }
}

/// Creates the app entity, starts it, and opens the window (unless `start_minimized` is set and
/// the system tray is available, in which case the app stays headless in Eco Tray until opened).
pub fn launch_with_options(cx: &mut App, start_minimized: bool) {
    typography::register_fonts(cx);
    let app = cx.new(ZaloApp::new);
    app.update(cx, |app, cx| app.start(cx));
    cx.set_global(AppEntity(app.clone()));
    let can_start_in_tray = start_minimized && app.read(cx)._tray.is_some();
    if can_start_in_tray {
        app.update(cx, |app, _| {
            app.hidden_to_tray = true;
            app.window_focused = false;
        });
    } else {
        open_main_window(app, cx);
    }
}

/// Creates the app entity, starts it, and opens the window. Called from `main` inside
/// `Application::run`.
pub fn launch(cx: &mut App) {
    launch_with_options(cx, false);
}

/// Launches the GPUI window attached to an already-running headless tray daemon (`--ui` mode).
pub fn launch_with_daemon(
    cx: &mut App,
    root_dir: PathBuf,
    lock: crate::backend::daemon_ipc::DaemonLock,
) {
    typography::register_fonts(cx);
    let backend = DesktopBackend::with_daemon(root_dir, lock);
    let app = cx.new(|cx| ZaloApp::with_backend(backend, cx));
    app.update(cx, |app, cx| app.start(cx));
    cx.set_global(AppEntity(app.clone()));
    open_main_window(app, cx);
}

impl Render for ZaloApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ---- Window-derived state ----
        let viewport = window.viewport_size();
        self.window_width = f32::from(viewport.width);
        // Fractional compositor transforms can smear RGB subpixel coverage.
        #[cfg(target_os = "linux")]
        {
            typography::DISPLAY_SCALE.set(window.scale_factor());
            let mode = if window.scale_factor().fract() != 0.0 {
                gpui_kit::TextRenderingMode::Grayscale
            } else {
                gpui_kit::TextRenderingMode::PlatformDefault
            };
            cx.set_text_rendering_mode(mode);
        }
        self.window_height = f32::from(viewport.height);
        self.system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.inputs.apply_focus_requests(window, cx);

        // ---- Pictures: stay within the memory budget, free the GPU textures of dropped pictures,
        // and after this frame fetch again the dropped ones it drew.
        self.pictures.enforce_budget();
        self.pictures.release_textures(window);
        if self.pictures.has_dropped() {
            let this = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |app, cx| app.fetch_wanted_pictures(cx));
            });
        }

        // ---- Windows Hello: prompts are parented to this window. Locked with Hello on, it is
        // offered by itself once per lock, when the window is in front.
        self.hwnd = native_window_handle(window);
        if self.app_locked
            && self.hello_usable()
            && self.hello_availability == Some(HelloAvailability::Available)
            && !self.hello_prompted
            && !self.hello_in_progress
            && self.window_focused
            && self.hwnd.is_some()
        {
            self.hello_prompted = true;
            let this = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.dispatch(Message::RunWindowsHello(HelloPurpose::Unlock), cx)
                });
            });
        }
        let title = self.title();
        if title != self.last_title {
            window.set_window_title(&title);
            self.last_title = title;
        }
        let p = self.current_palette();
        self.sync_component_theme(&p, cx);

        // Snapshots for exit animations (the state is gone by the time they animate out).
        if let Some(m) = &self.active_modal {
            self.last_modal = Some(m.clone());
        }
        if let Some((t, _)) = &self.toast {
            self.last_toast = Some(t.clone());
        }
        let active_thread_summary = self
            .active_thread
            .as_ref()
            .and_then(|tr| self.threads.iter().find(|t| t.kind == tr.kind && t.id == tr.id))
            .cloned();
        if let Some(t) = &active_thread_summary {
            self.last_open_thread = Some(t.clone());
        }

        let app: &ZaloApp = self;
        let motion = app.motion();

        let content: AnyElement = if app.app_locked {
            motion::enter(
                div().size_full().child(modals::view_app_lock(app, &p, window, cx)),
                "app-lock",
                Enter::Fade,
                motion,
            )
            .into_any_element()
        } else {
            root_layers(app, &p, active_thread_summary.as_ref(), window, cx)
        };
        // Linux compositors without server-side decorations (GNOME): draw our own title bar.
        let window_title = self.last_title.clone();
        let content = titlebar::wrap(content, &window_title, &p, window, cx);

        div()
            .id("zalo-root")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(p.background)
            .text_color(p.on_surface)
            .font(typography::root_font())
            .capture_key_down(cx.listener(|app, ev: &KeyDownEvent, _, cx| {
                let modifiers = Modifiers::from(&ev.keystroke.modifiers);
                app.dispatch(
                    Message::KeyPressed {
                        key: ev.keystroke.key.clone(),
                        modifiers,
                    },
                    cx,
                );
            }))
            .on_modifiers_changed(cx.listener(|app, ev: &ModifiersChangedEvent, _, _| {
                app.keyboard_modifiers = Modifiers::from(&ev.modifiers);
            }))
            // Activity for the app-lock timer. No redraw: moving the mouse costs nothing.
            .on_mouse_move(cx.listener(|app, _: &MouseMoveEvent, _, _| {
                app.last_activity_ms = now_ms();
            }))
            .on_drop(cx.listener(|app, paths: &ExternalPaths, _, cx| {
                for path in paths.paths() {
                    app.dispatch(Message::FileDropped(path.clone()), cx);
                }
            }))
            .child(content)
    }
}

/// Everything under the app lock: the screen (login / chat workspace / settings) plus overlay
/// layers (dialogs, call, snackbar, perf), each with Android-style enter and exit motion.
fn root_layers(
    app: &ZaloApp,
    p: &M3Palette,
    active_thread: Option<&ThreadSummary>,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let mut root = div().size_full().relative();

    // ---- Settings: a full-screen page that slides in from the end edge over the app (shared
    // axis X, like opening an Android settings activity) and slides back out when closed.
    let settings = motion::presence(
        "settings-page",
        app.settings_open,
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    let settings_covering = settings.should_render() && settings.progress >= 0.999;

    if !settings_covering {
        let base: AnyElement = if !app.status.is_logged_in() {
            motion::enter(
                div().size_full().child(login::view_login(app, p, window, cx)),
                "login-screen",
                Enter::Fade,
                motion,
            )
            .into_any_element()
        } else {
            motion::enter(
                div().size_full().child(workspace(app, p, active_thread, window, cx)),
                "workspace",
                Enter::Fade,
                motion,
            )
            .into_any_element()
        };
        root = root.child(base);
    }

    if settings.should_render() {
        let t = settings.progress;
        root = root.child(
            div()
                .id("settings-overlay")
                .occlude()
                .absolute()
                .inset_0()
                .left(px((1.0 - t) * 96.0))
                .opacity(t)
                .bg(p.surface)
                .child(settings::view_settings(app, p, window, cx)),
        );
    }

    // ---- Dialogs (scrim fade + surface rise), kept on screen while they animate out.
    let modal = motion::presence(
        "modal-layer",
        app.active_modal.is_some(),
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if modal.should_render() {
        if let Some(m) = app.active_modal.as_ref().or(app.last_modal.as_ref()) {
            root = root.child(modals::view_modal(app, m, p, modal.progress, window, cx));
        }
    }

    if let Some(call) = call_overlay::view_call_overlay(app, p, window, cx) {
        root = root.child(call);
    }

    // ---- Snackbar: rises from the bottom edge and fades.
    let snack = motion::presence(
        "snackbar",
        app.toast.is_some(),
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if snack.should_render() {
        let text: SharedString = app
            .toast
            .as_ref()
            .map(|(t, _)| t.clone())
            .or_else(|| app.last_toast.clone())
            .unwrap_or_default()
            .into();
        root = root.child(widgets::snackbar(text, p, snack.progress));
    }

    if app.settings.perf_overlay {
        let perf = format!(
            "GPUI · tick #{} · imgs: {} ({} MB) · threads: {}",
            app.frame_count,
            app.pictures.len(),
            app.pictures.bytes() / (1024 * 1024),
            app.threads.len()
        );
        root = root.child(
            div()
                .absolute()
                .top(px(68.0))
                .right(px(12.0))
                .px(px(10.0))
                .py(px(4.0))
                .rounded_full()
                .bg(theme::Color::from_rgba(0.0, 0.0, 0.0, 0.72))
                .text_color(hex(0xFFFFFF))
                .child(typography::text(perf, 11.0)),
        );
    }

    root.into_any_element()
}

/// The signed-in workspace: the adaptive split view (`list | chat | info`) on wide windows, or
/// one pane at a time on narrow ones with Android-style push transitions between them.
fn workspace(
    app: &ZaloApp,
    p: &M3Palette,
    active_thread: Option<&ThreadSummary>,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let narrow = app.window_width < 700.0;
    let chat_palette = |t: &ThreadSummary| app.chat_palette(p, &t.key());

    if narrow {
        // The chat pushes in over the list from the end edge and slides back out on close.
        let chat = motion::presence(
            "narrow-chat",
            active_thread.is_some(),
            motion::duration::MEDIUM2,
            window,
            cx,
        );
        let shown_thread = active_thread.or(app.last_open_thread.as_ref());
        let covering = chat.should_render() && chat.progress >= 0.999;
        let mut layers = div().size_full().relative();
        if !covering {
            layers = layers.child(thread_list::view_thread_list(app, p, true, window, cx));
        }
        if chat.should_render() {
            if let Some(t) = shown_thread {
                let cp = chat_palette(t);
                let pane = if app.chat_info_open && active_thread.is_some() {
                    chat_info::view_chat_info(app, t, &cp, window, cx)
                } else {
                    chat::view_chat_pane(app, t, &cp, true, window, cx)
                };
                let progress = chat.progress;
                layers = layers.child(
                    div()
                        .id("narrow-chat-overlay")
                        .occlude()
                        .absolute()
                        .inset_0()
                        .left(px((1.0 - progress) * 120.0))
                        .opacity(progress.min(1.0))
                        .bg(cp.chat.chat_bg)
                        .child(pane),
                );
            }
        }
        return layers.into_any_element();
    }

    let list_width = thread_list::list_pane_width(app.window_width);
    let divider = || div().w(px(1.0)).h_full().flex_none().bg(p.outline_variant);
    let can_dock_info = chat::can_dock_info(app.window_width);

    let center: AnyElement = match active_thread {
        Some(t) => {
            let cp = chat_palette(t);
            if app.chat_info_open && !can_dock_info {
                chat_info::view_chat_info(app, t, &cp, window, cx)
            } else {
                // A newly opened chat rises in, like a new screen on Android.
                motion::enter(
                    div()
                        .size_full()
                        .child(chat::view_chat_pane(app, t, &cp, false, window, cx)),
                    SharedString::from(format!("chat-pane-{}", t.key())),
                    Enter::Rise(8.0),
                    motion,
                )
                .into_any_element()
            }
        }
        None => chat::view_no_chat_selected(p, cx).into_any_element(),
    };

    // The info drawer grows from the end edge on the spatial spring and collapses when closed.
    let drawer = motion::presence(
        "chat-info-drawer",
        can_dock_info && app.chat_info_open && active_thread.is_some(),
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    let mut row = div()
        .size_full()
        .flex()
        .flex_row()
        .child(
            div()
                .w(px(list_width))
                .h_full()
                .flex_none()
                .child(thread_list::view_thread_list(app, p, false, window, cx)),
        )
        .child(divider())
        .child(div().flex_1().h_full().min_w(px(0.0)).overflow_hidden().child(center));
    if drawer.should_render() {
        if let Some(t) = active_thread.or(app.last_open_thread.as_ref()) {
            let cp = chat_palette(t);
            let w = 320.0 * drawer.progress;
            row = row.child(divider().opacity(drawer.progress)).child(
                div()
                    .w(px(w))
                    .h_full()
                    .flex_none()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(320.0))
                            .h_full()
                            .opacity(drawer.progress)
                            .child(chat_info::view_chat_info(app, t, &cp, window, cx)),
                    ),
            );
        }
    }
    row.into_any_element()
}

#[cfg(test)]
mod group_permission_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_members_lose_only_what_the_group_locks() {
        let open = ThreadInfoState::group(GroupRole::Member, GroupLocks::default());
        assert!(open.can_rename_group() && open.can_pin_note() && open.can_create_poll() && open.can_send());
        // Always the owner's or deputies' call, whatever the settings.
        assert!(!open.can_manage_link());
        assert!(!open.can_manage_deputies());

        let locked = ThreadInfoState::group(
            GroupRole::Member,
            GroupLocks::from_settings(&json!({
                "blockName": 1, "setTopicOnly": 1, "lockCreatePoll": 1, "lockSendMsg": 1
            })),
        );
        assert!(!locked.can_rename_group());
        assert!(!locked.can_pin_note());
        assert!(!locked.can_create_poll());
        assert!(!locked.can_send());
    }

    #[test]
    fn deputies_do_everything_but_appoint_deputies() {
        let all_locked = GroupLocks { rename: true, pin: true, create_note: true, create_poll: true, send: true };
        let deputy = ThreadInfoState::group(GroupRole::Deputy, all_locked);
        assert!(deputy.can_rename_group() && deputy.can_pin_note() && deputy.can_create_poll());
        assert!(deputy.can_send() && deputy.can_manage_link());
        assert!(!deputy.can_manage_deputies());

        let owner = ThreadInfoState::group(GroupRole::Owner, all_locked);
        assert!(owner.can_manage_deputies() && owner.can_manage_link() && owner.can_send());
    }

    #[test]
    fn an_unknown_role_offers_everything() {
        let unknown = ThreadInfoState::default();
        assert!(unknown.can_manage_deputies() && unknown.can_manage_link() && unknown.can_rename_group());
    }

    #[test]
    fn settings_accept_numbers_bools_and_strings() {
        let locks = GroupLocks::from_settings(&json!({
            "blockName": true, "lockCreatePost": "1", "lockCreatePoll": 0, "setTopicOnly": null
        }));
        assert!(locks.rename && locks.create_note);
        assert!(!locks.create_poll && !locks.pin && !locks.send);
        assert_eq!(GroupLocks::from_settings(&serde_json::Value::Null), GroupLocks::default());
        assert_eq!(GroupRole::parse("deputy"), Some(GroupRole::Deputy));
        assert_eq!(GroupRole::parse("admin"), None);
    }
}
