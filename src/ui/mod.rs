//! Root native Rust Material 3 Expressive (`iced 0.13.1`) application:
//! `ZaloApp`, `Message`, `update`, `subscription`, and `view`.

pub mod call_overlay;
pub mod chat;
pub mod chat_info;
pub mod icons;
pub mod login;
pub mod modals;
pub mod settings;
pub mod theme;
pub mod thread_list;
pub mod typography;
pub mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use iced::futures::SinkExt as _;
use iced::widget::{container, row, stack, vertical_rule};
use typography::text;
use iced::{event, keyboard, window, Alignment, Element, Event, Length, Subscription, Task, Theme};
use serde_json::{json, Value};

use crate::backend::backup::{export_backup, restore_backup};
use crate::backend::export::export_chat;
use crate::backend::relay::RelayStatusDto;
use crate::backend::tray::{spawn_exit_watchdog, spawn_system_tray, TrayCommand, TrayHandle};
use crate::backend::{BackendEvent, DesktopBackend, StorageBreakdown};
use crate::models::{
    ActiveCall, BoardNoteItem, ChatAccent, ChatLabel, ChatMessage, CorePrefs, DesktopSettings,
    FoundUser, FriendRequest, GroupLinkInfo, GroupMember, HistorySyncStatus, MessageSearchHit,
    Person, PollDetail, QuickReplyTemplate, ReminderItem, SavedMessage, ScheduledMessageItem,
    SessionStatus, StickerInfo, ThemeMode, ThreadMessagesResponse, ThreadRef, ThreadSummary,
};
use crate::ui::call_overlay::view_call_overlay;
use crate::ui::chat::{view_chat_pane, view_no_chat_selected};
use crate::ui::chat_info::view_chat_info;
use crate::ui::login::view_login;
use crate::ui::modals::{view_active_modal, view_app_lock};
use crate::ui::settings::view_settings;
use crate::ui::theme::{card_style, hex, M3Palette};
use crate::ui::thread_list::view_thread_list;
use crate::utils::{compute_bubble_grouping, format_bytes, now_ms, sha256_hex};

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
    ScheduleSend,
    SetReminder {
        thread_key: String,
        thread_name: String,
        text: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ThreadInfoState {
    pub members: Vec<GroupMember>,
    pub deputies: Vec<String>,
    pub creator_id: Option<String>,
    pub last_online: Option<i64>,
    pub board_notes: Vec<BoardNoteItem>,
    pub group_link: Option<GroupLinkInfo>,
    pub ttl_ms: u64,
}

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    Tick,
    AppEvent(Event),
    WindowCloseRequested(window::Id),
    WindowIdResolved(Option<window::Id>),
    Backend(BackendEvent),

    // Auth / session
    StatusLoaded(Result<SessionStatus, String>),
    StartQrLogin,
    RetryConnection,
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
    LockNow,

    // Threads & global search
    ThreadsLoaded(Result<Vec<ThreadSummary>, String>),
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
        res: Result<Vec<ChatMessage>, String>,
    },
    LoadOlderMessages(ThreadRef),
    ToggleInChatSearch,
    InChatSearchChanged(String),
    InChatSearchPrev,
    InChatSearchNext,
    InChatSearchSubmit,
    ToggleChatInfo,
    ThreadInfoLoaded {
        key: String,
        info: ThreadInfoState,
    },
    ComposerTextChanged(String),
    ComposerSubmit,
    SendMessage,
    StartReply(ChatMessage),
    CancelReply,
    InsertMention { name: String },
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
    OpenForwardModal(Vec<String>),
    ToggleForwardTarget(String),
    ConfirmForward,
    OpenLightbox { url: String, title: String },
    SaveMediaToDisk { url: String, suggested_name: String },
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

    // Developer
    SetPerfOverlay(bool),
    SetReplayMode(String),
    FetchDebugLog(String),
    DebugLogLoaded { title: String, content: String },

    // Media cache & misc
    StorageBreakdownLoaded(StorageBreakdown),
    ClearMediaCache,
    MediaCacheCleared(Result<(u64, StorageBreakdown), String>),
    ImageLoaded { url: String, bytes: Result<Vec<u8>, String> },
    ActionResult(Result<String, String>),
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
    pub window_id: Option<window::Id>,
    /// Whether the window has keyboard focus (false while it is behind others or hidden to the tray).
    pub window_focused: bool,
    /// Hidden to the tray by the close button (eco tray mode); timers stop and memory is released.
    pub hidden_to_tray: bool,
    pub anim_phase: f32,

    pub login_help_expanded: bool,
    pub app_locked: bool,
    pub pin_input: String,
    pub pin_error: Option<String>,
    pub last_activity_ms: i64,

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
    pub polls: HashMap<i64, PollDetail>,
    pub poll_new_option: HashMap<i64, String>,
    pub typing_by_thread: HashMap<String, (String, i64)>,
    pub composer_text: String,
    pub drafts_dirty: bool,
    pub reply_to: Option<ChatMessage>,
    pub composer_panel: ComposerPanel,
    pub in_chat_search_open: bool,
    pub in_chat_search_query: String,
    pub in_chat_search_cursor: usize,
    pub keyboard_modifiers: keyboard::Modifiers,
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
    pub join_link_input: String,
    pub forward_targets: HashSet<String>,
    pub poll_question_input: String,
    pub poll_options_input: Vec<String>,
    pub poll_allow_multiple: bool,
    pub poll_allow_add: bool,
    pub poll_anonymous: bool,
    pub history_sync: HistorySyncStatus,
    pub schedule_delay_mins: String,
    pub reminder_delay_mins: String,
    pub scheduled_items: Vec<ScheduledMessageItem>,
    pub reminder_items: Vec<ReminderItem>,

    pub active_call: Option<ActiveCall>,
    pub call_muted: bool,
    pub call_camera_on: bool,
    pub call_video_frame: Option<(u32, u32, Vec<u8>)>,
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,
    pub selected_input_device: Option<String>,
    pub selected_output_device: Option<String>,

    pub storage_breakdown: StorageBreakdown,
    pub image_cache: HashMap<String, Vec<u8>>,
    pub image_inflight: HashSet<String>,
    pub toast: Option<(String, i64)>,
    pub frame_count: u64,
}

impl ZaloApp {
    pub fn boot() -> (Self, Task<Message>) {
        let backend = DesktopBackend::new();
        let settings = backend.load_desktop_settings();
        let system_accent_hex = backend.system_accent_hex();
        let app_locked = settings.app_lock_enabled && !settings.app_lock_pin_hash.is_empty();

        // Spawn OS system tray and forward commands into DesktopBackend's event bus
        let (tray_tx, mut tray_rx) = tokio::sync::broadcast::channel(32);
        let tray = spawn_system_tray(tray_tx);
        let backend_tray = backend.clone();
        tokio::spawn(async move {
            while let Ok(ev) = tray_rx.recv().await {
                backend_tray.emit_event(ev);
            }
        });

        let remote_ws_task = if !settings.server.on_device && !settings.server.server_url.is_empty()
        {
            Some(backend.spawn_remote_ws(settings.server.clone()))
        } else {
            None
        };

        let relay_status = backend.relay.get_status().ok();
        let relay_host_input = relay_status
            .as_ref()
            .map(|r| r.host.clone())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let relay_port_input = relay_status
            .as_ref()
            .map(|r| r.port.to_string())
            .unwrap_or_else(|| "3000".to_string());

        let input_devices = backend.call_media.list_input_devices();
        let output_devices = backend.call_media.list_output_devices();

        let scheduled_items: Vec<ScheduledMessageItem> =
            serde_json::from_value(backend.scheduler.scheduled_list()).unwrap_or_default();
        let reminder_items: Vec<ReminderItem> =
            serde_json::from_value(backend.scheduler.reminders_list()).unwrap_or_default();

        let now = now_ms();
        let app = Self {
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
            window_id: None,
            window_focused: true,
            hidden_to_tray: false,
            anim_phase: 0.0,
            login_help_expanded: false,
            app_locked,
            pin_input: String::new(),
            pin_error: None,
            last_activity_ms: now,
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
            polls: HashMap::new(),
            poll_new_option: HashMap::new(),
            typing_by_thread: HashMap::new(),
            composer_text: String::new(),
            drafts_dirty: false,
            reply_to: None,
            composer_panel: ComposerPanel::None,
            in_chat_search_open: false,
            in_chat_search_query: String::new(),
            in_chat_search_cursor: 0,
            keyboard_modifiers: keyboard::Modifiers::default(),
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
            join_link_input: String::new(),
            forward_targets: HashSet::new(),
            poll_question_input: String::new(),
            poll_options_input: vec![String::new(), String::new()],
            poll_allow_multiple: false,
            poll_allow_add: true,
            poll_anonymous: false,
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
            image_cache: HashMap::new(),
            image_inflight: HashSet::new(),
            toast: None,
            frame_count: 0,
        };

        let init_tasks = Task::batch(vec![
            window::get_latest().map(Message::WindowIdResolved),
            app.fetch_status_task(),
            app.fetch_core_prefs_task(),
        ]);

        (app, init_tasks)
    }

    /// Total unread messages across visible (non-hidden) conversations.
    pub fn visible_unread_count(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| {
                let key = t.key();
                let is_hidden = self.settings.hidden_chats.contains(&key)
                    || (self.settings.hide_official_accounts && t.is_official_account);
                !is_hidden
            })
            .map(|t| t.unread.max(0) as usize)
            .sum()
    }

    pub fn title(&self) -> String {
        let unread = self.visible_unread_count();
        if unread > 0 {
            format!("({unread}) Zalỏ")
        } else {
            "Zalỏ".to_string()
        }
    }

    /// Pushes the latest visible unread count and connection state note to the OS system tray.
    /// `TrayHandle::update_status` deduplicates internally so unchanged updates cost nothing.
    fn sync_tray_badge(&self) {
        let Some(ref tray) = self._tray else {
            return;
        };
        let state_note = match self.status.state.as_str() {
            "paused" => Some("Paused"),
            "disconnected" => Some("Disconnected"),
            "logging_in" if self.status.retrying => Some("Reconnecting…"),
            _ => None,
        };
        tray.update_status(self.visible_unread_count(), state_note);
    }

    pub fn current_palette(&self) -> M3Palette {
        M3Palette::from_settings(
            &self.settings.appearance,
            self.system_dark,
            self.system_accent_hex.as_deref(),
            None,
        )
    }

    pub fn theme(&self) -> Theme {
        self.current_palette().to_iced_theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let backend_sub = Subscription::run_with_id(
            "zalo-backend-events",
            iced::stream::channel(128, {
                let backend = self.backend.clone();
                move |mut output| async move {
                    let mut rx = backend.subscribe_events();
                    loop {
                        match rx.recv().await {
                            Ok(ev) => {
                                if output.send(Message::Backend(ev)).await.is_err() {
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }),
        );

        let close_sub = window::close_requests().map(Message::WindowCloseRequested);
        let events_sub = event::listen().map(Message::AppEvent);
        let tick_sub = match self.tick_interval() {
            Some(every) => iced::time::every(every).map(|_| Message::Tick),
            None => Subscription::none(),
        };

        Subscription::batch(vec![backend_sub, close_sub, events_sub, tick_sub])
    }

    fn save_settings(&self) {
        if let Err(err) = self.backend.save_desktop_settings(&self.settings) {
            tracing::warn!("Failed to persist settings: {err}");
        }
    }

    fn flush_drafts_if_dirty(&mut self) {
        if self.drafts_dirty {
            self.drafts_dirty = false;
            self.save_settings();
        }
    }

    fn active_in_chat_search_matches(&self) -> Vec<usize> {
        let Some(tref) = &self.active_thread else {
            return Vec::new();
        };
        let msgs = self
            .messages_by_thread
            .get(&tref.key())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        chat::compute_in_chat_search_matches(msgs, &self.in_chat_search_query)
    }

    fn snap_to_active_search_match(&self, matches: &[usize]) -> Task<Message> {
        if matches.is_empty() {
            return Task::none();
        }
        let Some(tref) = &self.active_thread else {
            return Task::none();
        };
        let Some(msgs) = self.messages_by_thread.get(&tref.key()) else {
            return Task::none();
        };
        let cursor = self.in_chat_search_cursor.min(matches.len() - 1);
        let msg_idx = matches[cursor];
        let flags = compute_bubble_grouping(msgs);
        let allow_albums = !self.multi_select_mode && !self.settings.hide_messages;
        let items = chat::group_messages_for_display(msgs, &flags, allow_albums);
        let row_idx = chat::display_row_for_message(&items, msg_idx).unwrap_or(msg_idx);
        let y = chat::compute_anchor_bottom_relative_y(row_idx, items.len());
        iced::widget::scrollable::snap_to(
            iced::widget::scrollable::Id::new(chat::CHAT_MESSAGES_SCROLL_ID),
            iced::widget::scrollable::RelativeOffset { x: 0.0, y },
        )
    }

    fn fetch_storage_breakdown_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || b.storage_breakdown())
                    .await
                    .unwrap_or_default()
            },
            Message::StorageBreakdownLoaded,
        )
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), now_ms() + 4_000));
    }

    /// Quits the app: stops call media, flushes and stops the core, removes the tray icon, and
    /// exits the event loop directly. `iced::exit()` works the same whether the window is
    /// visible, hidden to the tray, or its id is unknown, unlike closing the window and waiting
    /// for iced to notice it was the last one. Data is flushed by now, so a watchdog then
    /// force-ends the process if teardown stalls.
    fn quit_app(&mut self) -> Task<Message> {
        self.flush_drafts_if_dirty();
        self.backend.call_media.stop_call_media();
        let _ = self.backend.call_media.stop_voice_recording();
        let _ = self.backend.core.stop();
        self._tray = None;
        spawn_exit_watchdog(Duration::from_secs(5));
        iced::exit()
    }

    fn fetch_status_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<SessionStatus>(&s, "GET", "/api/status", None).await },
            Message::StatusLoaded,
        )
    }

    fn fetch_threads_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<Vec<ThreadSummary>>(&s, "GET", "/api/threads", None).await },
            Message::ThreadsLoaded,
        )
    }

    /// Drops a chat's unread badge in the list right away, as Android does when it marks a chat read.
    /// The core only answers a read with a `read` event, never a fresh thread list.
    fn clear_unread_locally(&mut self, kind: &str, id: &str) {
        for t in self.threads.iter_mut().filter(|t| t.kind == kind && t.id == id) {
            t.unread = 0;
        }
    }

    /// Marks a chat read on the core (which sends Zalo the "seen" receipt), then reloads the list.
    /// The reload runs after the read, so it can't land with the old count.
    fn mark_read_task(&self, tref: ThreadRef) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                let _ = b
                    .request_empty(&s, "POST", &format!("/api/threads/{}/{}/read", tref.kind, tref.id), None)
                    .await;
                b.request_json::<Vec<ThreadSummary>>(&s, "GET", "/api/threads", None).await
            },
            Message::ThreadsLoaded,
        )
    }

    /// Marks the open chat read when the user can actually see it, clearing its badge at once.
    /// Not while a saved session is still reconnecting: Zalo can't be sent the "seen" receipt then,
    /// and marking it read would drop that receipt for good (Android waits the same way).
    fn mark_open_chat_read(&mut self) -> Option<Task<Message>> {
        let tref = self.active_thread.clone()?;
        let visible = self.window_focused && !self.settings_open && !self.app_locked;
        if !visible || self.status.connecting_with_saved_session() {
            return None;
        }
        self.clear_unread_locally(&tref.kind, &tref.id);
        Some(self.mark_read_task(tref))
    }

    /// When the open chat comes back into view (window focused, Settings closed, app unlocked),
    /// reads what arrived in it while it was out of sight.
    fn read_open_chat_if_unread(&mut self) -> Task<Message> {
        let has_unread = self.active_thread.as_ref().is_some_and(|a| {
            self.threads.iter().any(|t| t.key() == a.key() && t.unread > 0)
        });
        if has_unread {
            self.mark_open_chat_read().unwrap_or_else(Task::none)
        } else {
            Task::none()
        }
    }

    /// Nothing of the window can be seen: hidden to the tray, or minimized (winit reports 0×0 then).
    fn window_hidden(&self) -> bool {
        self.hidden_to_tray || self.window_width < 1.0 || self.window_height < 1.0
    }

    /// Something on screen moves every frame: the login spinner or the history-sync wave.
    fn animating(&self) -> bool {
        let st = &self.status;
        let login_spinner = !st.is_logged_in()
            && st.qr_image.is_none()
            && (st.connecting_with_saved_session()
                || matches!(st.state.as_str(), "" | "starting" | "logging_in"));
        login_spinner || matches!(self.active_modal, Some(ActiveModal::HistorySync))
    }

    /// How often `Tick` fires, if at all. Every tick rebuilds and redraws the window, so it runs only
    /// as fast as what is on screen needs (it used to fire every 80 ms no matter what):
    /// - an animation (spinner, wave): every 80 ms, or 250 ms with Reduced motion;
    /// - a clock on screen (toast countdown, typing indicator, recording or call timer): every second;
    /// - app lock armed: every 5 s, to lock on time;
    /// - otherwise every 30 s, so "5m ago" and "Yesterday" stay current;
    /// - never while the window is hidden. Showing it again catches up (`housekeeping`).
    fn tick_interval(&self) -> Option<Duration> {
        if self.window_hidden() {
            return None;
        }
        if self.animating() {
            return Some(Duration::from_millis(if self.settings.reduced_motion { 250 } else { 80 }));
        }
        let now = now_ms();
        let typing = self.typing_by_thread.values().any(|(_, ts)| now - ts < 6_000);
        let call_clock = self.active_call.as_ref().is_some_and(|c| c.state == "connected");
        if self.toast.is_some() || typing || self.recording_voice || call_clock {
            return Some(Duration::from_secs(1));
        }
        if self.settings.app_lock_enabled && !self.settings.app_lock_pin_hash.is_empty() && !self.app_locked {
            return Some(Duration::from_secs(5));
        }
        Some(Duration::from_secs(30))
    }

    /// The timed chores besides animation: expire the toast, flush drafts, and lock the app after the idle timeout.
    fn housekeeping(&mut self) {
        self.flush_drafts_if_dirty();
        let now = now_ms();
        if self.toast.as_ref().is_some_and(|(_, exp)| now >= *exp) {
            self.toast = None;
        }
        if self.settings.app_lock_enabled && !self.settings.app_lock_pin_hash.is_empty() && !self.app_locked {
            let idle_secs = ((now - self.last_activity_ms).max(0) / 1000) as u64;
            if idle_secs >= self.settings.app_lock_timeout_secs {
                self.app_locked = true;
                self.pin_input.clear();
            }
        }
    }

    /// Hidden to the tray: drop what can be rebuilt (from the disk cache or the in-process core) once
    /// the window is back, then let Windows take back the RAM the app isn't touching.
    fn release_memory_for_tray(&mut self) -> Task<Message> {
        // Decoded pictures are most of the picture memory; the media cache's RAM copies duplicate ours.
        widgets::clear_image_caches();
        self.backend.media_cache.clear_memory();
        // Photos, stickers and other large pictures go; small ones (avatars) stay, so the list doesn't
        // flash initials on return. `reload_images_on_screen` reads the dropped ones back from disk.
        self.image_cache.retain(|_, bytes| bytes.len() <= 64 * 1024);
        self.image_cache.shrink_to_fit();
        // Other chats' messages and details are fetched again from the core when opened.
        let keep = self.active_thread.as_ref().map(ThreadRef::key);
        self.messages_by_thread.retain(|k, _| keep.as_ref() == Some(k));
        self.thread_info.retain(|k, _| keep.as_ref() == Some(k));
        // Give the hide a moment to finish, so the trim isn't undone by the last frame.
        Task::perform(
            async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                trim_working_set();
            },
            |_| Message::Noop,
        )
    }

    /// Back from the tray: fetch the pictures now on screen that `release_memory_for_tray` dropped.
    fn reload_images_on_screen(&mut self) -> Task<Message> {
        let mut urls: Vec<String> = Vec::new();
        urls.extend(self.status.own_avatar.clone());
        urls.extend(self.threads.iter().map(|t| t.avatar.clone()));
        if !self.settings.data_saver {
            if let Some(msgs) = self.active_thread.as_ref().and_then(|a| self.messages_by_thread.get(&a.key())) {
                urls.extend(
                    msgs.iter()
                        .filter_map(|m| m.attachment.as_ref().and_then(|a| a.display_image_url()))
                        .map(str::to_string),
                );
            }
        }
        urls.extend(self.sticker_results.iter().take(12).map(|s| s.url.clone()));
        if let Some(ActiveModal::Lightbox { url, .. }) = &self.active_modal {
            urls.push(url.clone());
        }
        let tasks: Vec<Task<Message>> = urls.iter().filter_map(|u| self.queue_image_fetch(u)).collect();
        Task::batch(tasks)
    }

    /// Shows the window again after the tray, catching up on what happened while it was hidden.
    fn show_window_from_tray(&mut self) -> Task<Message> {
        let was_hidden = std::mem::take(&mut self.hidden_to_tray);
        self.housekeeping();
        let mut tasks = Vec::new();
        if let Some(id) = self.window_id {
            tasks.push(window::change_mode(id, window::Mode::Windowed));
            tasks.push(window::gain_focus(id));
        }
        if was_hidden {
            tasks.push(self.reload_images_on_screen());
        }
        Task::batch(tasks)
    }

    fn fetch_friends_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<Vec<Person>>(&s, "GET", "/api/friends", None).await },
            Message::FriendsLoaded,
        )
    }

    fn fetch_friend_requests_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                let received = b
                    .request_json::<Vec<FriendRequest>>(&s, "GET", "/api/friend-requests", None)
                    .await
                    .unwrap_or_default();
                let sent = b
                    .request_json::<Vec<FriendRequest>>(&s, "GET", "/api/friend-requests/sent", None)
                    .await
                    .unwrap_or_default();
                (received, sent)
            },
            |(received, sent)| Message::FriendRequestsLoaded { received, sent },
        )
    }

    fn fetch_labels_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<Vec<ChatLabel>>(&s, "GET", "/api/labels", None).await },
            Message::LabelsLoaded,
        )
    }

    fn fetch_core_prefs_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<CorePrefs>(&s, "GET", "/api/prefs", None).await },
            Message::CorePrefsLoaded,
        )
    }

    fn fetch_messages_task(&self, tref: ThreadRef, before: Option<i64>) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let key = tref.key();
        let prepend = before.is_some();
        let path = match before {
            Some(ts) => format!("/api/threads/{}/{}/messages?limit=50&before={ts}", tref.kind, tref.id),
            None => format!("/api/threads/{}/{}/messages?limit=50", tref.kind, tref.id),
        };
        Task::perform(
            async move {
                b.request_json::<ThreadMessagesResponse>(&s, "GET", &path, None)
                    .await
                    .map(|r| r.messages)
            },
            move |res| Message::MessagesLoaded {
                key: key.clone(),
                prepend,
                res,
            },
        )
    }

    fn fetch_thread_info_task(&self, tref: ThreadRef) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let key = tref.key();
        Task::perform(
            async move {
                let mut info = ThreadInfoState::default();
                if let Ok(val) = b
                    .request_json::<Value>(
                        &s,
                        "GET",
                        &format!("/api/threads/{}/{}/info", tref.kind, tref.id),
                        None,
                    )
                    .await
                {
                    if let Some(arr) = val.get("members").and_then(Value::as_array) {
                        for m in arr {
                            if let Ok(gm) = serde_json::from_value::<GroupMember>(m.clone()) {
                                info.members.push(gm);
                            }
                        }
                    }
                    if let Some(arr) = val.get("deputies").and_then(Value::as_array) {
                        info.deputies = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect();
                    }
                    info.creator_id = val
                        .get("creatorId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    info.last_online = val.get("lastOnline").and_then(Value::as_i64);
                }
                if tref.kind == "group" {
                    if let Ok(gl) = b
                        .request_json::<GroupLinkInfo>(
                            &s,
                            "GET",
                            &format!("/api/groups/{}/link", tref.id),
                            None,
                        )
                        .await
                    {
                        info.group_link = Some(gl);
                    }
                    if let Ok(board) = b
                        .request_json::<Value>(
                            &s,
                            "GET",
                            &format!("/api/groups/{}/board", tref.id),
                            None,
                        )
                        .await
                    {
                        if let Some(items) = board
                            .get("items")
                            .or_else(|| board.get("notes"))
                            .and_then(Value::as_array)
                        {
                            for it in items {
                                if let Ok(bn) = serde_json::from_value::<BoardNoteItem>(it.clone())
                                {
                                    info.board_notes.push(bn);
                                }
                            }
                        }
                    }
                }
                info
            },
            move |info| Message::ThreadInfoLoaded {
                key: key.clone(),
                info,
            },
        )
    }

    fn queue_image_fetch(&mut self, url: &str) -> Option<Task<Message>> {
        // Nothing is drawn while hidden to the tray; `reload_images_on_screen` fetches on return.
        if self.hidden_to_tray
            || url.is_empty()
            || !(url.starts_with("http://") || url.starts_with("https://"))
            || self.image_cache.contains_key(url)
            || !self.image_inflight.insert(url.to_string())
        {
            return None;
        }
        let cache = self.backend.media_cache.clone();
        let url_owned = url.to_string();
        Some(Task::perform(
            async move {
                let bytes = cache.fetch_bytes(&url_owned).await;
                (url_owned, bytes)
            },
            |(url, bytes)| Message::ImageLoaded { url, bytes },
        ))
    }

    fn start_native_call_media(&self, call: &ActiveCall) {
        if let Some(core) = self.backend.core.current() {
            let (tx, mut rx) = tokio::sync::broadcast::channel(64);
            let backend_clone = self.backend.clone();
            tokio::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    backend_clone.emit_event(ev);
                }
            });
            let record_peer = if self.settings.call_recording_enabled {
                Some((call.call_id.as_str(), call.caller_name.as_str()))
            } else {
                None
            };
            if let Err(err) =
                self.backend
                    .call_media
                    .start_call_media(&core, call.video, record_peer, tx)
            {
                tracing::warn!("Call media start failed: {err}");
            }
        }
    }

    fn handle_zalo_raw(&mut self, raw: &str) -> Task<Message> {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            return Task::none();
        };
        let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "status" => {
                if let Some(st_val) = val.get("status") {
                    if let Ok(st) = serde_json::from_value::<SessionStatus>(st_val.clone()) {
                        let was_logged_in = self.status.is_logged_in();
                        self.status = st;
                        if self.status.is_logged_in() && !was_logged_in {
                            let mut tasks = vec![
                                self.fetch_threads_task(),
                                self.fetch_friends_task(),
                                self.fetch_friend_requests_task(),
                                self.fetch_labels_task(),
                                self.fetch_core_prefs_task(),
                            ];
                            // A chat opened while the saved session reconnected wasn't marked read yet.
                            tasks.extend(self.mark_open_chat_read());
                            return Task::batch(tasks);
                        }
                    }
                }
                Task::none()
            }
            "message" => {
                if let Some(msg_val) = val.get("message") {
                    if let Ok(msg) = serde_json::from_value::<ChatMessage>(msg_val.clone()) {
                        let key = msg.thread_key();
                        let mut tasks = Vec::new();
                        if !self.settings.data_saver {
                            if let Some(u) =
                                msg.attachment.as_ref().and_then(|a| a.display_image_url())
                            {
                                if let Some(t) = self.queue_image_fetch(u) {
                                    tasks.push(t);
                                }
                            }
                        }
                        if let Some(pid) = msg
                            .attachment
                            .as_ref()
                            .and_then(|a| a.poll.as_ref())
                            .map(|p| p.poll_id)
                        {
                            tasks.push(Task::done(Message::FetchPoll(pid)));
                        }
                        // Someone else's message in the chat on screen is read as it arrives (Android does
                        // the same); the read reloads the list itself, after the count is cleared.
                        let in_open_chat = !msg.is_self
                            && self.active_thread.as_ref().is_some_and(|a| a.key() == key);
                        let list = self.messages_by_thread.entry(key).or_default();
                        if let Some(existing) = list.iter_mut().find(|m| m.id == msg.id) {
                            *existing = msg;
                        } else {
                            list.push(msg);
                        }
                        match in_open_chat.then(|| self.mark_open_chat_read()).flatten() {
                            Some(read) => tasks.push(read),
                            None => tasks.push(self.fetch_threads_task()),
                        }
                        return Task::batch(tasks);
                    }
                }
                self.fetch_threads_task()
            }
            // A chat was read, here or on another device: drop its badge now and reload the list.
            "read" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("");
                let id = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                self.clear_unread_locally(kind, id);
                self.fetch_threads_task()
            }
            "threads" | "thread" | "reaction" | "recall" | "seen" | "delivered" => {
                let mut tasks = vec![self.fetch_threads_task()];
                if let Some(active) = self.active_thread.clone() {
                    tasks.push(self.fetch_messages_task(active, None));
                }
                Task::batch(tasks)
            }
            "typing" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("user");
                let tid = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                let name = val.get("fromName").and_then(Value::as_str).unwrap_or("");
                if !tid.is_empty() {
                    self.typing_by_thread
                        .insert(format!("{kind}:{tid}"), (name.to_string(), now_ms()));
                }
                Task::none()
            }
            "call" => {
                if let Some(call_val) = val.get("call") {
                    if call_val.is_null() {
                        self.backend.call_media.stop_call_media();
                        self.active_call = None;
                        self.call_video_frame = None;
                    } else if let Ok(c) = serde_json::from_value::<ActiveCall>(call_val.clone()) {
                        let became_connected = c.state == "connected"
                            && self
                                .active_call
                                .as_ref()
                                .is_none_or(|prev| prev.state != "connected");
                        if became_connected && !self.backend.call_media.is_active() {
                            self.start_native_call_media(&c);
                        }
                        self.active_call = Some(c);
                    }
                }
                Task::none()
            }
            "history_sync" => {
                if let Some(hs_val) = val.get("status").or_else(|| val.get("historySync")) {
                    if let Ok(hs) = serde_json::from_value::<HistorySyncStatus>(hs_val.clone()) {
                        self.history_sync = hs;
                    }
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_inner(message);
        self.sync_tray_badge();
        task
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Noop => Task::none(),
            Message::Tick => {
                self.frame_count = self.frame_count.wrapping_add(1);
                if !self.settings.reduced_motion && self.animating() {
                    self.anim_phase = (self.anim_phase + 0.035) % 1.0;
                }
                self.housekeeping();
                Task::none()
            }
            Message::WindowIdResolved(id) => {
                self.window_id = id;
                Task::none()
            }
            Message::WindowCloseRequested(id) => {
                self.window_id = Some(id);
                self.flush_drafts_if_dirty();
                if self.settings.eco_tray_mode && self._tray.is_some() {
                    self.hidden_to_tray = true;
                    Task::batch(vec![
                        window::change_mode(id, window::Mode::Hidden),
                        self.release_memory_for_tray(),
                    ])
                } else {
                    self.quit_app()
                }
            }
            Message::AppEvent(ev) => match ev {
                Event::Window(window::Event::Resized(size)) => {
                    self.window_width = size.width;
                    self.window_height = size.height;
                    Task::none()
                }
                Event::Window(window::Event::Focused) => {
                    self.window_focused = true;
                    self.backend.presence.set_window_focused(true);
                    // Focus means the window is on screen, however it got there.
                    let was_hidden = std::mem::take(&mut self.hidden_to_tray);
                    self.housekeeping();
                    let mut tasks = vec![self.read_open_chat_if_unread()];
                    if was_hidden {
                        tasks.push(self.reload_images_on_screen());
                    }
                    Task::batch(tasks)
                }
                Event::Window(window::Event::Unfocused) => {
                    self.window_focused = false;
                    self.keyboard_modifiers = keyboard::Modifiers::default();
                    self.flush_drafts_if_dirty();
                    self.backend.presence.set_window_focused(false);
                    Task::none()
                }
                Event::Window(window::Event::FileDropped(path)) => {
                    self.last_activity_ms = now_ms();
                    if self.active_thread.is_some() {
                        Task::done(Message::UploadFileSelected(Some(path)))
                    } else {
                        self.show_toast("Open a conversation first to drop files.");
                        Task::none()
                    }
                }
                Event::Mouse(_) => {
                    self.last_activity_ms = now_ms();
                    Task::none()
                }
                Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                    self.keyboard_modifiers = modifiers;
                    Task::none()
                }
                Event::Keyboard(keyboard::Event::KeyReleased { modifiers, .. }) => {
                    self.keyboard_modifiers = modifiers;
                    Task::none()
                }
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    self.keyboard_modifiers = modifiers;
                    self.last_activity_ms = now_ms();
                    // Never hijack dead keys, IME composition keys (`VK_PROCESSKEY`), or AltGr (`Ctrl+Alt`).
                    if matches!(key, keyboard::Key::Unidentified) {
                        return Task::none();
                    }
                    if modifiers.command() && !modifiers.alt() && !modifiers.shift() {
                        let in_chat_workspace = self.status.is_logged_in()
                            && !self.settings_open
                            && !self.app_locked
                            && self.active_modal.is_none();
                        if let keyboard::Key::Character(ref c) = key {
                            match c.to_ascii_lowercase().as_str() {
                                "k" if in_chat_workspace => {
                                    return Task::done(Message::ToggleGlobalSearch);
                                }
                                "f" if in_chat_workspace && self.active_thread.is_some() => {
                                    return Task::done(Message::ToggleInChatSearch);
                                }
                                "v" if in_chat_workspace
                                    && self.active_thread.is_some()
                                    && !self.in_chat_search_open
                                    && !self.search_open =>
                                {
                                    return Task::done(Message::PasteClipboardImage);
                                }
                                _ => {}
                            }
                        }
                    }
                    if matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
                        && !modifiers.control()
                        && !modifiers.alt()
                        && !modifiers.shift()
                    {
                        // Topmost layer first: dialogs, then menus/sheets/overlays, then screens.
                        if self.active_modal.is_some() {
                            self.active_modal = None;
                        } else if self.list_menu_open {
                            self.list_menu_open = false;
                        } else if self.thread_menu_open.is_some() {
                            self.thread_menu_open = None;
                        } else if self.expanded_msg_id.is_some() {
                            self.expanded_msg_id = None;
                        } else if self.settings_open {
                            // A subpage goes back to the category list first.
                            if self.settings_page != SettingsPage::Top {
                                self.settings_page = SettingsPage::Top;
                            } else {
                                self.settings_open = false;
                            }
                        } else if self.in_chat_search_open {
                            self.in_chat_search_open = false;
                            self.in_chat_search_query.clear();
                            self.in_chat_search_cursor = 0;
                        } else if self.search_open {
                            self.search_open = false;
                        } else if self.multi_select_mode {
                            self.multi_select_mode = false;
                            self.selected_msg_ids.clear();
                        } else {
                            self.expanded_msg_id = None;
                            self.thread_menu_open = None;
                            self.composer_panel = ComposerPanel::None;
                        }
                    }
                    Task::none()
                }
                _ => Task::none(),
            },
            Message::Backend(ev) => match ev {
                BackendEvent::ZaloRaw(raw) => self.handle_zalo_raw(&raw),
                BackendEvent::RelayStatusChanged(st) => {
                    self.relay_host_input = st.host.clone();
                    self.relay_port_input = st.port.to_string();
                    self.relay_status = Some(st);
                    Task::none()
                }
                BackendEvent::IncomingCallWake {
                    call_id,
                    caller_name,
                    video,
                } => {
                    if self.active_call.is_none() {
                        self.active_call = Some(ActiveCall {
                            call_id,
                            caller_id: String::new(),
                            caller_name,
                            video,
                            state: "incoming".to_string(),
                            connected_at: None,
                            outgoing: false,
                            peer_muted: false,
                            peer_camera_on: video,
                        });
                    }
                    self.show_window_from_tray()
                }
                BackendEvent::CallVideoFrame {
                    width,
                    height,
                    rgba,
                } => {
                    self.call_video_frame = Some((width, height, rgba));
                    Task::none()
                }
                BackendEvent::TrayAction(cmd) => match cmd {
                    TrayCommand::ShowWindow => self.show_window_from_tray(),
                    TrayCommand::TogglePause => {
                        if self.status.is_paused() {
                            Task::done(Message::ResumeListener)
                        } else {
                            Task::done(Message::PauseListener)
                        }
                    }
                    TrayCommand::Quit => self.quit_app(),
                },
                BackendEvent::Toast(msg) => {
                    self.show_toast(msg);
                    self.scheduled_items =
                        serde_json::from_value(self.backend.scheduler.scheduled_list())
                            .unwrap_or_default();
                    self.reminder_items =
                        serde_json::from_value(self.backend.scheduler.reminders_list())
                            .unwrap_or_default();
                    Task::none()
                }
            },

            // ---- Auth / Session ----
            Message::StatusLoaded(res) => match res {
                Ok(st) => {
                    self.core_error = None;
                    let logged_in = st.is_logged_in();
                    self.status = st;
                    let mut tasks = Vec::new();
                    if let Some(u) = self.status.own_avatar.clone() {
                        if let Some(t) = self.queue_image_fetch(&u) {
                            tasks.push(t);
                        }
                    }
                    if logged_in {
                        tasks.push(self.fetch_threads_task());
                        tasks.push(self.fetch_friends_task());
                        tasks.push(self.fetch_friend_requests_task());
                        tasks.push(self.fetch_labels_task());
                    }
                    Task::batch(tasks)
                }
                Err(err) => {
                    self.core_error = Some(err);
                    Task::none()
                }
            },
            Message::StartQrLogin => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<SessionStatus>(&s, "POST", "/api/login", None)
                            .await
                    },
                    Message::StatusLoaded,
                )
            }
            Message::RetryConnection => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<SessionStatus>(&s, "POST", "/api/retry", None)
                            .await
                    },
                    Message::StatusLoaded,
                )
            }
            Message::ToggleLoginHelp => {
                self.login_help_expanded = !self.login_help_expanded;
                Task::none()
            }
            Message::Logout => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.active_thread = None;
                self.threads.clear();
                self.settings_open = false;
                Task::perform(
                    async move {
                        b.request_json::<SessionStatus>(&s, "POST", "/api/logout", None)
                            .await
                    },
                    Message::StatusLoaded,
                )
            }
            Message::RestartCore => {
                match self.backend.core.restart() {
                    Ok(_) => self.show_toast("Embedded core restarted."),
                    Err(err) => self.show_toast(format!("Restart failed: {err}")),
                }
                self.fetch_status_task()
            }
            Message::PauseListener => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<SessionStatus>(&s, "POST", "/api/listener/pause", None)
                            .await
                    },
                    Message::StatusLoaded,
                )
            }
            Message::ResumeListener => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<SessionStatus>(&s, "POST", "/api/listener/resume", None)
                            .await
                    },
                    Message::StatusLoaded,
                )
            }

            // ---- App Lock ----
            Message::PinInputChanged(v) => {
                self.pin_input = v;
                self.pin_error = None;
                Task::none()
            }
            Message::SubmitPinUnlock => {
                if sha256_hex(&self.pin_input) == self.settings.app_lock_pin_hash {
                    self.app_locked = false;
                    self.pin_input.clear();
                    self.pin_error = None;
                    self.last_activity_ms = now_ms();
                    return self.read_open_chat_if_unread();
                } else {
                    self.pin_error = Some("Incorrect PIN. Try again.".to_string());
                    self.pin_input.clear();
                }
                Task::none()
            }
            Message::PinSetupInputChanged(v) => {
                self.pin_setup_input = v;
                Task::none()
            }
            Message::SaveAppLockPin => {
                let pin = self.pin_setup_input.trim();
                if pin.len() < 4 {
                    self.show_toast("PIN must be at least 4 characters.");
                } else {
                    self.settings.app_lock_pin_hash = sha256_hex(pin);
                    self.settings.app_lock_enabled = true;
                    self.pin_setup_input.clear();
                    self.save_settings();
                    self.show_toast("App Lock PIN saved.");
                }
                Task::none()
            }
            Message::ToggleAppLock(en) => {
                if en && self.settings.app_lock_pin_hash.is_empty() {
                    self.show_toast("Set a PIN below before enabling App Lock.");
                } else {
                    self.settings.app_lock_enabled = en;
                    self.save_settings();
                }
                Task::none()
            }
            Message::SetAppLockTimeout(secs) => {
                self.settings.app_lock_timeout_secs = secs;
                self.save_settings();
                Task::none()
            }
            Message::LockNow => {
                if !self.settings.app_lock_pin_hash.is_empty() {
                    self.app_locked = true;
                    self.pin_input.clear();
                }
                Task::none()
            }

            // ---- Threads & Search ----
            Message::ThreadsLoaded(res) => match res {
                Ok(list) => {
                    let mut tasks = Vec::new();
                    for t in &list {
                        if let Some(task) = self.queue_image_fetch(&t.avatar) {
                            tasks.push(task);
                        }
                    }
                    self.threads = list;
                    Task::batch(tasks)
                }
                Err(err) => {
                    tracing::debug!("Threads load error: {err}");
                    Task::none()
                }
            },
            Message::SetThreadFilter(f) => {
                self.filter = f;
                Task::none()
            }
            Message::SelectLabelFilter(id) => {
                self.active_label_id = id;
                Task::none()
            }
            Message::LabelsLoaded(res) => {
                if let Ok(labels) = res {
                    self.labels = labels;
                }
                Task::none()
            }
            Message::ToggleGlobalSearch => {
                self.search_open = !self.search_open;
                self.list_menu_open = false;
                if !self.search_open {
                    self.search_query.clear();
                    self.search_hits.clear();
                    Task::none()
                } else {
                    // Like Android's SearchTopBar, the field takes focus as soon as it opens.
                    iced::widget::text_input::focus(iced::widget::text_input::Id::new(
                        thread_list::GLOBAL_SEARCH_INPUT_ID,
                    ))
                }
            }
            Message::ToggleListMenu => {
                self.list_menu_open = !self.list_menu_open;
                Task::none()
            }
            Message::GlobalSearchChanged(q) => {
                self.search_query = q.clone();
                let trimmed = q.trim().to_string();
                if trimmed.len() < 2 {
                    self.search_hits.clear();
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let encoded: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("q", &trimmed)
                    .append_pair("limit", "25")
                    .finish();
                Task::perform(
                    async move {
                        b.request_json::<Vec<MessageSearchHit>>(
                            &s,
                            "GET",
                            &format!("/api/search?{encoded}"),
                            None,
                        )
                        .await
                    },
                    Message::SearchHitsLoaded,
                )
            }
            Message::SearchHitsLoaded(res) => {
                if let Ok(hits) = res {
                    self.search_hits = hits;
                }
                Task::none()
            }
            Message::ToggleHiddenSection => {
                self.hidden_expanded = !self.hidden_expanded;
                Task::none()
            }
            Message::ToggleRequestsSection => {
                self.requests_expanded = !self.requests_expanded;
                Task::none()
            }
            Message::ToggleThreadMenu(key) => {
                if self.thread_menu_open.as_deref() == Some(key.as_str()) {
                    self.thread_menu_open = None;
                } else {
                    self.thread_menu_open = Some(key);
                }
                Task::none()
            }
            Message::SelectThread(tref) => {
                self.flush_drafts_if_dirty();
                let key = tref.key();
                self.active_thread = Some(tref.clone());
                self.thread_menu_open = None;
                self.reply_to = None;
                self.expanded_msg_id = None;
                self.multi_select_mode = false;
                self.selected_msg_ids.clear();
                self.in_chat_search_open = false;
                self.in_chat_search_query.clear();
                self.in_chat_search_cursor = 0;
                self.composer_text = self.settings.drafts.get(&key).cloned().unwrap_or_default();
                self.group_rename_input = self
                    .threads
                    .iter()
                    .find(|t| t.key() == key)
                    .map(|t| t.name.clone())
                    .unwrap_or_default();

                let b_pres = self.backend.clone();
                let s_pres = self.settings.server.clone();
                let tref_pres = tref.clone();
                let pres_task = Task::perform(
                    async move {
                        b_pres
                            .set_presence(&s_pres, Some(tref_pres.kind.clone()), Some(tref_pres.id.clone()))
                            .await;
                    },
                    |_| Message::Noop,
                );

                let mut tasks = vec![
                    pres_task,
                    self.fetch_messages_task(tref.clone(), None),
                    self.fetch_thread_info_task(tref),
                ];
                // Opening a chat reads it: the badge goes at once and the core sends "seen".
                tasks.extend(self.mark_open_chat_read());
                Task::batch(tasks)
            }
            Message::CloseActiveThread => {
                self.flush_drafts_if_dirty();
                self.active_thread = None;
                self.chat_info_open = false;
                self.in_chat_search_open = false;
                self.in_chat_search_query.clear();
                self.in_chat_search_cursor = 0;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.set_presence(&s, None, None).await;
                    },
                    |_| Message::Noop,
                )
            }
            Message::MarkAllRead => {
                self.list_menu_open = false;
                let unread: Vec<ThreadRef> = self
                    .threads
                    .iter()
                    .filter(|t| t.unread > 0)
                    .map(|t| t.thread_ref())
                    .collect();
                for t in &mut self.threads {
                    t.unread = 0;
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        for tr in unread {
                            let _ = b
                                .request_empty(
                                    &s,
                                    "POST",
                                    &format!("/api/threads/{}/{}/read", tr.kind, tr.id),
                                    None,
                                )
                                .await;
                        }
                        Ok("Marked all conversations read.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::MarkThreadRead(tref) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.thread_menu_open = None;
                self.clear_unread_locally(&tref.kind, &tref.id);
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/read", tref.kind, tref.id),
                            None,
                        )
                        .await
                        .map(|_| "Marked as read".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::MarkThreadUnread(tref) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.thread_menu_open = None;
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/unread", tref.kind, tref.id),
                            None,
                        )
                        .await
                        .map(|_| "Marked as unread".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::TogglePinThread { tref, pinned } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.thread_menu_open = None;
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "PUT",
                            &format!("/api/threads/{}/{}/pin", tref.kind, tref.id),
                            Some(json!({ "pinned": pinned })),
                        )
                        .await
                        .map(|_| if pinned { "Chat pinned" } else { "Chat unpinned" }.to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenMuteModal(tref) => {
                self.thread_menu_open = None;
                self.active_modal = Some(ActiveModal::MuteThread(tref));
                Task::none()
            }
            Message::MuteThread { tref, duration } => {
                self.active_modal = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "PUT",
                            &format!("/api/threads/{}/{}/mute", tref.kind, tref.id),
                            Some(json!({ "duration": duration })),
                        )
                        .await
                        .map(|_| "Mute settings updated.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::ToggleHideThread(key) => {
                self.thread_menu_open = None;
                if !self.settings.hidden_chats.remove(&key) {
                    self.settings.hidden_chats.insert(key);
                }
                self.save_settings();
                Task::none()
            }
            Message::MoveRequestToMain(key) => {
                self.thread_menu_open = None;
                self.settings.moved_to_main.insert(key);
                self.save_settings();
                self.show_toast("Moved conversation to main list.");
                Task::none()
            }
            Message::OpenDeleteModal(tref) => {
                self.thread_menu_open = None;
                self.active_modal = Some(ActiveModal::DeleteThread(tref));
                Task::none()
            }
            Message::ConfirmDeleteThread(tref) => {
                self.active_modal = None;
                if self.active_thread.as_ref() == Some(&tref) {
                    self.active_thread = None;
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "DELETE",
                            &format!("/api/threads/{}/{}", tref.kind, tref.id),
                            None,
                        )
                        .await
                        .map(|_| "Conversation deleted.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::ToggleVipChat(key) => {
                if !self.settings.vip_chats.remove(&key) {
                    self.settings.vip_chats.insert(key);
                }
                self.save_settings();
                Task::none()
            }

            // ---- Messages & Composer ----
            Message::MessagesLoaded { key, prepend, res } => match res {
                Ok(mut incoming) => {
                    incoming.sort_by_key(|m| m.ts);
                    let mut tasks = Vec::new();
                    for m in &incoming {
                        if !self.settings.data_saver {
                            if let Some(u) =
                                m.attachment.as_ref().and_then(|a| a.display_image_url())
                            {
                                if let Some(t) = self.queue_image_fetch(u) {
                                    tasks.push(t);
                                }
                            }
                        }
                        if let Some(pid) = m
                            .attachment
                            .as_ref()
                            .and_then(|a| a.poll.as_ref())
                            .map(|p| p.poll_id)
                        {
                            if !self.polls.contains_key(&pid) {
                                tasks.push(Task::done(Message::FetchPoll(pid)));
                            }
                        }
                    }
                    if prepend {
                        let existing = self.messages_by_thread.entry(key.clone()).or_default();
                        let seen: HashSet<String> =
                            existing.iter().map(|m| m.id.clone()).collect();
                        let older: Vec<ChatMessage> = incoming
                            .into_iter()
                            .filter(|m| !seen.contains(&m.id))
                            .collect();
                        let mut merged = older;
                        merged.append(existing);
                        *existing = merged;
                    } else {
                        self.messages_by_thread.insert(key.clone(), incoming);
                    }
                    if self.in_chat_search_open
                        && self.active_thread.as_ref().is_some_and(|t| t.key() == key)
                    {
                        let matches = self.active_in_chat_search_matches();
                        self.in_chat_search_cursor = if matches.is_empty() {
                            0
                        } else {
                            self.in_chat_search_cursor.min(matches.len() - 1)
                        };
                    }
                    Task::batch(tasks)
                }
                Err(err) => {
                    self.show_toast(format!("Failed to load messages: {err}"));
                    Task::none()
                }
            },
            Message::LoadOlderMessages(tref) => {
                let oldest = self
                    .messages_by_thread
                    .get(&tref.key())
                    .and_then(|v| v.first())
                    .map(|m| m.ts);
                self.fetch_messages_task(tref, oldest)
            }
            Message::ToggleInChatSearch => {
                self.in_chat_search_open = !self.in_chat_search_open;
                self.in_chat_search_cursor = 0;
                if !self.in_chat_search_open {
                    self.in_chat_search_query.clear();
                    Task::none()
                } else {
                    iced::widget::text_input::focus(iced::widget::text_input::Id::new(
                        chat::IN_CHAT_SEARCH_INPUT_ID,
                    ))
                }
            }
            Message::InChatSearchChanged(q) => {
                self.in_chat_search_query = q;
                let matches = self.active_in_chat_search_matches();
                // Default to the newest match when the query changes.
                self.in_chat_search_cursor = matches.len().saturating_sub(1);
                self.snap_to_active_search_match(&matches)
            }
            Message::InChatSearchPrev => {
                let matches = self.active_in_chat_search_matches();
                if matches.is_empty() {
                    self.in_chat_search_cursor = 0;
                    return Task::none();
                }
                self.in_chat_search_cursor =
                    chat::step_search_cursor(self.in_chat_search_cursor, matches.len(), false);
                self.snap_to_active_search_match(&matches)
            }
            Message::InChatSearchNext => {
                let matches = self.active_in_chat_search_matches();
                if matches.is_empty() {
                    self.in_chat_search_cursor = 0;
                    return Task::none();
                }
                self.in_chat_search_cursor =
                    chat::step_search_cursor(self.in_chat_search_cursor, matches.len(), true);
                self.snap_to_active_search_match(&matches)
            }
            Message::InChatSearchSubmit => {
                if self.keyboard_modifiers.shift() {
                    Task::done(Message::InChatSearchNext)
                } else {
                    Task::done(Message::InChatSearchPrev)
                }
            }
            Message::ToggleChatInfo => {
                self.chat_info_open = !self.chat_info_open;
                if self.chat_info_open {
                    if let Some(tref) = self.active_thread.clone() {
                        return self.fetch_thread_info_task(tref);
                    }
                }
                Task::none()
            }
            Message::ThreadInfoLoaded { key, info } => {
                self.thread_info.insert(key, info);
                Task::none()
            }
            Message::ComposerTextChanged(v) => {
                self.composer_text = v.clone();
                if let Some(tref) = &self.active_thread {
                    let key = tref.key();
                    if v.trim().is_empty() {
                        self.settings.drafts.remove(&key);
                    } else {
                        self.settings.drafts.insert(key, v);
                    }
                    // Defer disk flush so fast EVKey/UniKey Vietnamese keystroke bursts never stall on I/O.
                    self.drafts_dirty = true;
                    if self.core_prefs.send_typing && self.composer_text.len() % 8 == 1 {
                        let b = self.backend.clone();
                        let s = self.settings.server.clone();
                        let tr = tref.clone();
                        return Task::perform(
                            async move {
                                let _ = b
                                    .request_empty(
                                        &s,
                                        "POST",
                                        &format!("/api/threads/{}/{}/typing", tr.kind, tr.id),
                                        None,
                                    )
                                    .await;
                            },
                            |_| Message::Noop,
                        );
                    }
                }
                Task::none()
            }
            Message::ComposerSubmit => {
                // Only plain Enter submits; ignore Shift+Enter / Ctrl+Enter / Alt+Enter so IME
                // and modifier key combinations never fire an unintended send.
                if self.keyboard_modifiers.shift()
                    || self.keyboard_modifiers.control()
                    || self.keyboard_modifiers.alt()
                {
                    return Task::none();
                }
                Task::done(Message::SendMessage)
            }
            Message::SendMessage => {
                let text = self.composer_text.trim().to_string();
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                if text.is_empty() {
                    return Task::none();
                }
                self.composer_text.clear();
                self.settings.drafts.remove(&tref.key());
                self.drafts_dirty = false;
                self.save_settings();
                let quote_id = self.reply_to.take().map(|m| m.id);
                let ttl_ms = self
                    .thread_info
                    .get(&tref.key())
                    .map(|i| i.ttl_ms)
                    .unwrap_or(0);

                let mut payload = json!({ "text": text });
                if let Some(qid) = quote_id {
                    payload["quoteMsgId"] = json!(qid);
                }
                if ttl_ms > 0 {
                    payload["ttl"] = json!(ttl_ms);
                }

                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/messages", tref.kind, tref.id),
                            Some(payload),
                        )
                        .await
                        .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }
            Message::StartReply(msg) => {
                self.reply_to = Some(msg);
                self.expanded_msg_id = None;
                iced::widget::text_input::focus(iced::widget::text_input::Id::new(
                    chat::COMPOSER_INPUT_ID,
                ))
            }
            Message::CancelReply => {
                self.reply_to = None;
                Task::none()
            }
            Message::InsertMention { name } => {
                if let Some(pos) = self.composer_text.rfind('@') {
                    self.composer_text.truncate(pos);
                    self.composer_text.push('@');
                    self.composer_text.push_str(&name);
                    self.composer_text.push(' ');
                }
                Task::none()
            }
            Message::ApplyQuickReply(body) => {
                self.composer_text = body;
                Task::none()
            }
            Message::ToggleComposerPanel(panel) => {
                self.composer_panel = if self.composer_panel == panel {
                    ComposerPanel::None
                } else {
                    panel
                };
                Task::none()
            }
            Message::SetComposerPanel(panel) => {
                self.composer_panel = panel;
                Task::none()
            }
            Message::AppendEmoji(em) => {
                self.composer_text.push_str(&em);
                Task::none()
            }
            Message::PickAttachmentFile => {
                self.composer_panel = ComposerPanel::None;
                Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose photo, video, or file to send")
                            .pick_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    Message::UploadFileSelected,
                )
            }
            Message::UploadFileSelected(opt_path) => {
                let (Some(path), Some(tref)) = (opt_path, self.active_thread.clone()) else {
                    return Task::none();
                };
                let filename = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("attachment.bin")
                    .to_string();
                let ct = guess_content_type(&filename);
                let q: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("name", &filename)
                    .finish();
                let endpoint = format!("/api/threads/{}/{}/attachments?{q}", tref.kind, tref.id);
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.show_toast(format!("Uploading {filename}…"));
                Task::perform(
                    async move {
                        b.upload_file(&s, &endpoint, ct, &path)
                            .await
                            .map(|_| format!("Sent {filename}"))
                    },
                    Message::ActionResult,
                )
            }
            Message::PasteClipboardImage => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                let Ok(mut cb) = arboard::Clipboard::new() else {
                    return Task::none();
                };
                let Ok(img_data) = cb.get_image() else {
                    return Task::none();
                };
                let Some(rgba) = image::RgbaImage::from_raw(
                    img_data.width as u32,
                    img_data.height as u32,
                    img_data.bytes.into_owned(),
                ) else {
                    return Task::none();
                };
                let mut png_bytes = Vec::new();
                if image::DynamicImage::ImageRgba8(rgba)
                    .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
                    .is_err()
                {
                    return Task::none();
                }
                let fname = format!("clipboard-{}.png", now_ms());
                match self.backend.core.save_temp_bytes(&fname, &png_bytes) {
                    Ok(path) => {
                        let q: String = url::form_urlencoded::Serializer::new(String::new())
                            .append_pair("name", &fname)
                            .finish();
                        let endpoint =
                            format!("/api/threads/{}/{}/attachments?{q}", tref.kind, tref.id);
                        let b = self.backend.clone();
                        let s = self.settings.server.clone();
                        self.show_toast("Sending pasted image…");
                        Task::perform(
                            async move {
                                b.upload_file(&s, &endpoint, "image/png", &path)
                                    .await
                                    .map(|_| "Sent pasted image".to_string())
                            },
                            Message::ActionResult,
                        )
                    }
                    Err(err) => {
                        self.show_toast(err);
                        Task::none()
                    }
                }
            }
            Message::ToggleVoiceRecording => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                if !self.recording_voice {
                    match self.backend.call_media.start_voice_recording() {
                        Ok(()) => {
                            self.recording_voice = true;
                            self.recording_started_ms = now_ms();
                        }
                        Err(err) => self.show_toast(format!("Mic error: {err}")),
                    }
                    Task::none()
                } else {
                    self.recording_voice = false;
                    let dur_ms = (now_ms() - self.recording_started_ms).max(500);
                    match self.backend.call_media.stop_voice_recording() {
                        Ok(Some(wav_path)) => {
                            let endpoint = format!(
                                "/api/threads/{}/{}/voice?duration={dur_ms}",
                                tref.kind, tref.id
                            );
                            let b = self.backend.clone();
                            let s = self.settings.server.clone();
                            self.show_toast("Sending voice message…");
                            Task::perform(
                                async move {
                                    b.upload_file(&s, &endpoint, "audio/wav", &wav_path)
                                        .await
                                        .map(|_| "Voice message sent.".to_string())
                                },
                                Message::ActionResult,
                            )
                        }
                        Ok(None) => Task::none(),
                        Err(err) => {
                            self.show_toast(format!("Voice record failed: {err}"));
                            Task::none()
                        }
                    }
                }
            }
            Message::SendContactCard { tref, user_id } => {
                self.composer_panel = ComposerPanel::None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/card", tref.kind, tref.id),
                            Some(json!({ "userId": user_id })),
                        )
                        .await
                        .map(|_| "Contact card sent.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::StickerSearchChanged(q) => {
                self.sticker_query = q;
                Task::none()
            }
            Message::SearchStickers => {
                let q = self.sticker_query.trim().to_string();
                if q.is_empty() {
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let enc: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("q", &q)
                    .finish();
                Task::perform(
                    async move {
                        b.request_json::<Vec<StickerInfo>>(
                            &s,
                            "GET",
                            &format!("/api/stickers?{enc}"),
                            None,
                        )
                        .await
                    },
                    Message::StickersLoaded,
                )
            }
            Message::StickersLoaded(res) => match res {
                Ok(list) => {
                    let mut tasks = Vec::new();
                    for st in list.iter().take(12) {
                        if let Some(t) = self.queue_image_fetch(&st.url) {
                            tasks.push(t);
                        }
                    }
                    self.sticker_results = list;
                    Task::batch(tasks)
                }
                Err(err) => {
                    self.show_toast(format!("Sticker search failed: {err}"));
                    Task::none()
                }
            },
            Message::SendSticker { tref, sticker } => {
                self.composer_panel = ComposerPanel::None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/stickers", tref.kind, tref.id),
                            Some(json!({
                                "id": sticker.id,
                                "catId": sticker.cat_id,
                                "type": sticker.r#type
                            })),
                        )
                        .await
                        .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }

            // ---- Message Actions ----
            Message::ToggleMessageActions(id) => {
                if self.expanded_msg_id.as_deref() == Some(id.as_str()) {
                    self.expanded_msg_id = None;
                } else {
                    self.expanded_msg_id = Some(id);
                }
                Task::none()
            }
            Message::PeekMessage(id) => {
                if !self.peeked_msg_ids.remove(&id) {
                    self.peeked_msg_ids.insert(id);
                }
                Task::none()
            }
            Message::SendReaction {
                tref,
                msg_id,
                reaction,
            } => {
                self.expanded_msg_id = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "PUT",
                            &format!(
                                "/api/threads/{}/{}/messages/{}/reaction",
                                tref.kind, tref.id, msg_id
                            ),
                            Some(json!({ "reaction": reaction })),
                        )
                        .await
                        .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }
            Message::CustomReactInputChanged(v) => {
                self.custom_react_input = v;
                Task::none()
            }
            Message::SendCustomReaction { tref, msg_id } => {
                let reaction = self.custom_react_input.trim().to_string();
                self.custom_react_input.clear();
                if reaction.is_empty() {
                    return Task::none();
                }
                Task::done(Message::SendReaction {
                    tref,
                    msg_id,
                    reaction,
                })
            }
            Message::CopyText(txt) => {
                // Copy from the focused-message overlay closes it, as on Android.
                self.expanded_msg_id = None;
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(txt);
                    self.show_toast("Copied to clipboard.");
                }
                self.expanded_msg_id = None;
                Task::none()
            }
            Message::OpenExternalUrl(url) => {
                let _ = open::that(&url);
                Task::none()
            }
            Message::RecallMessage { tref, msg_id } => {
                self.expanded_msg_id = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!(
                                "/api/threads/{}/{}/messages/{}/recall",
                                tref.kind, tref.id, msg_id
                            ),
                            None,
                        )
                        .await
                        .map(|_| "Message recalled.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::DeleteMessage { tref, msg_id } => {
                self.expanded_msg_id = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "DELETE",
                            &format!(
                                "/api/threads/{}/{}/messages/{}",
                                tref.kind, tref.id, msg_id
                            ),
                            None,
                        )
                        .await
                        .map(|_| "Message deleted.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::BookmarkMessage {
                thread_key,
                thread_name,
                msg,
            } => {
                self.expanded_msg_id = None;
                if !self.settings.saved_messages.iter().any(|m| m.id == msg.id) {
                    self.settings.saved_messages.insert(
                        0,
                        SavedMessage {
                            id: msg.id,
                            thread_key,
                            thread_name,
                            from_name: if msg.is_self {
                                "You".to_string()
                            } else {
                                msg.from_name
                            },
                            text: msg.text,
                            ts: msg.ts,
                            saved_at: now_ms(),
                        },
                    );
                    self.save_settings();
                    self.show_toast("Message bookmarked.");
                }
                Task::none()
            }
            Message::RemoveSavedMessage(id) => {
                self.settings.saved_messages.retain(|m| m.id != id);
                self.save_settings();
                Task::none()
            }
            Message::OpenSavedMessages => {
                self.list_menu_open = false;
                self.active_modal = Some(ActiveModal::SavedMessages);
                Task::none()
            }
            Message::TranslateMessage { msg_id, text } => {
                self.expanded_msg_id = None;
                let endpoint = if self.settings.translation_endpoint.trim().is_empty() {
                    "https://translate.argosopentech.com/translate".to_string()
                } else {
                    self.settings.translation_endpoint.trim().to_string()
                };
                Task::perform(
                    async move {
                        let client = reqwest::Client::new();
                        let res = client
                            .post(&endpoint)
                            .json(&json!({
                                "q": text,
                                "source": "auto",
                                "target": "en",
                                "format": "text"
                            }))
                            .send()
                            .await;
                        let translated = match res {
                            Ok(r) => r
                                .json::<Value>()
                                .await
                                .ok()
                                .and_then(|v| {
                                    v.get("translatedText")
                                        .and_then(Value::as_str)
                                        .map(str::to_string)
                                })
                                .unwrap_or_else(|| "(Translation unavailable)".to_string()),
                            Err(e) => format!("(Translation error: {e})"),
                        };
                        (msg_id, translated)
                    },
                    |(msg_id, text)| Message::TranslationLoaded { msg_id, text },
                )
            }
            Message::TranslationLoaded { msg_id, text } => {
                self.translations.insert(msg_id, text);
                Task::none()
            }
            Message::PinMessageAsNote { group_id, text } => {
                self.expanded_msg_id = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/groups/{group_id}/notes"),
                            Some(json!({ "title": text, "pinAct": true })),
                        )
                        .await
                        .map(|_| "Pinned to group board.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::StartMultiSelect(id) => {
                self.expanded_msg_id = None;
                self.multi_select_mode = true;
                self.selected_msg_ids.clear();
                self.selected_msg_ids.insert(id);
                Task::none()
            }
            Message::ToggleSelectMessage(id) => {
                if !self.selected_msg_ids.remove(&id) {
                    self.selected_msg_ids.insert(id);
                }
                if self.selected_msg_ids.is_empty() {
                    self.multi_select_mode = false;
                }
                Task::none()
            }
            Message::ExitMultiSelect => {
                self.multi_select_mode = false;
                self.selected_msg_ids.clear();
                Task::none()
            }
            Message::BatchForwardSelected => {
                let ids: Vec<String> = self.selected_msg_ids.iter().cloned().collect();
                if !ids.is_empty() {
                    self.forward_targets.clear();
                    self.active_modal = Some(ActiveModal::Forward { msg_ids: ids });
                }
                Task::none()
            }
            Message::BatchDeleteSelected => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                let ids: Vec<String> = self.selected_msg_ids.drain().collect();
                self.multi_select_mode = false;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        for id in ids {
                            let _ = b
                                .request_empty(
                                    &s,
                                    "DELETE",
                                    &format!(
                                        "/api/threads/{}/{}/messages/{}",
                                        tref.kind, tref.id, id
                                    ),
                                    None,
                                )
                                .await;
                        }
                        Ok("Deleted selected messages.".to_string())
                    },
                    Message::ActionResult,
                )
            }

            // ---- Polls ----
            Message::FetchPoll(poll_id) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<PollDetail>(&s, "GET", &format!("/api/polls/{poll_id}"), None)
                            .await
                    },
                    Message::PollLoaded,
                )
            }
            Message::PollLoaded(res) => {
                if let Ok(detail) = res {
                    self.polls.insert(detail.poll_id, detail);
                }
                Task::none()
            }
            Message::VotePollOption { poll_id, option_id } => {
                let mut option_ids = self
                    .polls
                    .get(&poll_id)
                    .map(|p| {
                        if p.allow_multiple {
                            let mut cur = p.my_votes.clone();
                            if let Some(idx) = cur.iter().position(|&id| id == option_id) {
                                cur.remove(idx);
                            } else {
                                cur.push(option_id);
                            }
                            cur
                        } else {
                            vec![option_id]
                        }
                    })
                    .unwrap_or_else(|| vec![option_id]);
                option_ids.sort();
                option_ids.dedup();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<PollDetail>(
                            &s,
                            "POST",
                            &format!("/api/polls/{poll_id}/vote"),
                            Some(json!({ "optionIds": option_ids })),
                        )
                        .await
                    },
                    Message::PollLoaded,
                )
            }
            Message::PollNewOptionChanged { poll_id, text } => {
                self.poll_new_option.insert(poll_id, text);
                Task::none()
            }
            Message::AddPollOption(poll_id) => {
                let opt = self
                    .poll_new_option
                    .remove(&poll_id)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if opt.is_empty() {
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<PollDetail>(
                            &s,
                            "POST",
                            &format!("/api/polls/{poll_id}/options"),
                            Some(json!({ "options": [opt] })),
                        )
                        .await
                    },
                    Message::PollLoaded,
                )
            }
            Message::LockPoll(poll_id) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<PollDetail>(
                            &s,
                            "POST",
                            &format!("/api/polls/{poll_id}/lock"),
                            None,
                        )
                        .await
                    },
                    Message::PollLoaded,
                )
            }
            Message::OpenCreatePollModal => {
                self.composer_panel = ComposerPanel::None;
                self.poll_question_input.clear();
                self.poll_options_input = vec![String::new(), String::new()];
                self.active_modal = Some(ActiveModal::CreatePoll);
                Task::none()
            }
            Message::PollQuestionChanged(v) => {
                self.poll_question_input = v;
                Task::none()
            }
            Message::PollOptionInputChanged { index, text } => {
                if let Some(slot) = self.poll_options_input.get_mut(index) {
                    *slot = text;
                }
                Task::none()
            }
            Message::AddPollDraftOption => {
                if self.poll_options_input.len() < 12 {
                    self.poll_options_input.push(String::new());
                }
                Task::none()
            }
            Message::SetPollAllowMultiple(v) => {
                self.poll_allow_multiple = v;
                Task::none()
            }
            Message::SetPollAllowAdd(v) => {
                self.poll_allow_add = v;
                Task::none()
            }
            Message::SetPollAnonymous(v) => {
                self.poll_anonymous = v;
                Task::none()
            }
            Message::SubmitCreatePoll => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                let q = self.poll_question_input.trim().to_string();
                let opts: Vec<String> = self
                    .poll_options_input
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if q.is_empty() || opts.len() < 2 {
                    self.show_toast("Enter a question and at least 2 options.");
                    return Task::none();
                }
                self.active_modal = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let body = json!({
                    "question": q,
                    "options": opts,
                    "allowMultiple": self.poll_allow_multiple,
                    "allowAddOptions": self.poll_allow_add,
                    "anonymous": self.poll_anonymous,
                });
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/groups/{}/polls", tref.id),
                            Some(body),
                        )
                        .await
                        .map(|_| "Poll created.".to_string())
                    },
                    Message::ActionResult,
                )
            }

            // ---- Chat Info Actions ----
            Message::SetChatAccent { thread_key, accent } => {
                match accent {
                    Some(a) => {
                        self.settings.chat_accents.insert(thread_key, a);
                    }
                    None => {
                        self.settings.chat_accents.remove(&thread_key);
                    }
                }
                self.save_settings();
                Task::none()
            }
            Message::PickChatWallpaper(thread_key) => Task::perform(
                async move {
                    let path = rfd::AsyncFileDialog::new()
                        .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                        .await
                        .map(|h| h.path().to_path_buf());
                    (thread_key, path)
                },
                |(thread_key, path)| Message::WallpaperPicked { thread_key, path },
            ),
            Message::WallpaperPicked { thread_key, path } => {
                if let Some(p) = path {
                    let ps = p.to_string_lossy().to_string();
                    match thread_key {
                        Some(k) => {
                            self.settings.per_chat_wallpapers.insert(k, ps);
                        }
                        None => {
                            self.settings.wallpaper_path = Some(ps);
                        }
                    }
                    self.save_settings();
                    self.show_toast("Wallpaper updated.");
                }
                Task::none()
            }
            Message::ClearChatWallpaper(thread_key) => {
                match thread_key {
                    Some(k) => {
                        self.settings.per_chat_wallpapers.remove(&k);
                    }
                    None => {
                        self.settings.wallpaper_path = None;
                    }
                }
                self.save_settings();
                Task::none()
            }
            Message::UpdateChatNote { thread_key, note } => {
                if note.trim().is_empty() {
                    self.settings.chat_notes.remove(&thread_key);
                } else {
                    self.settings.chat_notes.insert(thread_key, note);
                }
                self.save_settings();
                Task::none()
            }
            Message::ToggleThreadLabel {
                label_id,
                thread_id,
            } => {
                for lbl in &mut self.labels {
                    if lbl.id == label_id {
                        if let Some(pos) = lbl.conversations.iter().position(|c| c == &thread_id) {
                            lbl.conversations.remove(pos);
                        } else {
                            lbl.conversations.push(thread_id.clone());
                        }
                    }
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let payload = json!({ "labels": self.labels });
                Task::perform(
                    async move {
                        b.request_empty(&s, "PUT", "/api/labels", Some(payload))
                            .await
                            .map(|_| "Labels updated.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::SetThreadTtl { tref, ttl_ms } => {
                self.thread_info.entry(tref.key()).or_default().ttl_ms = ttl_ms;
                self.show_toast(if ttl_ms == 0 {
                    "Disappearing messages turned off."
                } else {
                    "Disappearing message TTL set for new messages."
                });
                Task::none()
            }
            Message::AliasInputChanged(v) => {
                self.alias_input = v;
                Task::none()
            }
            Message::SaveFriendAlias(user_id) => {
                let alias = self.alias_input.trim().to_string();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        if alias.is_empty() {
                            b.request_empty(&s, "DELETE", &format!("/api/friends/{user_id}/alias"), None)
                                .await
                                .map(|_| "Alias removed.".to_string())
                        } else {
                            b.request_empty(
                                &s,
                                "PUT",
                                &format!("/api/friends/{user_id}/alias"),
                                Some(json!({ "alias": alias })),
                            )
                            .await
                            .map(|_| "Alias saved.".to_string())
                        }
                    },
                    Message::ActionResult,
                )
            }
            Message::BlockUser { user_id, block } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let method = if block { "POST" } else { "DELETE" };
                Task::perform(
                    async move {
                        b.request_empty(&s, method, &format!("/api/users/{user_id}/block"), None)
                            .await
                            .map(|_| if block { "User blocked." } else { "User unblocked." }.to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::RemoveFriend(user_id) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "DELETE", &format!("/api/friends/{user_id}"), None)
                            .await
                            .map(|_| "Friend removed.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::GroupRenameInputChanged(v) => {
                self.group_rename_input = v;
                Task::none()
            }
            Message::RenameGroup(group_id) => {
                let name = self.group_rename_input.trim().to_string();
                if name.is_empty() {
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "PUT",
                            &format!("/api/groups/{group_id}/name"),
                            Some(json!({ "name": name })),
                        )
                        .await
                        .map(|_| "Group renamed.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::GroupNoteInputChanged(v) => {
                self.group_note_input = v;
                Task::none()
            }
            Message::CreateGroupNote(group_id) => {
                let title = self.group_note_input.trim().to_string();
                if title.is_empty() {
                    return Task::none();
                }
                self.group_note_input.clear();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/groups/{group_id}/notes"),
                            Some(json!({ "title": title, "pinAct": true })),
                        )
                        .await
                        .map(|_| "Pinned group note added.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::ToggleGroupLink { group_id, enable } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let method = if enable { "POST" } else { "DELETE" };
                Task::perform(
                    async move {
                        b.request_empty(&s, method, &format!("/api/groups/{group_id}/link"), None)
                            .await
                            .map(|_| if enable { "Invite link enabled." } else { "Invite link disabled." }.to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::ToggleGroupDeputy {
                group_id,
                user_id,
                add,
            } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let method = if add { "POST" } else { "DELETE" };
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            method,
                            &format!("/api/groups/{group_id}/deputies/{user_id}"),
                            None,
                        )
                        .await
                        .map(|_| "Group deputy updated.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::LeaveGroup { group_id, silent } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.active_thread = None;
                self.chat_info_open = false;
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/groups/{group_id}/leave"),
                            Some(json!({ "silent": silent })),
                        )
                        .await
                        .map(|_| "Left group.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::ExportChat {
                tref,
                thread_name,
                format,
            } => {
                let core = self.backend.core.clone();
                let ext = format.clone();
                let suggested = format!("zalo-export-{}.{ext}", tref.id);
                Task::perform(
                    async move {
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_file_name(&suggested)
                            .save_file()
                            .await
                        else {
                            return Ok(String::new());
                        };
                        export_chat(
                            &core,
                            &tref.kind,
                            &tref.id,
                            &thread_name,
                            &format,
                            handle.path(),
                        )
                        .await
                        .map(|p| format!("Exported to {p}"))
                    },
                    Message::ActionResult,
                )
            }

            // ---- Modals ----
            Message::CloseModal => {
                self.active_modal = None;
                Task::none()
            }
            Message::OpenContacts(tab) => {
                self.list_menu_open = false;
                self.active_modal = Some(ActiveModal::Contacts { tab });
                Task::batch(vec![
                    self.fetch_friends_task(),
                    self.fetch_friend_requests_task(),
                ])
            }
            Message::FriendsLoaded(res) => {
                if let Ok(list) = res {
                    self.friends = list;
                }
                Task::none()
            }
            Message::FriendRequestsLoaded { received, sent } => {
                self.friend_requests = received;
                self.sent_requests = sent;
                Task::none()
            }
            Message::OpenUserThread { user_id, name } => {
                self.active_modal = None;
                let tref = ThreadRef::new("user", user_id.clone());
                if !self.threads.iter().any(|t| t.key() == tref.key()) {
                    self.threads.insert(
                        0,
                        ThreadSummary {
                            id: user_id,
                            kind: "user".to_string(),
                            name,
                            ..Default::default()
                        },
                    );
                }
                Task::done(Message::SelectThread(tref))
            }
            Message::AcceptFriendRequest(uid) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "POST", &format!("/api/friend-requests/{uid}/accept"), None)
                            .await
                            .map(|_| "Friend request accepted.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::RejectFriendRequest(uid) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "POST", &format!("/api/friend-requests/{uid}/reject"), None)
                            .await
                            .map(|_| "Friend request rejected.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::CancelSentFriendRequest(uid) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "DELETE", &format!("/api/friend-requests/{uid}"), None)
                            .await
                            .map(|_| "Friend request canceled.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::PhoneQueryChanged(v) => {
                self.phone_query = v;
                Task::none()
            }
            Message::FindUserByPhone => {
                let phone = self.phone_query.trim().to_string();
                if phone.is_empty() {
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let enc: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("phone", &phone)
                    .finish();
                Task::perform(
                    async move {
                        b.request_json::<FoundUser>(&s, "GET", &format!("/api/users/find?{enc}"), None)
                            .await
                    },
                    Message::FoundUserLoaded,
                )
            }
            Message::FoundUserLoaded(res) => {
                match res {
                    Ok(u) => self.found_user = Some(u),
                    Err(err) => {
                        self.found_user = None;
                        self.show_toast(err);
                    }
                }
                Task::none()
            }
            Message::SendFriendRequest(uid) => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            "/api/friend-requests",
                            Some(json!({ "userId": uid, "message": "Hi!" })),
                        )
                        .await
                        .map(|_| "Friend request sent.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::NewGroupNameChanged(v) => {
                self.new_group_name = v;
                Task::none()
            }
            Message::ToggleNewGroupMember(id) => {
                if !self.new_group_members.remove(&id) {
                    self.new_group_members.insert(id);
                }
                Task::none()
            }
            Message::CreateGroup => {
                let members: Vec<String> = self.new_group_members.iter().cloned().collect();
                if members.len() < 2 {
                    self.show_toast("Select at least 2 members to create a group.");
                    return Task::none();
                }
                let name = self.new_group_name.trim().to_string();
                self.active_modal = None;
                self.new_group_name.clear();
                self.new_group_members.clear();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            "/api/groups",
                            Some(json!({ "name": name, "members": members })),
                        )
                        .await
                        .map(|_| "Group created.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::JoinLinkInputChanged(v) => {
                self.join_link_input = v;
                Task::none()
            }
            Message::JoinGroupByLink => {
                let link = self.join_link_input.trim().to_string();
                if link.is_empty() {
                    return Task::none();
                }
                self.active_modal = None;
                self.join_link_input.clear();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            "/api/groups/join-link",
                            Some(json!({ "link": link })),
                        )
                        .await
                        .map(|_| "Joined group.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenForwardModal(msg_ids) => {
                self.expanded_msg_id = None;
                self.forward_targets.clear();
                self.active_modal = Some(ActiveModal::Forward { msg_ids });
                Task::none()
            }
            Message::ToggleForwardTarget(key) => {
                if !self.forward_targets.remove(&key) {
                    self.forward_targets.insert(key);
                }
                Task::none()
            }
            Message::ConfirmForward => {
                let Some(ActiveModal::Forward { msg_ids }) = self.active_modal.take() else {
                    return Task::none();
                };
                let Some(src) = self.active_thread.clone() else {
                    return Task::none();
                };
                let targets: Vec<Value> = self
                    .forward_targets
                    .drain()
                    .filter_map(|k| {
                        let (kind, id) = k.split_once(':')?;
                        Some(json!({ "kind": kind, "id": id }))
                    })
                    .collect();
                if targets.is_empty() {
                    return Task::none();
                }
                self.multi_select_mode = false;
                self.selected_msg_ids.clear();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        for mid in msg_ids {
                            let _ = b
                                .request_empty(
                                    &s,
                                    "POST",
                                    &format!(
                                        "/api/threads/{}/{}/messages/{}/forward",
                                        src.kind, src.id, mid
                                    ),
                                    Some(json!({ "targets": targets })),
                                )
                                .await;
                        }
                        Ok("Message(s) forwarded.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenLightbox { url, title } => {
                let mut tasks = Vec::new();
                if let Some(t) = self.queue_image_fetch(&url) {
                    tasks.push(t);
                }
                self.active_modal = Some(ActiveModal::Lightbox { url, title });
                Task::batch(tasks)
            }
            Message::SaveMediaToDisk {
                url,
                suggested_name,
            } => {
                let cache = self.backend.media_cache.clone();
                Task::perform(
                    async move {
                        let bytes = cache.fetch_bytes(&url).await?;
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_file_name(&suggested_name)
                            .save_file()
                            .await
                        else {
                            return Ok(String::new());
                        };
                        tokio::fs::write(handle.path(), &bytes)
                            .await
                            .map_err(|e| format!("Save failed: {e}"))?;
                        Ok(format!("Saved to {}", handle.path().display()))
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenHistorySyncModal => {
                self.active_modal = Some(ActiveModal::HistorySync);
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<HistorySyncStatus>(
                            &s,
                            "GET",
                            "/api/history-sync/status",
                            None,
                        )
                        .await
                    },
                    Message::HistorySyncLoaded,
                )
            }
            Message::HistorySyncLoaded(res) => {
                if let Ok(hs) = res {
                    self.history_sync = hs;
                }
                Task::none()
            }
            Message::StartHistorySync => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<HistorySyncStatus>(
                            &s,
                            "POST",
                            "/api/history-sync/start",
                            None,
                        )
                        .await
                    },
                    Message::HistorySyncLoaded,
                )
            }
            Message::CancelHistorySync => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_json::<HistorySyncStatus>(
                            &s,
                            "POST",
                            "/api/history-sync/cancel",
                            None,
                        )
                        .await
                    },
                    Message::HistorySyncLoaded,
                )
            }
            Message::OpenScheduleModal => {
                self.composer_panel = ComposerPanel::None;
                if self.composer_text.trim().is_empty() {
                    self.show_toast("Type a message first before scheduling.");
                } else {
                    self.active_modal = Some(ActiveModal::ScheduleSend);
                }
                Task::none()
            }
            Message::ScheduleDelayChanged(v) => {
                self.schedule_delay_mins = v;
                Task::none()
            }
            Message::ConfirmScheduleSend => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                let mins: i64 = self.schedule_delay_mins.trim().parse().unwrap_or(30).max(1);
                let send_at = now_ms() + mins * 60_000;
                let thread_name = self
                    .threads
                    .iter()
                    .find(|t| t.key() == tref.key())
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| tref.id.clone());
                let text = self.composer_text.trim().to_string();
                self.composer_text.clear();
                self.active_modal = None;
                let item = json!({
                    "kind": tref.kind,
                    "threadId": tref.id,
                    "threadName": thread_name,
                    "text": text,
                    "sendAt": send_at,
                });
                match self.backend.scheduler.scheduled_add(item) {
                    Ok(_) => {
                        self.scheduled_items =
                            serde_json::from_value(self.backend.scheduler.scheduled_list())
                                .unwrap_or_default();
                        self.show_toast(format!("Scheduled to send in {mins} min."));
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::RemoveScheduledMessage(id) => {
                let _ = self.backend.scheduler.scheduled_remove(&id);
                self.scheduled_items =
                    serde_json::from_value(self.backend.scheduler.scheduled_list())
                        .unwrap_or_default();
                Task::none()
            }
            Message::OpenReminderModal {
                thread_key,
                thread_name,
                text,
            } => {
                self.expanded_msg_id = None;
                self.active_modal = Some(ActiveModal::SetReminder {
                    thread_key,
                    thread_name,
                    text,
                });
                Task::none()
            }
            Message::ReminderDelayChanged(v) => {
                self.reminder_delay_mins = v;
                Task::none()
            }
            Message::ConfirmSetReminder {
                thread_key,
                thread_name,
                text,
            } => {
                let mins: i64 = self.reminder_delay_mins.trim().parse().unwrap_or(15).max(1);
                let remind_at = now_ms() + mins * 60_000;
                self.active_modal = None;
                let item = json!({
                    "threadKey": thread_key,
                    "threadName": thread_name,
                    "text": text,
                    "remindAt": remind_at,
                });
                match self.backend.scheduler.reminders_add(item) {
                    Ok(_) => {
                        self.reminder_items =
                            serde_json::from_value(self.backend.scheduler.reminders_list())
                                .unwrap_or_default();
                        self.show_toast(format!("Reminder set for {mins} min."));
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::RemoveReminder(id) => {
                let _ = self.backend.scheduler.reminders_remove(&id);
                self.reminder_items =
                    serde_json::from_value(self.backend.scheduler.reminders_list())
                        .unwrap_or_default();
                Task::none()
            }

            // ---- Calls ----
            Message::StartCall { user_id, video } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.call_muted = false;
                self.call_camera_on = video;
                Task::perform(
                    async move {
                        b.request_json::<ActiveCall>(
                            &s,
                            "POST",
                            "/api/calls/start",
                            Some(json!({ "userId": user_id, "video": video })),
                        )
                        .await
                    },
                    Message::CallLoaded,
                )
            }
            Message::CallLoaded(res) => match res {
                Ok(c) => {
                    if c.state == "connected" && !self.backend.call_media.is_active() {
                        self.start_native_call_media(&c);
                    }
                    self.active_call = Some(c);
                    Task::none()
                }
                Err(err) => {
                    self.show_toast(format!("Call failed: {err}"));
                    Task::none()
                }
            },
            Message::AnswerCall { call_id, video } => {
                self.call_muted = false;
                self.call_camera_on = video;
                if let Some(c) = &mut self.active_call {
                    c.state = "connecting".to_string();
                    c.video = video;
                }
                if let Some(c) = self.active_call.clone() {
                    self.start_native_call_media(&c);
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/calls/{call_id}/answer"),
                            Some(json!({ "video": video })),
                        )
                        .await
                        .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }
            Message::DeclineCall(call_id) => {
                self.backend.call_media.stop_call_media();
                self.active_call = None;
                self.call_video_frame = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/calls/{call_id}/decline"),
                            None,
                        )
                        .await
                        .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }
            Message::HangUpCall => {
                self.backend.call_media.stop_call_media();
                self.active_call = None;
                self.call_video_frame = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "POST", "/api/calls/hangup", None)
                            .await
                            .map(|_| String::new())
                    },
                    Message::ActionResult,
                )
            }
            Message::ToggleCallMute => {
                self.call_muted = !self.call_muted;
                self.backend.call_media.set_muted(self.call_muted);
                let muted = self.call_muted;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let _ = b
                            .request_empty(&s, "POST", "/api/calls/mute", Some(json!({ "muted": muted })))
                            .await;
                    },
                    |_| Message::Noop,
                )
            }
            Message::ToggleCallCamera => {
                self.call_camera_on = !self.call_camera_on;
                self.backend.call_media.set_camera_on(self.call_camera_on);
                let on = self.call_camera_on;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let _ = b
                            .request_empty(&s, "POST", "/api/calls/camera", Some(json!({ "on": on })))
                            .await;
                    },
                    |_| Message::Noop,
                )
            }
            Message::SelectInputDevice(d) => {
                self.selected_input_device = Some(d);
                Task::none()
            }
            Message::SelectOutputDevice(d) => {
                self.selected_output_device = Some(d);
                Task::none()
            }
            Message::RefreshAudioDevices => {
                self.input_devices = self.backend.call_media.list_input_devices();
                self.output_devices = self.backend.call_media.list_output_devices();
                self.show_toast("Audio devices refreshed.");
                Task::none()
            }

            // ---- Settings ----
            Message::OpenSettings(open) => {
                self.list_menu_open = false;
                self.settings_open = open;
                if open {
                    // Like Android, Settings opens on its category list.
                    self.settings_page = SettingsPage::Top;
                    self.relay_status = self.backend.relay.get_status().ok();
                    return Task::batch(vec![
                        self.fetch_core_prefs_task(),
                        self.fetch_storage_breakdown_task(),
                    ]);
                }
                self.read_open_chat_if_unread()
            }
            Message::SelectSettingsPage(page) => {
                self.settings_page = page;
                if page == SettingsPage::Connection {
                    self.relay_status = self.backend.relay.get_status().ok();
                } else if page == SettingsPage::Chats {
                    return self.fetch_storage_breakdown_task();
                }
                Task::none()
            }
            Message::TapAppearancePreview => {
                self.preview_tap_count += 1;
                if self.preview_tap_count >= 5 {
                    self.preview_tap_count = 0;
                    self.settings.appearance.ultra_expressive =
                        !self.settings.appearance.ultra_expressive;
                    self.save_settings();
                    self.show_toast(if self.settings.appearance.ultra_expressive {
                        "4x faster mode unlocked! 🚀"
                    } else {
                        "4x faster mode disabled."
                    });
                }
                Task::none()
            }
            Message::SetAccent(accent) => {
                self.settings.appearance.accent = accent;
                self.settings.appearance.dynamic_color = false;
                self.save_settings();
                Task::none()
            }
            Message::SetDynamicColor(v) => {
                self.settings.appearance.dynamic_color = v;
                self.save_settings();
                Task::none()
            }
            Message::SetThemeMode(mode) => {
                self.settings.appearance.theme_mode = mode;
                self.save_settings();
                Task::none()
            }
            Message::SetTintedBackground(v) => {
                self.settings.appearance.tinted_background = v;
                self.save_settings();
                Task::none()
            }
            Message::SetAmoledBlack(v) => {
                self.settings.appearance.amoled_black = v;
                self.save_settings();
                Task::none()
            }
            Message::SetReducedMotion(v) => {
                self.settings.reduced_motion = v;
                self.save_settings();
                Task::none()
            }
            Message::SetSoftwareRendering(v) => {
                self.settings.software_rendering = v;
                self.save_settings();
                // The renderer is picked before the window opens (see `main.rs`).
                self.show_toast("Restart Zalỏ to apply. Quit it from the tray, then open it again.");
                Task::none()
            }
            Message::SetUltraExpressive(v) => {
                self.settings.appearance.ultra_expressive = v;
                self.save_settings();
                Task::none()
            }
            Message::SetNotificationsEnabled(v) => {
                self.settings.notifications_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideNotifPreviews(v) => {
                self.settings.hide_notification_previews = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideOfficialAccounts(v) => {
                self.settings.hide_official_accounts = v;
                self.save_settings();
                Task::none()
            }
            Message::CorePrefsLoaded(res) => {
                if let Ok(cp) = res {
                    self.core_prefs = cp;
                }
                Task::none()
            }
            Message::SetKeepRecalled(v) => {
                self.core_prefs.keep_recalled = v;
                self.push_core_prefs()
            }
            Message::SetReadReceipts(v) => {
                self.core_prefs.read_receipts = v;
                self.push_core_prefs()
            }
            Message::SetSendTyping(v) => {
                self.core_prefs.send_typing = v;
                self.push_core_prefs()
            }
            Message::SetHidePreviews(v) => {
                self.settings.hide_previews = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideMessages(v) => {
                self.settings.hide_messages = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideAvatars(v) => {
                self.settings.hide_avatars = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideNames(v) => {
                self.settings.hide_names = v;
                self.save_settings();
                Task::none()
            }
            Message::SetDoubleClickReact(v) => {
                self.settings.double_click_react = v;
                self.save_settings();
                Task::none()
            }
            Message::SetCustomReactions(v) => {
                self.settings.custom_reactions = v;
                self.save_settings();
                Task::none()
            }
            Message::SetSavedMessagesEnabled(v) => {
                self.settings.saved_messages_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetLabelsEnabled(v) => {
                self.settings.labels_enabled = v;
                self.save_settings();
                if v {
                    self.fetch_labels_task()
                } else {
                    Task::none()
                }
            }
            Message::SetQuickRepliesEnabled(v) => {
                self.settings.quick_replies_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::QuickReplyShortcutChanged(v) => {
                self.new_quick_reply_shortcut = v;
                Task::none()
            }
            Message::QuickReplyTextChanged(v) => {
                self.new_quick_reply_text = v;
                Task::none()
            }
            Message::AddQuickReply => {
                let sc = self
                    .new_quick_reply_shortcut
                    .trim()
                    .trim_start_matches('/')
                    .to_string();
                let txt = self.new_quick_reply_text.trim().to_string();
                if !sc.is_empty() && !txt.is_empty() {
                    self.settings.quick_replies.push(QuickReplyTemplate {
                        id: format!("qr-{}", now_ms()),
                        shortcut: sc,
                        text: txt,
                    });
                    self.new_quick_reply_shortcut.clear();
                    self.new_quick_reply_text.clear();
                    self.save_settings();
                }
                Task::none()
            }
            Message::RemoveQuickReply(id) => {
                self.settings.quick_replies.retain(|q| q.id != id);
                self.save_settings();
                Task::none()
            }
            Message::SetNotesRemindersEnabled(v) => {
                self.settings.notes_reminders_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetTranslationEnabled(v) => {
                self.settings.translation_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetTranslationEndpoint(v) => {
                self.settings.translation_endpoint = v;
                self.save_settings();
                Task::none()
            }
            Message::SetAlertsEnabled(v) => {
                self.settings.alerts_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::AlertKeywordInputChanged(v) => {
                self.new_alert_keyword = v;
                Task::none()
            }
            Message::AddAlertKeyword => {
                let kw = self.new_alert_keyword.trim().to_string();
                if !kw.is_empty() && !self.settings.alert_keywords.contains(&kw) {
                    self.settings.alert_keywords.push(kw);
                    self.new_alert_keyword.clear();
                    self.save_settings();
                }
                Task::none()
            }
            Message::RemoveAlertKeyword(kw) => {
                self.settings.alert_keywords.retain(|k| k != &kw);
                self.save_settings();
                Task::none()
            }
            Message::SetQuietHoursEnabled(v) => {
                self.settings.quiet_hours_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetMessageRequestsEnabled(v) => {
                self.settings.message_requests_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetStickerExtrasEnabled(v) => {
                self.settings.sticker_extras_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetScheduledEnabled(v) => {
                self.settings.scheduled_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetCallRecordingEnabled(v) => {
                self.settings.call_recording_enabled = v;
                self.save_settings();
                Task::none()
            }
            Message::SetCallRecordingBeep(v) => {
                self.settings.call_recording_beep = v;
                self.save_settings();
                Task::none()
            }
            Message::SetDataSaver(v) => {
                self.settings.data_saver = v;
                self.save_settings();
                Task::none()
            }
            Message::BackupPasswordChanged(v) => {
                self.backup_password = v;
                Task::none()
            }
            Message::ExportBackup => {
                let pwd = self.backup_password.clone();
                if pwd.is_empty() {
                    self.show_toast("Enter a backup password first.");
                    return Task::none();
                }
                let core = self.backend.core.clone();
                Task::perform(
                    async move {
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_file_name("zalo-backup.zalobak")
                            .add_filter("Zalỏ Backup", &["zalobak"])
                            .save_file()
                            .await
                        else {
                            return Ok(String::new());
                        };
                        export_backup(&core, &pwd, handle.path())
                            .map(|p| format!("Encrypted backup saved to {p}"))
                    },
                    Message::ActionResult,
                )
            }
            Message::RestoreBackup => {
                let pwd = self.backup_password.clone();
                if pwd.is_empty() {
                    self.show_toast("Enter the backup password first.");
                    return Task::none();
                }
                let core = self.backend.core.clone();
                let sched = self.backend.scheduler.clone();
                Task::perform(
                    async move {
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .add_filter("Zalỏ Backup", &["zalobak"])
                            .pick_file()
                            .await
                        else {
                            return Ok(String::new());
                        };
                        restore_backup(&core, Some(&sched), &pwd, handle.path())
                            .map(|_| "Backup restored and core restarted.".to_string())
                    },
                    Message::ActionResult,
                )
            }

            // ---- Connection & Relay ----
            Message::SetServerOnDevice(on_device) => {
                self.settings.server.on_device = on_device;
                self.save_settings();
                if on_device {
                    if let Some(h) = self.remote_ws_task.take() {
                        h.abort();
                    }
                    let _ = self.backend.core.start();
                    self.fetch_status_task()
                } else {
                    Task::none()
                }
            }
            Message::SetRemoteServerUrl(u) => {
                self.settings.server.server_url = u;
                self.save_settings();
                Task::none()
            }
            Message::SetRemoteServerToken(t) => {
                self.settings.server.token = t;
                self.save_settings();
                Task::none()
            }
            Message::ApplyServerSettings => {
                self.save_settings();
                if let Some(h) = self.remote_ws_task.take() {
                    h.abort();
                }
                if !self.settings.server.on_device {
                    self.remote_ws_task =
                        Some(self.backend.spawn_remote_ws(self.settings.server.clone()));
                } else {
                    let _ = self.backend.core.start();
                }
                self.fetch_status_task()
            }
            Message::RelayStatusLoaded(res) => {
                match res {
                    Ok(st) => {
                        self.relay_host_input = st.host.clone();
                        self.relay_port_input = st.port.to_string();
                        self.relay_status = Some(st);
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::ToggleRelay(enabled) => {
                let relay = self.backend.relay.clone();
                let host = Some(self.relay_host_input.clone());
                let port = self.relay_port_input.trim().parse::<u16>().ok();
                let custom = if self.relay_custom_url_input.trim().is_empty() {
                    None
                } else {
                    Some(self.relay_custom_url_input.trim().to_string())
                };
                Task::perform(
                    async move { relay.configure(enabled, host, port, custom, Some(false)).await },
                    Message::RelayStatusLoaded,
                )
            }
            Message::RelayHostChanged(v) => {
                self.relay_host_input = v;
                Task::none()
            }
            Message::RelayPortChanged(v) => {
                self.relay_port_input = v;
                Task::none()
            }
            Message::RelayCustomUrlChanged(v) => {
                self.relay_custom_url_input = v;
                Task::none()
            }
            Message::ApplyRelayConfig { regenerate_token } => {
                let relay = self.backend.relay.clone();
                let enabled = self.relay_status.as_ref().is_some_and(|r| r.enabled);
                let host = Some(self.relay_host_input.clone());
                let port = self.relay_port_input.trim().parse::<u16>().ok();
                let custom = if self.relay_custom_url_input.trim().is_empty() {
                    None
                } else {
                    Some(self.relay_custom_url_input.trim().to_string())
                };
                Task::perform(
                    async move {
                        relay
                            .configure(enabled, host, port, custom, Some(regenerate_token))
                            .await
                    },
                    Message::RelayStatusLoaded,
                )
            }
            Message::SelectRelayUrl(url) => {
                if let Ok(qr) = self.backend.relay.get_qr(&url) {
                    if let Some(st) = &mut self.relay_status {
                        st.selected_url = url;
                        st.pairing_uri = qr.pairing_uri;
                        st.qr_svg = qr.qr_svg;
                    }
                }
                Task::none()
            }
            Message::SetEcoTrayMode(v) => {
                self.settings.eco_tray_mode = v;
                self.save_settings();
                Task::none()
            }
            Message::SetAutostart(v) => {
                self.settings.autostart = v;
                self.save_settings();
                if let Err(err) = self.backend.set_autostart(v) {
                    self.show_toast(err);
                }
                Task::none()
            }

            // ---- Developer ----
            Message::SetPerfOverlay(v) => {
                self.settings.perf_overlay = v;
                self.save_settings();
                Task::none()
            }
            Message::SetReplayMode(mode) => {
                self.replay_mode = mode.clone();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "PUT",
                            "/api/debug/replay-mode",
                            Some(json!({ "mode": mode })),
                        )
                        .await
                        .map(|_| format!("Replay mode set to {mode}"))
                    },
                    Message::ActionResult,
                )
            }
            Message::FetchDebugLog(kind) => {
                if kind == "startup" {
                    self.debug_log_title = "Startup log".to_string();
                    self.debug_log_text = self.backend.core.get_startup_log();
                    return Task::none();
                }
                let (title, path) = match kind.as_str() {
                    "call" => ("Call trace log", "/api/debug/call-log"),
                    "replay" => ("Replay log", "/api/debug/replay-log"),
                    _ => ("Socket log", "/api/debug/socket-log"),
                };
                let title_s = title.to_string();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let content = b
                            .request_text(&s, "GET", path)
                            .await
                            .unwrap_or_else(|e| format!("Error: {e}"));
                        (title_s, content)
                    },
                    |(title, content)| Message::DebugLogLoaded { title, content },
                )
            }
            Message::DebugLogLoaded { title, content } => {
                self.debug_log_title = title;
                self.debug_log_text = content;
                Task::none()
            }

            // ---- Media Cache & Generic Action Result ----
            Message::StorageBreakdownLoaded(breakdown) => {
                self.storage_breakdown = breakdown;
                Task::none()
            }
            Message::ClearMediaCache => {
                // Drop decoded textures, rounded-image caches, in-memory image bytes, and backend RAM cache.
                widgets::clear_image_caches();
                self.image_cache.clear();
                self.image_cache.shrink_to_fit();
                self.image_inflight.clear();
                self.backend.media_cache.clear_memory();

                let b = self.backend.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let freed = b.clear_media_cache()?;
                            let breakdown = b.storage_breakdown();
                            Ok((freed, breakdown))
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Cache clear task failed: {e}")))
                    },
                    Message::MediaCacheCleared,
                )
            }
            Message::MediaCacheCleared(res) => {
                match res {
                    Ok((freed, breakdown)) => {
                        self.storage_breakdown = breakdown;
                        self.show_toast(format!(
                            "Cleared {} of media cache",
                            format_bytes(freed as i64)
                        ));
                    }
                    Err(err) => {
                        self.show_toast(format!("Failed to clear media cache: {err}"));
                    }
                }
                Task::none()
            }
            Message::ImageLoaded { url, bytes } => {
                self.image_inflight.remove(&url);
                if let Ok(data) = bytes {
                    self.image_cache.insert(url, data);
                }
                Task::none()
            }
            Message::ActionResult(res) => {
                match res {
                    Ok(msg) => {
                        if !msg.is_empty() {
                            self.show_toast(msg);
                        }
                    }
                    Err(err) => self.show_toast(err),
                }
                let mut tasks = vec![self.fetch_threads_task()];
                if let Some(active) = self.active_thread.clone() {
                    tasks.push(self.fetch_messages_task(active.clone(), None));
                    if self.chat_info_open {
                        tasks.push(self.fetch_thread_info_task(active));
                    }
                }
                Task::batch(tasks)
            }
        }
    }

    fn push_core_prefs(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let body = json!({
            "keepRecalled": self.core_prefs.keep_recalled,
            "readReceipts": self.core_prefs.read_receipts,
            "sendTyping": self.core_prefs.send_typing,
        });
        Task::perform(
            async move {
                b.request_json::<CorePrefs>(&s, "PUT", "/api/prefs", Some(body))
                    .await
            },
            Message::CorePrefsLoaded,
        )
    }

    pub fn view(&self) -> Element<'_, Message> {
        let base_palette = self.current_palette();

        // 1. App Lock Gate
        if self.app_locked {
            return view_app_lock(self, base_palette);
        }

        // 2. Settings Fullscreen Subview
        let base_view: Element<'_, Message> = if self.settings_open {
            view_settings(self, base_palette)
        } else if !self.status.is_logged_in() {
            // 3. Login Screen
            view_login(self, base_palette)
        } else {
            // 4. Main Adaptive Split View (`340px` left pane + chat pane + optional `320px` Chat Info drawer)
            let narrow = self.window_width < 700.0;
            let active_thread_summary = self
                .active_thread
                .as_ref()
                .and_then(|tr| self.threads.iter().find(|t| t.key() == tr.key()));

            let chat_palette = active_thread_summary
                .and_then(|t| self.settings.chat_accents.get(&t.key()).copied())
                .map(|acc| {
                    base_palette.with_chat_accent(
                        &self.settings.appearance,
                        self.system_dark,
                        self.system_accent_hex.as_deref(),
                        Some(acc),
                    )
                })
                .unwrap_or(base_palette);

            if narrow {
                if let Some(t) = active_thread_summary {
                    if self.chat_info_open {
                        view_chat_info(self, t, chat_palette)
                    } else {
                        view_chat_pane(self, t, chat_palette, true)
                    }
                } else {
                    view_thread_list(self, base_palette, true)
                }
            } else {
                let left = view_thread_list(self, base_palette, false);
                let center = match active_thread_summary {
                    Some(t) => view_chat_pane(self, t, chat_palette, false),
                    None => view_no_chat_selected(base_palette),
                };
                // `VerticalDivider`: 1px `outlineVariant` between the panes.
                let divider = move || {
                    vertical_rule(1).style(move |_| iced::widget::rule::Style {
                        color: base_palette.outline_variant,
                        width: 1,
                        radius: 0.0.into(),
                        fill_mode: iced::widget::rule::FillMode::Full,
                    })
                };
                let mut main_row = row![left, divider(), center]
                    .width(Length::Fill)
                    .height(Length::Fill);
                if self.chat_info_open {
                    if let Some(t) = active_thread_summary {
                        main_row = main_row
                            .push(divider())
                            .push(view_chat_info(self, t, chat_palette));
                    }
                }
                main_row.into()
            }
        };

        // 5. Stack overlays: Modals, Call Overlay, Toast Banner, Perf Overlay
        let mut layers: Vec<Element<'_, Message>> = vec![base_view];

        if let Some(modal) = view_active_modal(self, base_palette) {
            layers.push(modal);
        }

        if let Some(call) = view_call_overlay(self, base_palette) {
            layers.push(call);
        }

        if let Some((toast_msg, _)) = &self.toast {
            // M3 snackbar (`SnackbarHost` in App.kt), floating above the composer.
            let p = base_palette;
            layers.push(
                container(
                    container(
                        typography::body_medium(toast_msg.as_str())
                            .color(theme::inverse_on_surface(&p)),
                    )
                    .padding([14, 16])
                    .max_width(560)
                    .style(move |_| theme::snackbar_style(&p)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::End)
                .padding(iced::Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: 84.0,
                    left: 16.0,
                })
                .into(),
            );
        }

        if self.settings.perf_overlay {
            let perf_str = format!(
                "Zero-WebView2 Iced · tick #{} · imgs: {} · threads: {}",
                self.frame_count,
                self.image_cache.len(),
                self.threads.len()
            );
            layers.push(
                container(
                    container(text(perf_str).size(11).color(hex(0xFFFFFF)))
                        .padding([4, 10])
                        .style(|_| card_style(iced::Color::from_rgba(0.0, 0.0, 0.0, 0.72), 999.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::Start)
                .padding(10)
                .into(),
            );
        }

        stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// Asks Windows to take back the RAM pages the app isn't touching (`SetProcessWorkingSetSize` with
/// -1/-1, the same as `EmptyWorkingSet`). Nothing is freed from the app's point of view: pages it
/// touches again come back in, from RAM's standby list or the page file. Used while hidden to the tray.
fn trim_working_set() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn SetProcessWorkingSetSize(process: isize, minimum: usize, maximum: usize) -> i32;
        }
        // SAFETY: Win32 calls on this process's own pseudo-handle; (SIZE_T)-1 for both means "trim".
        unsafe {
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
}

fn guess_content_type(filename: &str) -> &'static str {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else {
        "application/octet-stream"
    }
}
