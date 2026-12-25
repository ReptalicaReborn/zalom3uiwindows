//! The controller: `ZaloApp::update` and the backend tasks it starts.
//!
//! An Elm-style state machine (message in, state changed, follow-up [`Task`] out), carried over
//! from the iced version. [`Task`] is the GPUI shim in `runtime.rs` with the same API, so this logic
//! is framework-independent apart from the few window [`Effect`]s.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use super::runtime::{Effect, Task};
use super::*;
use crate::backend::tray::{spawn_exit_watchdog, TrayCommand};
use crate::backend::BackendEvent;
use crate::models::{
    ActiveCall, BoardNoteItem, ChatLabel, ChatMessage, CorePrefs, FoundUser, FriendRequest,
    GroupLinkInfo, GroupMember, HistorySyncStatus, IncomingCall, LabelList, Mention, Person, PollDetail,
    QuickReplyTemplate, SavedMessage, SearchResults, ServerSettings, SessionStatus, StickerInfo,
    ThreadMessagesResponse, ThreadRef, ThreadSummary,
};
use crate::utils::{format_bytes, now_ms, sha256_hex};

const MAX_RECENT_STICKERS: usize = 24;
const MAX_SEARCH_HITS: usize = 25;
/// How long a click on a message waits for a second one, while a double-click means a reaction.
const DOUBLE_CLICK_WAIT: Duration = Duration::from_millis(300);
/// How often a history sync on screen is asked for its progress, besides what its events tell.
const HISTORY_SYNC_CHECK: Duration = Duration::from_secs(3);
/// How long quitting the app waits for what is still being sent. The daemon waits longer for us.
const QUIT_WAITS_FOR_WORK: Duration = Duration::from_secs(2);

/// Index displayed attachments once per conversation revision, even during an avatar burst.
pub(super) type MediaUrls = Memo<(u64, String), Rc<HashSet<String>>>;

fn active_thread_uses_media_url(
    cache: &MediaUrls,
    revision: u64,
    active: Option<&ThreadRef>,
    messages: &HashMap<String, Vec<ChatMessage>>,
    url: &str,
) -> bool {
    let Some(thread) = active else { return false };
    let key = thread.key();
    let Some(list) = messages.get(&key) else { return false };
    cache.get((revision, key), || {
        Rc::new(list.iter()
            .filter_map(ChatMessage::picture_url)
            .map(str::to_owned)
            .collect())
    }).contains(url)
}

/// One running request per resource. The bool records demand since it started.
#[derive(Default)]
pub(super) struct WsRefreshes {
    threads: Option<bool>,
    messages: HashMap<ThreadRef, bool>,
}

impl WsRefreshes {
    fn start_threads(&mut self) -> bool {
        if self.threads.is_some() {
            self.threads = Some(true);
            return false;
        }
        self.threads = Some(false);
        true
    }

    fn finish_threads(&mut self) -> bool {
        self.threads.take() == Some(true)
    }

    fn start_messages(&mut self, thread: &ThreadRef) -> bool {
        if let Some(pending) = self.messages.get_mut(thread) {
            *pending = true;
            return false;
        }
        self.messages.insert(thread.clone(), false);
        true
    }

    fn finish_messages(&mut self, thread: &ThreadRef) -> bool {
        self.messages.remove(thread) == Some(true)
    }
}

/// The clipboard, for pictures. It stays open: on Linux what was copied goes away with it.
#[derive(Default)]
struct PictureClipboard(Option<arboard::Clipboard>);

impl PictureClipboard {
    fn get(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.0.is_none() {
            self.0 = Some(arboard::Clipboard::new().map_err(|e| format!("Clipboard unavailable: {e}"))?);
        }
        self.0.as_mut().ok_or_else(|| "Clipboard unavailable".to_string())
    }
}

fn lock_clipboard() -> std::sync::MutexGuard<'static, PictureClipboard> {
    static CLIPBOARD: Mutex<PictureClipboard> = Mutex::new(PictureClipboard(None));
    CLIPBOARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Settings on their way to the daemon. One request runs at a time and takes what is the newest by
/// then, so that quick changes land in order.
#[derive(Clone, Default)]
pub(super) struct SettingsOutbox {
    next: Arc<Mutex<Option<DesktopSettings>>>,
    sending: Arc<tokio::sync::Mutex<()>>,
}

impl SettingsOutbox {
    fn lock_next(&self) -> std::sync::MutexGuard<'_, Option<DesktopSettings>> {
        self.next.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn put(&self, settings: DesktopSettings) {
        *self.lock_next() = Some(settings);
    }

    /// Returns once everything put in before is saved.
    async fn send(&self, backend: &DesktopBackend) {
        let _turn = self.sending.lock().await;
        let next = self.lock_next().take();
        if let Some(settings) = next {
            if let Err(err) = backend.save_desktop_settings_async(settings).await {
                tracing::warn!("Failed to persist settings via daemon: {err}");
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.sending.try_lock().is_ok() && self.lock_next().is_none()
    }
}

impl ZaloApp {
    pub(crate) fn active_thread_uses_media_url(&self, url: &str) -> bool {
        active_thread_uses_media_url(
            &self.chat_media_urls,
            self.chat_layout_rev,
            self.active_thread.as_ref(),
            &self.messages_by_thread,
            url,
        )
    }

    fn messages_changed(&mut self) {
        self.chat_layout_rev = self.chat_layout_rev.wrapping_add(1);
    }

    fn thread_items_changed(&mut self) {
        self.thread_list_rev = self.thread_list_rev.wrapping_add(1);
    }

    /// The entry of a chat, whether or not it may be shown.
    pub fn thread(&self, kind: &str, id: &str) -> Option<&ThreadSummary> {
        self.threads.iter().chain(&self.concealed_threads).find(|t| t.kind == kind && t.id == id)
    }

    fn thread_mut(&mut self, kind: &str, id: &str) -> Option<&mut ThreadSummary> {
        let mut all = self.threads.iter_mut().chain(&mut self.concealed_threads);
        all.find(|t| t.kind == kind && t.id == id)
    }

    /// Takes over the chats the core has, and puts aside the ones that are hidden in Zalo.
    pub(super) fn set_threads(&mut self, chats: Vec<ThreadSummary>) {
        self.thread_items_changed();
        (self.concealed_threads, self.threads) =
            chats.into_iter().partition(|chat| self.concealed.conceals(&chat.key()));
    }

    /// Remembers that the user wrote in these chats, so they are no message requests, whoever has
    /// the last word later.
    fn note_written_in(&mut self, keys: impl IntoIterator<Item = String>) {
        let known = self.settings.moved_to_main.len();
        self.settings.moved_to_main.extend(keys);
        if self.settings.moved_to_main.len() != known {
            self.save_settings();
        }
    }

    /// Adds a chat that the core doesn't list yet.
    fn add_thread(&mut self, chat: ThreadSummary) {
        if self.thread(&chat.kind, &chat.id).is_some() {
            return;
        }
        let list = if self.concealed.conceals(&chat.key()) {
            &mut self.concealed_threads
        } else {
            &mut self.threads
        };
        list.insert(0, chat);
        self.thread_items_changed();
    }

    /// Whether nothing on screen may tell of the chat with this key: it is hidden in Zalo, and not
    /// open after its PIN was entered.
    pub fn out_of_sight(&self, key: &str) -> bool {
        let unlocked = self.unlocked_chat.as_ref().filter(|chat| self.active_thread.as_ref() == Some(chat));
        self.concealed.conceals(key) && unlocked.is_none_or(|chat| chat.key() != key)
    }

    /// What is scheduled in the chats that may be shown.
    pub fn scheduled_in_sight(&self) -> Vec<&ScheduledMessageItem> {
        self.scheduled_items.iter().filter(|item| !self.out_of_sight(&item.thread_key())).collect()
    }

    /// The reminders of the chats that may be shown.
    pub fn reminders_in_sight(&self) -> Vec<&ReminderItem> {
        self.reminder_items.iter().filter(|item| !self.out_of_sight(&item.thread_key)).collect()
    }

    /// Whether the PIN of the hidden chats is in the search field, which lists them.
    pub fn hidden_chats_listed(&self) -> bool {
        self.search_open && self.concealed.is_pin(&self.search_query)
    }

    /// Takes over from the backend which chats are hidden in Zalo.
    fn follow_concealed_chats(&mut self) -> Task<Message> {
        let now = self.backend.presence.watch_concealed().borrow().clone();
        if now == self.concealed {
            return Task::none();
        }
        self.concealed = now;
        let mut chats = std::mem::take(&mut self.concealed_threads);
        chats.append(&mut self.threads);
        self.set_threads(chats);
        let concealed = &self.concealed;
        self.search_hits.retain(|hit| !concealed.conceals(&hit.thread_key()));

        if let ConcealedChats::Known(_) = self.concealed {
            if std::mem::take(&mut self.settings.hidden_chats_notice_read) {
                self.save_settings();
            }
            // Hidden just now, on another device.
            if self.active_thread.as_ref().is_some_and(|open| self.out_of_sight(&open.key())) {
                self.active_modal = None;
                self.close_chat();
                self.show_toast("You hid this chat in Zalo. Type its PIN in the search to open it.");
            }
        }
        if self.status.is_logged_in() {
            // In the order they belong in.
            self.fetch_threads_task()
        } else {
            Task::none()
        }
    }

    /// Asks for the PIN before a hidden chat is opened.
    fn ask_for_hidden_chat_pin(&mut self, chat: ThreadRef) -> Task<Message> {
        if self.concealed == ConcealedChats::Unknown {
            self.show_toast("Still finding out which chats you hid in Zalo. Try again in a moment.");
            return Task::none();
        }
        self.hidden_pin_input.clear();
        self.hidden_pin_error = None;
        self.active_modal = Some(ActiveModal::HiddenChatPin(chat));
        Task::none()
    }

    /// Puts the hidden chats out of sight again.
    fn leave_hidden_chats(&mut self) {
        if self.hidden_chats_listed() {
            self.close_search();
        }
        if self.active_thread.as_ref().is_some_and(|open| self.concealed.conceals(&open.key())) {
            self.close_chat();
        }
    }

    /// Closes the menu that is open: that of the chat list, of a chat or of a message.
    fn close_menus(&mut self) {
        self.list_menu_open = false;
        self.thread_menu_open = None;
        self.expanded_msg_id = None;
    }

    fn close_search(&mut self) {
        self.search_open = false;
        self.search_query.clear();
        self.search_hits.clear();
        self.thread_items_changed();
    }

    fn request_threads_refresh(&mut self) -> Task<Message> {
        if self.ws_refreshes.start_threads() {
            self.load_threads(Message::WsThreadsLoaded)
        } else {
            Task::none()
        }
    }

    fn request_messages_refresh(&mut self, tref: ThreadRef) -> Task<Message> {
        if self.ws_refreshes.start_messages(&tref) {
            self.load_messages(tref, None, true)
        } else {
            Task::none()
        }
    }

    /// Total unread messages across visible (non-hidden) conversations.
    pub fn visible_unread_count(&self) -> usize {
        self.unread_count.get(self.thread_list_rev, || {
            self.threads.iter()
                .filter(|t| t.unread > 0)
                .filter(|t| !(self.settings.hide_official_accounts && t.is_official_account))
                .filter(|t| !self.settings.hidden_chats.contains(&t.key()))
                .map(|t| t.unread as usize)
                .sum()
        })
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
    pub(crate) fn sync_tray_badge(&self) {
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

    pub(crate) fn save_settings(&self) {
        if self.restoring_backup {
            return;
        }
        if self.backend.is_daemon_mode() {
            let b = self.backend.clone();
            let outbox = self.settings_outbox.clone();
            outbox.put(self.settings.clone());
            tokio::spawn(async move { outbox.send(&b).await });
        } else if let Err(err) = self.backend.save_desktop_settings(&self.settings) {
            tracing::warn!("Failed to persist settings: {err}");
        }
    }

    /// Takes over the settings the daemon has, unless a change made here is still on its way to it.
    /// A draft that is being typed is newer than what it knows.
    fn adopt_settings(&mut self, mut next: DesktopSettings) {
        if !self.settings_outbox.is_empty() {
            return;
        }
        if self.drafts_dirty {
            next.drafts = std::mem::take(&mut self.settings.drafts);
            next.draft_mentions = std::mem::take(&mut self.settings.draft_mentions);
        }
        self.settings = next;
        self.thread_items_changed();
    }

    pub(crate) fn flush_drafts_if_dirty(&mut self) {
        if self.drafts_dirty {
            self.drafts_dirty = false;
            self.save_settings();
        }
    }

    fn active_in_chat_search_matches(&self) -> Rc<Vec<usize>> {
        let Some(tref) = &self.active_thread else {
            return Default::default();
        };
        let key = tref.key();
        let msgs = self.messages_by_thread.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        self.chat_search.matches(
            self.chat_layout_rev,
            chat::thread_hash(&key),
            msgs,
            &self.in_chat_search_query,
        )
    }

    pub(crate) fn snap_to_active_search_match(&self, matches: &[usize]) -> Task<Message> {
        if matches.is_empty() {
            return Task::none();
        }
        let Some(tref) = &self.active_thread else {
            return Task::none();
        };
        let key = tref.key();
        let Some(msgs) = self.messages_by_thread.get(&key) else {
            return Task::none();
        };
        let cursor = self.in_chat_search_cursor.min(matches.len() - 1);
        let msg_idx = matches[cursor];
        let allow_albums = !self.multi_select_mode && !self.settings.hide_messages;
        let layout = self.chat_layout.layout(
            self.chat_layout_rev, chat::thread_hash(&key), msgs, allow_albums,
        );
        let row_idx = chat::display_row_for_message(&layout.display_items, msg_idx).unwrap_or(msg_idx);
        Task::effect(Effect::ScrollChatToRow(row_idx))
    }

    pub(crate) fn fetch_storage_breakdown_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        Task::perform(
            async move { b.storage_breakdown_async().await },
            Message::StorageBreakdownLoaded,
        )
    }

    pub(crate) fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), now_ms() + 4_000));
    }

    /// Says that something the user asked for didn't work. With the window closed, only a
    /// notification reaches them, which opens it on `chat` if that is what it was about.
    fn tell_failure(&mut self, what: String, chat: Option<&ThreadRef>) {
        if self.hidden_to_tray {
            let chat = chat.filter(|chat| !self.concealed.conceals(&chat.key())).cloned();
            self.backend.notify("Zalỏ", &what, chat);
        }
        self.show_toast(what);
    }

    /// The window was closed: ends its process once nothing needs it any more.
    fn leave_when_done(&mut self) -> Task<Message> {
        if !self.leaving || !self.hidden_to_tray || self.active_call.is_some() {
            return Task::none();
        }
        if !self.backend.work.is_empty() {
            let work = self.backend.work.clone();
            return Task::perform(async move { work.finished().await }, |()| Message::WorkFinished);
        }
        self.leaving = false;
        self.leave()
    }

    /// Ends the process of a closed window, and the rest of the app too if it isn't to stay in the
    /// tray.
    fn leave(&mut self) -> Task<Message> {
        if self.backend.is_daemon_mode() && self.settings.eco_tray_mode {
            self.exit_gui_process()
        } else {
            self.quit_app()
        }
    }

    /// Closes the window for good, and stops everything in it that can be heard.
    fn close_down(&mut self) -> Task<Message> {
        self.hidden_to_tray = true;
        self.window_focused = false;
        self.backend.voice_player.stop();
        self.backend.call_media.stop_call_media();
        self.cancel_voice_recording();
        self.backend.set_call_active(false);
        self.flush_drafts_if_dirty();
        Task::effect(Effect::HideToTray)
    }

    /// Exits only the GUI process in 2-process daemon mode (flushing drafts & lock state to the
    /// daemon first), leaving the headless tray daemon running at < 15 MB Commit Size.
    pub(crate) fn exit_gui_process(&mut self) -> Task<Message> {
        self.backend.announce_leaving();
        let closed = self.close_down();
        let b = self.backend.clone();
        let outbox = self.settings_outbox.clone();
        // Closed before the daemon said whether the app is locked: it knows better than we do.
        let lock_state = self.lock_settled.then_some(crate::backend::daemon_ipc::AppLockState {
            explicitly_locked: self.app_locked,
            ever_unlocked: !self.app_locked,
            last_activity_ms: self.last_activity_ms,
        });
        spawn_exit_watchdog(Duration::from_secs(5));
        let exit = Task::perform(
            async move {
                let _ = tokio::time::timeout(QUIT_WAITS_FOR_WORK, b.work.finished()).await;
                let _ = tokio::time::timeout(Duration::from_millis(1200), outbox.send(&b)).await;
                if let Some(lock_state) = lock_state {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        b.push_lock_state_async(lock_state),
                    )
                    .await;
                }
            },
            |_| Message::FinishQuit,
        );
        Task::batch([closed, exit])
    }

    /// Queries GitHub Releases. `auto` checks stay silent unless an update turns up.
    fn start_update_check(&mut self, auto: bool) -> Task<Message> {
        use crate::backend::updater::UpdateState;
        if matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Installing { .. }
        ) {
            return Task::none();
        }
        self.update_state = UpdateState::Checking;
        let client = self.backend.http_client();
        let portable = crate::backend::updater::is_portable_install();
        Task::perform(
            async move { crate::backend::updater::check_latest_release(&client, portable).await },
            move |res| Message::UpdateChecked { res, auto },
        )
    }

    /// Downloads, verifies and stages `info`'s asset so "Restart to update" can install it.
    fn start_update_download(
        &mut self,
        info: crate::backend::updater::ReleaseInfo,
        auto: bool,
    ) -> Task<Message> {
        use crate::backend::updater::{download_and_verify_release, stage_update, UpdateState};
        self.update_state = UpdateState::Downloading { version: info.version.clone() };
        let client = self.backend.http_client();
        Task::perform(
            async move {
                let res = match download_and_verify_release(&client, &info).await {
                    Ok((path, verified)) => {
                        let portable = info.is_portable;
                        tokio::task::spawn_blocking(move || stage_update(path, verified, portable))
                            .await
                            .map_err(|e| format!("Update staging failed: {e}"))
                    }
                    Err(err) => Err(err),
                };
                (info, res)
            },
            move |(info, res)| Message::UpdateDownloaded { info: Box::new(info), auto, res },
        )
    }

    /// Quits the app: closes the window, waits a moment for what is still being sent, and stops the
    /// daemon with the core and the tray icon, or in 1-process mode those of our own.
    pub(crate) fn quit_app(&mut self) -> Task<Message> {
        let closed = self.close_down();
        let b = self.backend.clone();
        let outbox = self.settings_outbox.clone();
        spawn_exit_watchdog(Duration::from_secs(8));
        let quit = Task::perform(
            async move {
                let _ = tokio::time::timeout(QUIT_WAITS_FOR_WORK, b.work.finished()).await;
                if b.is_daemon_mode() {
                    let _ = tokio::time::timeout(Duration::from_millis(1200), outbox.send(&b)).await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), b.quit_daemon_async())
                        .await;
                }
            },
            |_| Message::FinishQuit,
        );
        Task::batch([closed, quit])
    }

    pub(crate) fn fetch_status_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<SessionStatus>(&s, "GET", "/api/status", None).await },
            Message::StatusLoaded,
        )
    }

    pub(crate) fn fetch_threads_task(&self) -> Task<Message> {
        self.load_threads(Message::ThreadsLoaded)
    }

    fn load_threads(&self, loaded: fn(Result<Vec<ThreadSummary>, String>) -> Message) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<Vec<ThreadSummary>>(&s, "GET", "/api/threads", None).await },
            loaded,
        )
    }

    /// Drops a chat's unread badge in the list right away, as Android does when it marks a chat read.
    /// The core only answers a read with a `read` event, never a fresh thread list.
    pub(crate) fn clear_unread_locally(&mut self, kind: &str, id: &str) {
        let unread = self.thread_mut(kind, id).map_or(0, |chat| std::mem::take(&mut chat.unread));
        if unread != 0 {
            self.thread_items_changed();
        }
    }

    /// Marks a chat read on the core (which sends Zalo the "seen" receipt), then reloads the list.
    /// The reload runs after the read, so it can't land with the old count.
    pub(crate) fn mark_read_task(&self, tref: ThreadRef) -> Task<Message> {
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

    /// Whether the user has the chat screen in front of them.
    fn chat_in_view(&self) -> bool {
        self.window_focused && !self.settings_open && !self.app_locked
    }

    /// Tells the backend which chat is being read, whenever that changes: nobody has to be notified
    /// of what arrives there.
    fn report_viewing(&mut self) {
        let viewing = self.active_thread.clone().filter(|_| self.chat_in_view());
        if viewing != self.reported_viewing {
            self.backend.set_viewing(viewing.as_ref());
            self.reported_viewing = viewing;
        }
    }

    /// Marks the open chat read when the user can actually see it, clearing its badge at once.
    /// Not while a saved session is still reconnecting: Zalo can't be sent the "seen" receipt then,
    /// and marking it read would drop that receipt for good (Android waits the same way).
    pub(crate) fn mark_open_chat_read(&mut self) -> Option<Task<Message>> {
        let tref = self.active_thread.clone()?;
        if !self.chat_in_view() || self.status.connecting_with_saved_session() {
            return None;
        }
        self.clear_unread_locally(&tref.kind, &tref.id);
        Some(self.mark_read_task(tref))
    }

    /// When the open chat comes back into view (window focused, Settings closed, app unlocked),
    /// reads what arrived in it while it was out of sight.
    pub(crate) fn read_open_chat_if_unread(&mut self) -> Task<Message> {
        let open = self.active_thread.as_ref().and_then(|open| self.thread(&open.kind, &open.id));
        if open.is_some_and(|chat| chat.unread > 0) {
            self.mark_open_chat_read().unwrap_or_else(Task::none)
        } else {
            Task::none()
        }
    }

    /// Nothing of the window can be seen: hidden to the tray, or minimized (winit reports 0×0 then).
    pub(crate) fn window_hidden(&self) -> bool {
        self.hidden_to_tray || self.window_width < 1.0 || self.window_height < 1.0
    }

    /// How often `Tick` fires, if at all. A tick only runs `housekeeping` and redraws clocks;
    /// animations (spinners, waves, springs) are driven by GPUI per frame and need no tick.
    /// - a clock on screen (toast countdown, typing indicator, recording or call timer): every second;
    /// - app lock armed: every 5 s, to lock on time;
    /// - otherwise every 30 s, so "5m ago" and "Yesterday" stay current;
    /// - never while the window is hidden. Showing it again catches up (`housekeeping`).
    pub(crate) fn tick_interval(&self) -> Option<Duration> {
        if self.window_hidden() {
            return None;
        }
        let now = now_ms();
        let typing = self.typing_by_thread.values().any(|(_, ts)| now - ts < 6_000);
        let call_clock = self.active_call.as_ref().is_some_and(|c| c.is_connected() || c.rings_here());
        let voice_active = {
            let snap = self.backend.voice_player.snapshot();
            snap.playing || snap.loading
        };
        if self.toast.is_some() || typing || self.recording_voice_for.is_some() || call_clock || voice_active {
            return Some(Duration::from_secs(1));
        }
        if self.watching_history_sync() {
            return Some(HISTORY_SYNC_CHECK);
        }
        if self.app_lock_armed() && !self.app_locked {
            return Some(Duration::from_secs(5));
        }
        Some(Duration::from_secs(30))
    }

    /// Windows Hello is turned on for the app lock and works here (or hasn't been checked yet).
    pub(crate) fn hello_usable(&self) -> bool {
        self.settings.app_lock_windows_hello
            && !matches!(
                self.hello_availability,
                Some(HelloAvailability::NotSetUp | HelloAvailability::Unsupported)
            )
    }

    /// The app lock is on and something can open it now: the app PIN or Windows Hello. With neither
    /// (Hello turned on but gone from this PC, and no PIN), the app doesn't lock, so nobody is shut out.
    pub(crate) fn app_lock_armed(&self) -> bool {
        self.settings.app_lock_enabled && (!self.settings.app_lock_pin_hash.is_empty() || self.hello_usable())
    }

    /// Windows Hello should prompt now: it does so by itself once per lock, when the window is in front.
    pub(crate) fn should_offer_hello(&self) -> bool {
        self.app_locked
            && self.lock_settled
            && self.hello_usable()
            && self.hello_availability == Some(HelloAvailability::Available)
            && !self.hello_prompted
            && !self.hello_in_progress
            && self.window_focused
    }

    /// Locked with Windows Hello alone on a PC where it's gone: don't keep the user out.
    fn open_if_nothing_unlocks(&mut self) {
        if self.app_locked && self.lock_settled && !self.app_lock_armed() {
            self.app_locked = false;
            self.show_toast(
                "Windows Hello isn't available, so Zalỏ opened unlocked. Set an app PIN in Settings → Privacy.",
            );
        }
    }

    /// Locks the app. With `offer_hello`, Windows Hello prompts by itself once the window is in front.
    pub(crate) fn lock_app(&mut self, offer_hello: bool) {
        self.app_locked = true;
        self.pin_input.clear();
        self.pin_error = None;
        self.hello_prompted = !offer_hello;
    }

    fn unlock_app(&mut self) -> Task<Message> {
        self.app_locked = false;
        self.lock_settled = true;
        self.pin_input.clear();
        self.pin_error = None;
        self.last_activity_ms = now_ms();
        self.read_open_chat_if_unread()
    }

    /// Asks Windows (off the UI thread) whether Windows Hello can be used here.
    pub(crate) fn check_windows_hello_task(&self) -> Task<Message> {
        Task::perform(
            async {
                tokio::task::spawn_blocking(crate::backend::windows_hello::availability)
                    .await
                    .unwrap_or(HelloAvailability::Unsupported)
            },
            Message::HelloAvailabilityChecked,
        )
    }

    /// The timed chores besides animation: expire the toast, flush drafts, and lock the app after the idle timeout.
    pub(crate) fn housekeeping(&mut self) {
        self.flush_drafts_if_dirty();
        let now = now_ms();
        if self.toast.as_ref().is_some_and(|(_, exp)| now >= *exp) {
            self.toast = None;
        }
        // Nobody has to touch anything to talk.
        if self.active_call.as_ref().is_some_and(ActiveCall::is_connected) {
            self.last_activity_ms = now;
        }
        if self.app_lock_armed() && !self.app_locked {
            let idle_secs = ((now - self.last_activity_ms).max(0) / 1000) as u64;
            if idle_secs >= self.settings.app_lock_timeout_secs {
                self.lock_app(true);
            }
        }
    }

    /// Hidden to the tray: drop every rebuildable UI buffer (decoded pictures, raster SVGs, QR
    /// cache, inactive chats, list state), compact process heaps so Windows decommits freed pages
    /// from Commit Size, and trim the working set.
    pub(crate) fn release_memory_for_tray(&mut self) -> Task<Message> {
        self.backend.voice_player.stop();
        // Drop RAM copies in MediaCache (disk cache stays intact for fast reopen).
        self.backend.media_cache.clear_memory();
        // Drop all decoded CPU-side BGRA picture buffers and pending GPU releases; visible avatars
        // and photos reload from local disk cache in a few milliseconds when the window returns.
        self.pictures.clear();
        self.pictures.forget_textures();
        self.image_inflight.clear();
        self.image_inflight.shrink_to_fit();
        self.image_failed.clear();
        crate::ui::icons::clear_raster_svg_cache();
        crate::ui::login::clear_qr_cache();

        // Drop inactive chats and transient UI caches, then shrink backing heap allocations.
        let keep = self.active_thread.as_ref().map(ThreadRef::key);
        self.messages_changed();
        self.messages_by_thread.retain(|k, _| keep.as_ref() == Some(k));
        self.messages_by_thread.shrink_to_fit();
        self.thread_info.retain(|k, _| keep.as_ref() == Some(k));
        self.thread_info.shrink_to_fit();
        self.search_hits.clear();
        self.thread_items_changed();
        self.search_hits.shrink_to_fit();
        self.sticker_results.clear();
        self.sticker_results.shrink_to_fit();
        self.debug_log_text.clear();
        self.debug_log_text.shrink_to_fit();
        self.lightbox_gallery.clear();
        self.lightbox_gallery.shrink_to_fit();
        self.lightbox_index = 0;
        self.lightbox_zoom = 1.0;
        self.last_modal = None;
        self.last_open_thread = None;
        self.chat_list.reset(0);
        self.chat_list_rows.set((usize::MAX, 0, 0));

        // Give the window teardown a moment to finish, then compact heaps (decommit) and trim.
        Task::perform(
            async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                trim_working_set();
            },
            |_| Message::Noop,
        )
    }

    /// Fetches the pictures of the chat list and the open chat that weren't loaded so far: those of
    /// what arrived while the window was hidden, or that data saver held back.
    pub(crate) fn reload_images_on_screen(&mut self) -> Task<Message> {
        let mut urls: Vec<String> = Vec::new();
        urls.extend(self.status.own_avatar.clone());
        urls.extend(self.threads.iter().map(|t| t.avatar.clone()));
        if !self.settings.data_saver {
            if let Some(msgs) = self.active_thread.as_ref().and_then(|a| self.messages_by_thread.get(&a.key())) {
                urls.extend(
                    msgs.iter()
                        .filter_map(ChatMessage::picture_url)
                        .map(str::to_string),
                );
            }
        }
        let mut tasks: Vec<Task<Message>> = urls.iter().filter_map(|u| self.preload_image(u)).collect();
        if let Some(ActiveModal::Lightbox { url, .. }) = &self.active_modal {
            let url = url.clone();
            tasks.extend(self.queue_picture_fetch(&url, pictures::VIEWER_MAX_SIDE));
        }
        Task::batch(tasks)
    }

    /// Shows the window again after the tray, catching up on what happened while it was hidden.
    pub(crate) fn show_window_from_tray(&mut self) -> Task<Message> {
        let was_hidden = std::mem::take(&mut self.hidden_to_tray);
        if self.app_locked {
            // Coming back to a locked app: offer Windows Hello again.
            self.hello_prompted = false;
        }
        self.housekeeping();
        let mut tasks = vec![Task::effect(Effect::ShowWindow)];
        if was_hidden {
            tasks.push(self.reload_images_on_screen());
        }
        Task::batch(tasks)
    }

    pub(crate) fn fetch_friends_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<Vec<Person>>(&s, "GET", "/api/friends", None).await },
            Message::FriendsLoaded,
        )
    }

    pub(crate) fn fetch_friend_requests_task(&self) -> Task<Message> {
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

    pub(crate) fn fetch_labels_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<LabelList>(&s, "GET", "/api/labels", None).await },
            Message::LabelsLoaded,
        )
    }

    fn set_labels(&mut self, labels: Vec<ChatLabel>) {
        self.labels = labels;
        // A filter by a label that is gone would hide every chat with no chip left to turn it off.
        if self.active_label_id.is_some_and(|id| !self.labels.iter().any(|l| l.id == id)) {
            self.active_label_id = None;
        }
        self.thread_items_changed();
    }

    /// Puts `thread` into or out of a label on Zalo. The whole list is saved at once, so the change
    /// is made to the list as it is there now, not to the copy shown here.
    fn save_thread_label_task(&self, label_id: i64, thread: ThreadRef, on: bool) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let lock = self.labels_save_lock.clone();
        Task::perform(
            async move {
                let _guard = lock.lock().await;
                let mut list: LabelList = b.request_json(&s, "GET", "/api/labels", None).await?;
                list.labels
                    .iter_mut()
                    .find(|l| l.id == label_id)
                    .ok_or("This label no longer exists.")?
                    .set_thread(&thread, on);
                b.request_json(&s, "PUT", "/api/labels", Some(json!(list))).await
            },
            Message::LabelsSaved,
        )
    }

    /// Puts a pinned note on a group's board. `typed`: the text came from the note field, which
    /// gets it back if this fails.
    fn pin_group_note_task(&self, group_id: String, text: String, typed: bool) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                let path = format!("/api/groups/{group_id}/notes");
                let body = json!({ "title": text, "pin": true });
                let res = b.request_empty(&s, "POST", &path, Some(body)).await;
                (group_id, typed.then_some(text), res)
            },
            |(group_id, typed, res)| Message::GroupNotePinned { group_id, typed, res },
        )
    }

    fn fetch_history_sync_task(&self) -> Task<Message> {
        self.history_sync_request("GET", "/api/history-sync/status")
    }

    fn history_sync_request(&self, method: &'static str, path: &'static str) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<HistorySyncStatus>(&s, method, path, None).await },
            Message::HistorySyncLoaded,
        )
    }

    fn watching_history_sync(&self) -> bool {
        self.history_sync.is_running() && matches!(self.active_modal, Some(ActiveModal::HistorySync))
    }

    /// Asks now and then how far a sync on screen is, so the dialog can't stay behind when an event
    /// got lost. The answer brings the log up to date too.
    fn check_history_sync(&mut self) -> Task<Message> {
        let now = now_ms();
        if !self.watching_history_sync()
            || now - self.history_sync_checked_ms < HISTORY_SYNC_CHECK.as_millis() as i64
        {
            return Task::none();
        }
        self.history_sync_checked_ms = now;
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json(&s, "GET", "/api/history-sync/status", None).await },
            |res| res.map_or(Message::Noop, |status| Message::HistorySyncLoaded(Ok(status))),
        )
    }

    fn set_history_sync(&mut self, mut next: HistorySyncStatus) {
        // Only a status request returns the log; events and the start/cancel replies leave it out.
        if next.log.is_empty() && next.state != "idle" {
            next.log = std::mem::take(&mut self.history_sync.log);
        }
        // Imported messages are older ones, so chats that had reached their beginning may go on.
        if next.counts.as_ref().is_some_and(|c| c.imported > 0) {
            self.no_more_history_threads.clear();
        }
        self.history_sync = next;
    }

    /// Takes a new session status. A session that ended, or that belongs to another account now,
    /// takes its chats with it; one that just came up (or `reload`) loads the account's data.
    fn apply_status(&mut self, status: SessionStatus, reload: bool) -> Task<Message> {
        let (just_logged_in, mut tasks) = self.set_status(status);
        if just_logged_in || (reload && self.status.is_logged_in()) {
            tasks.push(self.fetch_threads_task());
            tasks.push(self.fetch_account_task());
        }
        Task::batch(tasks)
    }

    /// The part of [`Self::apply_status`] that needs no more of the account than its status. Also
    /// returns whether the session just came up.
    fn set_status(&mut self, status: SessionStatus) -> (bool, Vec<Task<Message>>) {
        self.core_error = None;
        let was_logged_in = self.status.is_logged_in();
        let other_account = matches!(
            (&self.status.own_id, &status.own_id),
            (Some(old), Some(new)) if old != new
        );
        if status.state == "logged_out" || other_account {
            self.clear_account_data();
        }
        self.status = status;
        let mut tasks = Vec::new();
        if let Some(url) = self.status.own_avatar.clone() {
            tasks.extend(self.queue_image_fetch(&url));
        }
        let just_logged_in = self.status.is_logged_in() && (other_account || !was_logged_in);
        if just_logged_in {
            // A chat opened while the saved session reconnected wasn't marked read yet.
            tasks.extend(self.mark_open_chat_read());
        }
        (just_logged_in, tasks)
    }

    /// Drops the account shown here, for a core that has its own.
    fn leave_session(&mut self) {
        self.clear_account_data();
        self.status = SessionStatus { state: "starting".to_string(), ..Default::default() };
        self.core_starting_since = now_ms();
        self.core_error = None;
    }

    /// Uses the core at `server` from now on, and asks it where its session stands.
    fn use_server(&mut self, server: ServerSettings) -> Task<Message> {
        self.server_form = None;
        if server != self.settings.server {
            self.leave_session();
            self.settings.server = server.clone();
            self.save_settings();
        }
        let b = self.backend.clone();
        let outbox = self.settings_outbox.clone();
        Task::perform(
            async move {
                // The daemon passes requests on to the server in the settings it has.
                outbox.send(&b).await;
                let res = b.request_json::<SessionStatus>(&server, "GET", "/api/status", None).await;
                (server, res)
            },
            |(server, res)| Message::ServerAnswered { server, res },
        )
    }

    fn server_form_mut(&mut self) -> &mut ServerSettings {
        let saved = &self.settings.server;
        self.server_form.get_or_insert_with(|| ServerSettings { on_device: false, ..saved.clone() })
    }

    pub(super) fn set_relay_status(&mut self, status: RelayStatusDto) {
        self.relay_host_input = status.host.clone();
        self.relay_port_input = status.port.to_string();
        self.relay_custom_url_input = status.custom_url.clone().unwrap_or_default();
        self.relay_status = Some(status);
    }

    /// What the app needs of an account besides its chat list.
    fn fetch_account_task(&self) -> Task<Message> {
        Task::batch([
            self.fetch_friends_task(),
            self.fetch_friend_requests_task(),
            self.fetch_labels_task(),
            self.fetch_core_prefs_task(),
        ])
    }

    /// Drops everything in memory that belongs to the account, so nothing of it is left on screen
    /// (or gets sent) once another one signs in.
    fn clear_account_data(&mut self) {
        self.flush_drafts_if_dirty();
        self.cancel_voice_recording();
        self.backend.voice_player.stop();
        self.active_thread = None;
        self.threads.clear();
        self.concealed_threads.clear();
        self.unlocked_chat = None;
        self.hidden_pin_input.clear();
        self.hidden_pin_error = None;
        self.messages_by_thread.clear();
        self.chats_not_loaded.clear();
        self.ws_refreshes = WsRefreshes::default();
        self.loading_older_threads.clear();
        self.no_more_history_threads.clear();
        self.polls.clear();
        self.poll_new_option.clear();
        self.poll_votes.clear();
        self.typing_by_thread.clear();
        self.upload_progress_by_thread.clear();
        self.thread_info.clear();
        self.translations.clear();
        self.peeked_msg_ids.clear();

        self.labels.clear();
        self.active_label_id = None;
        self.filter = ThreadFilter::All;
        self.hidden_expanded = false;
        self.requests_expanded = false;
        self.search_open = false;
        self.search_query.clear();
        self.search_hits.clear();
        self.thread_menu_open = None;
        self.list_menu_open = false;

        self.composer_text.clear();
        self.composer_panel = ComposerPanel::None;
        self.reply_to = None;
        self.expanded_msg_id = None;
        self.multi_select_mode = false;
        self.selected_msg_ids.clear();
        self.in_chat_search_open = false;
        self.in_chat_search_query.clear();
        self.in_chat_search_cursor = 0;
        self.chat_scrolled_up = false;
        self.chat_unread_below = 0;
        self.chat_info_open = false;
        self.group_rename_input.clear();
        self.group_note_input.clear();
        self.alias_input.clear();

        self.active_modal = None;
        self.last_modal = None;
        self.last_open_thread = None;
        self.friends.clear();
        self.friend_requests.clear();
        self.sent_requests.clear();
        self.phone_query.clear();
        self.found_user = None;
        self.new_group_name.clear();
        self.new_group_members.clear();
        self.add_group_member_targets.clear();
        self.join_link_input.clear();
        self.join_link_error = None;
        self.forward_targets.clear();
        self.lightbox_gallery.clear();
        self.lightbox_index = 0;
        self.history_sync = HistorySyncStatus::default();
        self.messages_changed();
        self.thread_items_changed();
    }

    pub(crate) fn fetch_core_prefs_task(&self) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<CorePrefs>(&s, "GET", "/api/prefs", None).await },
            Message::CorePrefsLoaded,
        )
    }

    pub(crate) fn fetch_messages_task(&self, tref: ThreadRef, before: Option<i64>) -> Task<Message> {
        self.load_messages(tref, before, false)
    }

    fn load_messages(&self, tref: ThreadRef, before: Option<i64>, ws: bool) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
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
            move |res| {
                if ws {
                    Message::WsMessagesLoaded(tref, res)
                } else {
                    Message::MessagesLoaded {
                        key: tref.key(),
                        prepend: before.is_some(),
                        requested_before: before,
                        res,
                    }
                }
            },
        )
    }

    pub(crate) fn fetch_thread_info_task(&self, tref: ThreadRef) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let key = tref.key();
        Task::perform(
            async move {
                let mut reply = ThreadInfoReply::default();
                if let Ok(val) = b
                    .request_json::<Value>(
                        &s,
                        "GET",
                        &format!("/api/threads/{}/{}/info", tref.kind, tref.id),
                        None,
                    )
                    .await
                {
                    let mut info = ThreadInfoState::default();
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
                    if let Some(arr) = val.get("commonGroups").and_then(Value::as_array) {
                        for item in arr {
                            if let Ok(ts) = serde_json::from_value::<ThreadSummary>(item.clone()) {
                                info.common_groups.push(ts);
                            }
                        }
                    }
                    info.own_role = val.get("ownRole").and_then(Value::as_str).and_then(GroupRole::parse);
                    if let Some(settings) = val.get("settings") {
                        info.locks = GroupLocks::from_settings(settings);
                    }
                    reply.info = Some(info);
                }
                if tref.kind == "group" {
                    reply.group_link = b
                        .request_json::<GroupLinkInfo>(
                            &s,
                            "GET",
                            &format!("/api/groups/{}/link", tref.id),
                            None,
                        )
                        .await
                        .ok();
                    if let Ok(board) = b
                        .request_json::<Value>(
                            &s,
                            "GET",
                            &format!("/api/groups/{}/board", tref.id),
                            None,
                        )
                        .await
                    {
                        let items = board.get("items").or_else(|| board.get("notes"));
                        reply.board_notes = items.and_then(Value::as_array).map(|items| {
                            items.iter().filter_map(|it| BoardNoteItem::deserialize(it).ok()).collect()
                        });
                    }
                }
                reply
            },
            move |res| Message::ThreadInfoLoaded { key, res },
        )
    }

    /// Fetches a picture for drawing in the app (avatars, chat photos, stickers).
    pub(crate) fn queue_image_fetch(&mut self, url: &str) -> Option<Task<Message>> {
        self.queue_picture_fetch(url, pictures::MAX_SIDE)
    }

    /// Fetches a picture before it's drawn. One that was dropped to save memory comes back when it
    /// is drawn: bringing them all back at once would only drop them again.
    fn preload_image(&mut self, url: &str) -> Option<Task<Message>> {
        if self.pictures.known(url) {
            return None;
        }
        self.queue_image_fetch(url)
    }

    /// Whether `path` is a picture the user picked: a wallpaper or a sticker of their own. No other
    /// file on this computer is loaded, whatever a message names.
    fn is_picked_picture(&self, path: &str) -> bool {
        let s = &self.settings;
        s.wallpaper_path.as_deref() == Some(path)
            || s.per_chat_wallpapers.values().any(|p| p == path)
            || s.my_sticker_paths.iter().any(|p| p == path)
    }

    /// Fetches a picture and decodes it off the UI thread, scaled to fit `max_side` pixels.
    pub(crate) fn queue_picture_fetch(&mut self, url: &str, max_side: u32) -> Option<Task<Message>> {
        let is_file = self.is_picked_picture(url);
        // Nothing is drawn while hidden to the tray; `reload_images_on_screen` fetches on return.
        if self.hidden_to_tray
            || url.is_empty()
            || !(is_file || url.starts_with("http://") || url.starts_with("https://"))
            || !self.pictures.needs_fetch(url, max_side)
            || !self.image_inflight.insert(url.to_string())
        {
            return None;
        }
        Some(self.load_picture(url.to_string(), url.to_string(), max_side))
    }

    /// Loads the picture known as `url` from `link`: a file the user picked, or a download.
    fn load_picture(&self, url: String, link: String, max_side: u32) -> Task<Message> {
        let is_file = self.is_picked_picture(&link);
        let cache = self.backend.media_cache.clone();
        let from = link.clone();
        let picture = async move {
            let bytes = if is_file {
                tokio::fs::read(&from).await.map_err(|e| e.to_string())?.into()
            } else {
                cache.fetch_bytes(&from).await?
            };
            let decoding = tokio::task::spawn_blocking(move || {
                let picture = pictures::decode(&bytes, max_side);
                if picture.is_none() && !is_file {
                    cache.forget(&from);
                }
                picture.ok_or_else(|| "Not a picture".to_string())
            });
            decoding.await.unwrap_or_else(|e| Err(e.to_string()))
        };
        Task::perform(picture, move |picture| Message::ImageLoaded { url, link, max_side, picture })
    }

    /// Another link to the picture at `url`, if a message has one.
    fn other_picture_url(&self, url: &str) -> Option<String> {
        self.messages_by_thread
            .values()
            .flatten()
            .filter_map(|msg| msg.attachment.as_ref().or(msg.recalled_attachment.as_ref()))
            .find_map(|att| att.other_picture_url(url))
            .map(str::to_string)
    }

    /// The picture at `url` as it was sent, or else its preview.
    pub(super) fn fetch_photo_file(
        &self,
        url: String,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, String>> {
        let cache = self.backend.media_cache.clone();
        let other = self.other_picture_url(&url);
        async move {
            let bytes = match (cache.fetch_bytes(&url).await, other) {
                (Err(_), Some(other)) => cache.fetch_bytes(&other).await,
                (result, _) => result,
            };
            bytes.map(|bytes| bytes.to_vec())
        }
    }

    /// Tells the sound engine which microphone and speaker to use.
    fn set_audio_devices(&self) {
        let media = &self.backend.call_media;
        media.set_preferred_input_device(self.settings.input_device.clone());
        media.set_preferred_output_device(self.settings.output_device.clone());
    }

    /// Keeps the choice of a microphone or speaker. A call that is on goes on with it.
    fn audio_device_chosen(&self) -> Task<Message> {
        self.save_settings();
        if let Some(call) = self.active_call.as_ref().filter(|call| call.state == "connected") {
            if self.backend.call_media.is_active() {
                self.start_native_call_media(call);
            }
        }
        Task::none()
    }

    /// Starts the sound of a connected call, or starts it over on other devices. The buttons say
    /// what the other side gets to hear and see, so the engine is set by them.
    pub(crate) fn start_native_call_media(&self, call: &ActiveCall) {
        self.set_audio_devices();
        let media = &self.backend.call_media;
        media.set_muted(self.call_muted);
        media.set_camera_on(self.call_camera_on);
        media.set_record_beep(self.settings.call_recording_beep);
        let record_peer = if self.settings.call_recording_enabled {
            Some((call.call_id.as_str(), call.caller_name.as_str()))
        } else {
            None
        };
        if let Err(err) = self.backend.start_call_media_for(
            &self.settings.server,
            call.video,
            record_peer,
        ) {
            tracing::warn!("Call media start failed: {err}");
        } else {
            self.backend.set_call_active(true);
        }
    }

    fn upsert_chat_message(&mut self, mut msg: ChatMessage, tasks: &mut Vec<Task<Message>>) {
        normalize_own_message(&mut msg, self.status.own_id.as_deref());
        if !self.settings.data_saver {
            if let Some(u) = msg.picture_url() {
                if let Some(t) = self.preload_image(u) {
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
        let key = msg.thread_key();
        if msg.is_self && msg.thread_kind == "user" {
            self.note_written_in([key.clone()]);
        }
        let counts_as_unread = !msg.is_self
            && self.chat_scrolled_up
            && self.active_thread.as_ref().is_some_and(|a| {
                msg.thread_kind == a.kind && msg.thread_id == a.id
            })
            && !self
                .messages_by_thread
                .get(&key)
                .is_some_and(|l| l.iter().any(|m| m.id == msg.id));
        if counts_as_unread {
            self.chat_unread_below += 1;
        }
        self.messages_changed();
        let list = self.messages_by_thread.entry(key.clone()).or_default();
        // If this is a real echo of our own message, replace any matching optimistic `pending-*`
        // placeholder so there is never a duplicate bubble. It has only just arrived, so its time
        // says nothing: this PC's clock, which dated the placeholder, may be off.
        if msg.is_self && !msg.id.starts_with("pending-") {
            if let Some(pending) = reconcile_pending_placeholder(list, &msg, false) {
                self.sent_message_has_id(&pending, &msg.id);
            }
        }
        let list = self.messages_by_thread.entry(key).or_default();
        if let Some(existing) = list.iter_mut().find(|m| m.id == msg.id) {
            let ts_changed = existing.ts != msg.ts;
            *existing = msg;
            if ts_changed {
                list.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
            }
        } else {
            let out_of_order = list
                .last()
                .is_some_and(|last| (msg.ts, msg.id.as_str()) < (last.ts, last.id.as_str()));
            list.push(msg);
            if out_of_order {
                list.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
            }
        }
    }

    /// Takes messages that changed (a reaction, a recall, a receipt): wherever they are shown, their
    /// new version is. One that isn't loaded stays that way; put into the list, it would stand there
    /// without the messages around it, and older history would be taken to start at it.
    fn update_chat_messages(&mut self, changed: impl Iterator<Item = ChatMessage>) -> Task<Message> {
        let mut tasks = Vec::new();
        for msg in changed {
            let own_id = self.status.own_id.clone();
            let last_in = self
                .thread_mut(&msg.thread_kind, &msg.thread_id)
                .filter(|chat| chat.last_message.as_ref().is_some_and(|m| m.id == msg.id));
            if let Some(thread) = last_in {
                let mut msg = msg.clone();
                normalize_own_message(&mut msg, own_id.as_deref());
                thread.last_message = Some(msg);
                self.thread_items_changed();
            }
            let loaded = self
                .messages_by_thread
                .get(&msg.thread_key())
                .is_some_and(|list| list.iter().any(|m| m.id == msg.id));
            if loaded {
                self.upsert_chat_message(msg, &mut tasks);
            }
        }
        Task::batch(tasks)
    }

    fn ingest_message_event(
        &mut self,
        payload: &Value,
        tasks: &mut Vec<Task<Message>>,
        open_chat_received_incoming: &mut bool,
        need_threads_refresh: &mut bool,
    ) {
        let Some(msg_val) = payload.get("message") else {
            *need_threads_refresh = true;
            return;
        };
        let Ok(msg) = serde_json::from_value::<ChatMessage>(msg_val.clone()) else {
            *need_threads_refresh = true;
            return;
        };
        let is_self = msg.is_self;
        let in_open_chat = !is_self
            && self.active_thread.as_ref().is_some_and(|a| {
                msg.thread_kind == a.kind && msg.thread_id == a.id
            });
        if !self.window_focused && !self.hidden_to_tray && self.wants_attention(payload, &msg) {
            if let Some(hwnd) = self.hwnd {
                crate::backend::tray::flash_window_taskbar(hwnd);
            }
        }
        self.upsert_chat_message(msg, tasks);
        if in_open_chat {
            *open_chat_received_incoming = true;
        } else {
            *need_threads_refresh = true;
        }
    }

    /// Whether `msg`, which came with the event `payload`, is one the user wants to be told about:
    /// not in a chat that is muted or that they hid.
    pub(super) fn wants_attention(&self, payload: &Value, msg: &ChatMessage) -> bool {
        let of_official_account = || {
            self.threads
                .iter()
                .any(|t| t.kind == msg.thread_kind && t.id == msg.thread_id && t.is_official_account)
        };
        self.settings.notifications_enabled
            && !msg.is_self
            && payload.get("notify").and_then(Value::as_bool).unwrap_or(false)
            && !self.settings.hidden_chats.contains(&msg.thread_key())
            && !(self.settings.hide_official_accounts && of_official_account())
    }

    fn clear_active_call(&mut self) -> Task<Message> {
        self.backend.call_media.stop_call_media();
        self.backend.set_call_active(false);
        self.active_call = None;
        self.calling = None;
        self.call_muted = false;
        self.call_camera_on = false;
        self.call_video_frame = None;
        self.leave_when_done()
    }

    /// A call comes in.
    fn call_rings(&mut self, call: IncomingCall) {
        if call.group {
            self.show_toast(format!("{}. Answer it in the Zalo app.", call.announcement()));
            return;
        }
        match &self.active_call {
            // Zalo may say it again while the call is being answered.
            Some(shown) if shown.call_id == call.call_id => {}
            // There can be one call at a time, so this one is only announced.
            Some(shown) if !shown.rings_here() => self.show_toast(format!("{}.", call.announcement())),
            _ => self.active_call = Some(ActiveCall::ringing_here(call)),
        }
    }

    /// Whether this window placed or answered `call`. The phone shares the session through the
    /// relay, and a call it placed or answered is its own: taking the sound of it here would cut
    /// the phone off.
    fn is_our_call(&self, call: &ActiveCall) -> bool {
        match &self.active_call {
            Some(shown) if shown.call_id == call.call_id => !shown.rings_here(),
            _ => call.outgoing && self.calling.as_ref() == Some(&call.caller_id),
        }
    }

    /// The core says that a call is being placed, rings at the other side or is connected.
    fn call_goes_on(&mut self, call: ActiveCall) -> Task<Message> {
        if self.is_our_call(&call) {
            return self.track_call(call);
        }
        match &self.active_call {
            // Another call rings while the phone is in this one.
            Some(shown) if shown.rings_here() && shown.call_id != call.call_id => Task::none(),
            // Answered on the phone, or ours is over: there is one call at a time.
            Some(_) => self.clear_active_call(),
            None => Task::none(),
        }
    }

    /// Shows where our call is now. Once it is connected its sound starts.
    fn track_call(&mut self, mut call: ActiveCall) -> Task<Message> {
        let before = self.active_call.as_ref().filter(|shown| shown.call_id == call.call_id);
        if before.is_some_and(|before| before.is_connected() && !call.is_connected()) {
            // A reply that was overtaken by the news that they picked up.
            return Task::none();
        }
        (call.peer_muted, call.peer_camera_on) = match before {
            Some(before) => (before.peer_muted, before.peer_camera_on),
            // In a video call their camera is on until they say otherwise.
            None => (false, call.video),
        };
        let start_media = call.is_connected() && !self.backend.call_media.is_active();
        self.active_call = Some(call.clone());
        if !start_media {
            return Task::none();
        }
        self.start_native_call_media(&call);
        // The core starts out thinking that we can be heard but not seen.
        let mut tasks = Vec::new();
        if self.call_camera_on {
            tasks.push(self.tell_call_task("camera", json!({ "on": true })));
        }
        if self.call_muted {
            tasks.push(self.tell_call_task("mute", json!({ "muted": true })));
        }
        Task::batch(tasks)
    }

    /// Tells the core, and through it the other side, about our microphone or camera.
    fn tell_call_task(&self, what: &'static str, body: Value) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                let _ = b.request_empty(&s, "POST", &format!("/api/calls/{what}"), Some(body)).await;
            },
            |_| Message::Noop,
        )
    }

    fn set_call_camera(&mut self, on: bool) -> Task<Message> {
        self.call_camera_on = on;
        self.backend.call_media.set_camera_on(on);
        self.tell_call_task("camera", json!({ "on": on }))
    }

    /// Asks the core how our call `call_id` stands, where its events may have been missed.
    fn check_call_task(&self, call_id: String) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_json::<ActiveCall>(&s, "GET", "/api/calls/current", None).await },
            move |res| Message::CallChecked { call_id: call_id.clone(), res },
        )
    }

    /// Declines or hangs up. A call the core doesn't have any more is just as over.
    fn end_call_task(&self, route: String) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move { b.request_empty(&s, "POST", &route, None).await },
            |res| match res {
                Err(err) if !is_not_found(&err) => Message::ActionResult(Err(err)),
                _ => Message::Noop,
            },
        )
    }

    pub(crate) fn handle_zalo_raw(&mut self, raw: &str) -> Task<Message> {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            return Task::none();
        };
        let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "status" => match val.get("status").map(SessionStatus::deserialize) {
                Some(Ok(status)) => self.apply_status(status, false),
                _ => Task::none(),
            },
            "message" => {
                let mut tasks = Vec::new();
                let mut open_chat_incoming = false;
                let mut need_threads = false;
                self.ingest_message_event(&val, &mut tasks, &mut open_chat_incoming, &mut need_threads);
                if open_chat_incoming {
                    if let Some(read) = self.mark_open_chat_read() {
                        tasks.push(read);
                    } else {
                        need_threads = true;
                    }
                }
                if need_threads {
                    tasks.push(self.request_threads_refresh());
                }
                Task::batch(tasks)
            }
            "messages" => {
                let mut tasks = Vec::new();
                let mut open_chat_incoming = false;
                let mut need_threads = false;
                if let Some(items) = val
                    .get("events")
                    .or_else(|| val.get("messages"))
                    .and_then(Value::as_array)
                {
                    for item in items {
                        if item.get("message").is_some() {
                            self.ingest_message_event(
                                item,
                                &mut tasks,
                                &mut open_chat_incoming,
                                &mut need_threads,
                            );
                        } else if let Ok(msg) = serde_json::from_value::<ChatMessage>(item.clone()) {
                            let in_open = !msg.is_self
                                && self.active_thread.as_ref().is_some_and(|a| {
                                    msg.thread_kind == a.kind && msg.thread_id == a.id
                                });
                            self.upsert_chat_message(msg, &mut tasks);
                            if in_open {
                                open_chat_incoming = true;
                            } else {
                                need_threads = true;
                            }
                        }
                    }
                } else {
                    need_threads = true;
                }
                if open_chat_incoming {
                    if let Some(read) = self.mark_open_chat_read() {
                        tasks.push(read);
                    } else {
                        need_threads = true;
                    }
                }
                if need_threads {
                    tasks.push(self.request_threads_refresh());
                }
                Task::batch(tasks)
            }
            "message_updated" => {
                let changed = val.get("message").map(ChatMessage::deserialize);
                self.update_chat_messages(changed.into_iter().flatten())
            }
            "messages_updated" => {
                let changed = val.get("messages").and_then(Value::as_array).into_iter().flatten();
                self.update_chat_messages(changed.map(ChatMessage::deserialize).filter_map(Result::ok))
            }
            "message_deleted" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("");
                let tid = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                let mid = val.get("id").and_then(Value::as_str).unwrap_or("");
                if !kind.is_empty() && !tid.is_empty() && !mid.is_empty() {
                    let key = format!("{kind}:{tid}");
                    self.messages_changed();
                    if let Some(list) = self.messages_by_thread.get_mut(&key) {
                        list.retain(|m| m.id != mid);
                    }
                }
                self.request_threads_refresh()
            }
            "poll" => {
                if let Some(pid) = val.get("pollId").and_then(Value::as_i64) {
                    Task::done(Message::FetchPoll(pid))
                } else {
                    Task::none()
                }
            }
            // A chat was read, here or on another device: drop its badge now and reload the list.
            "read" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("");
                let id = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                self.clear_unread_locally(kind, id);
                self.request_threads_refresh()
            }
            "threads" | "thread" | "reaction" | "recall" | "seen" | "delivered" => {
                let mut tasks = vec![self.request_threads_refresh()];
                if let Some(active) = self.active_thread.clone() {
                    if matches!(ev_type, "threads" | "thread") && active.kind == "group" {
                        // Refresh group metadata/locks/roles so admin lockSendMsg or role changes
                        // update the composer without having to reselect the chat.
                        tasks.push(self.fetch_thread_info_task(active.clone()));
                    }
                    tasks.push(self.request_messages_refresh(active));
                }
                Task::batch(tasks)
            }
            "typing" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("user");
                let tid = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                let name = val
                    .get("name")
                    .or_else(|| val.get("fromName"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !tid.is_empty() {
                    self.typing_by_thread
                        .insert(format!("{kind}:{tid}"), (name.to_string(), now_ms()));
                }
                Task::none()
            }
            "upload_progress" => {
                let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("");
                let tid = val.get("threadId").and_then(Value::as_str).unwrap_or("");
                if !kind.is_empty() && !tid.is_empty() {
                    let key = format!("{kind}:{tid}");
                    let done = val.get("done").and_then(Value::as_bool).unwrap_or(false);
                    let upload_id = val.get("uploadId").and_then(Value::as_str).unwrap_or("").to_string();
                    if done {
                        // Another one to the same chat may still be on its way.
                        if self.upload_progress_by_thread.get(&key).is_some_and(|up| up.upload_id == upload_id) {
                            self.upload_progress_by_thread.remove(&key);
                        }
                    } else {
                        let sent = val.get("sent").and_then(Value::as_u64).unwrap_or(0);
                        let total = val.get("total").and_then(Value::as_u64).unwrap_or(0);
                        self.upload_progress_by_thread.insert(
                            key,
                            super::UploadProgressState {
                                upload_id,
                                sent,
                                total,
                            },
                        );
                    }
                }
                Task::none()
            }
            "call" => {
                if let Some(call_val) = val.get("call") {
                    // The background service's word for "there is no call", on (re)connecting to it.
                    if call_val.is_null() {
                        return match self.active_call {
                            Some(_) => self.clear_active_call(),
                            None => Task::none(),
                        };
                    }
                    let call_type = call_val.get("type").and_then(Value::as_str).unwrap_or("");
                    match call_type {
                        "ended" => {
                            let ended_id = call_val.get("callId").and_then(Value::as_str).unwrap_or("");
                            let Some(call) =
                                self.active_call.take_if(|c| ended_id.is_empty() || c.call_id == ended_id)
                            else {
                                return Task::none();
                            };
                            let calling = self.calling.take();
                            let task = self.clear_active_call();
                            if call.outgoing && !call.is_connected() {
                                let act = call_val.get("act").and_then(Value::as_str).unwrap_or("");
                                if act == "failed" && calling.is_some() {
                                    // The answer to our request, still to come, says why.
                                    self.calling = calling;
                                } else if let Some(reason) = unanswered_reason(act) {
                                    self.show_toast(reason);
                                }
                            }
                            return task;
                        }
                        "peer" => {
                            let peer_call_id = call_val.get("callId").and_then(Value::as_str);
                            let muted = call_val.get("muted").and_then(Value::as_bool);
                            let camera_on = call_val.get("cameraOn").and_then(Value::as_bool);
                            if let Some(cur) = self.active_call.as_mut() {
                                if peer_call_id.is_none_or(|id| id.is_empty() || id == cur.call_id) {
                                    if let Some(m) = muted {
                                        cur.peer_muted = m;
                                    }
                                    if let Some(cam) = camera_on {
                                        cur.peer_camera_on = cam;
                                    }
                                }
                            }
                        }
                        "incoming" => {
                            if let Some(call) = IncomingCall::from_event(call_val) {
                                self.call_rings(call);
                            }
                        }
                        _ => {
                            if let Ok(call) = ActiveCall::deserialize(call_val) {
                                return self.call_goes_on(call);
                            }
                        }
                    }
                }
                Task::none()
            }
            // The status fields sit next to `type`, not under a key of their own.
            "history_sync" => {
                let Ok(next) = HistorySyncStatus::deserialize(&val) else {
                    return Task::none();
                };
                let next_step = next.state != self.history_sync.state;
                self.set_history_sync(next);
                if next_step && matches!(self.active_modal, Some(ActiveModal::HistorySync)) {
                    self.fetch_history_sync_task()
                } else {
                    Task::none()
                }
            }
            // Labels changed, here or on another device; the event doesn't say how.
            "labels" if self.settings.labels_enabled => self.fetch_labels_task(),
            _ => Task::none(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_inner(message);
        // A voice message goes to the chat it was started in, so it ends when that chat is left.
        if self.recording_voice_for.is_some() && self.recording_voice_for != self.active_thread {
            self.cancel_voice_recording();
            self.show_toast("Voice message discarded.");
        }
        self.report_viewing();
        self.sync_tray_badge();
        task
    }

    /// The mentions picked in `text` with their places in it. Only groups have mentions.
    fn mentions_in(chat: &ThreadRef, text: &str, picked: &[(String, String)]) -> Vec<Mention> {
        if chat.kind != "group" {
            return Vec::new();
        }
        let found = crate::utils::compute_utf16_mentions(text, picked);
        found.into_iter().map(|(uid, pos, len)| Mention { uid, pos, len }).collect()
    }

    /// A text message to `chat` as the core takes it.
    fn text_message(&self, chat: &ThreadRef, text: &str, mentions: &[Mention], reply: Option<&ChatMessage>) -> Value {
        let mut message = json!({ "text": text });
        if let Some(reply) = reply {
            message["quoteId"] = json!(reply.id);
        }
        if !mentions.is_empty() {
            message["mentions"] = json!(mentions);
        }
        if let Some(ttl) = self.message_timer(chat) {
            message["ttl"] = json!(ttl);
        }
        message
    }

    /// How long messages sent to `chat` are to stay there, in ms, if they are to disappear.
    pub(super) fn message_timer(&self, chat: &ThreadRef) -> Option<u64> {
        self.settings.message_timers.get(&chat.key()).copied()
    }

    /// A message that was being sent has its id now: what was to be done with it can be.
    fn sent_message_has_id(&mut self, pending: &str, id: &str) {
        if let Some(reply) = self.reply_to.as_mut().filter(|reply| reply.id == pending) {
            reply.id = id.to_string();
        }
        if self.expanded_msg_id.as_deref() == Some(pending) {
            self.expanded_msg_id = Some(id.to_string());
        }
        if self.selected_msg_ids.remove(pending) {
            self.selected_msg_ids.insert(id.to_string());
        }
        if let Some(ActiveModal::Forward { msg_ids }) = &mut self.active_modal {
            for forwarded in msg_ids.iter_mut().filter(|forwarded| *forwarded == pending) {
                *forwarded = id.to_string();
            }
        }
    }

    /// Empties the composer of a message that is on its way out, and the chat's draft with it.
    /// Returns the picked mentions and the message replied to.
    fn take_composed(&mut self, tref: &ThreadRef) -> (Vec<(String, String)>, Option<ChatMessage>) {
        self.composer_text.clear();
        let mentions = self.drop_draft(&tref.key());
        (mentions, self.reply_to.take())
    }

    /// Forgets a chat's draft. Returns the mentions picked in it.
    fn drop_draft(&mut self, chat: &str) -> Vec<(String, String)> {
        self.settings.drafts.remove(chat);
        let mentions = self.settings.draft_mentions.remove(chat).unwrap_or_default();
        self.drafts_dirty = false;
        self.save_settings();
        self.thread_items_changed();
        mentions
    }

    /// Returns text that couldn't be sent to where it was written: the composer, after anything
    /// typed since, or the chat's draft if another chat is open now.
    fn give_back_unsent(
        &mut self,
        tref: &ThreadRef,
        text: String,
        mentions: Vec<(String, String)>,
        reply: Option<ChatMessage>,
    ) {
        let key = tref.key();
        let open = self.active_thread.as_ref() == Some(tref);
        let since = if open {
            self.composer_text.clone()
        } else {
            self.settings.drafts.get(&key).cloned().unwrap_or_default()
        };
        let nothing_since = since.trim().is_empty();
        let text = if nothing_since { text } else { format!("{since}\n{text}") };
        if open {
            self.composer_text = text.clone();
            if nothing_since && self.reply_to.is_none() {
                self.reply_to = reply;
            }
        }
        if !mentions.is_empty() {
            self.settings.draft_mentions.entry(key.clone()).or_default().extend(mentions);
        }
        self.settings.drafts.insert(key, text);
        self.drafts_dirty = false;
        self.save_settings();
        self.thread_items_changed();
    }

    /// Sends the files at `paths` to `chat`, one after another so that they arrive in this order.
    fn send_files_task(&mut self, chat: ThreadRef, paths: Vec<PathBuf>) -> Task<Message> {
        let what = match paths.as_slice() {
            [] => return Task::none(),
            [path] => file_name(path),
            paths => format!("{} files", paths.len()),
        };
        self.show_sent(&chat);
        self.show_toast(format!("Uploading {what}…"));
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                let _work = b.work.begin();
                let mut failed = Vec::new();
                for path in &paths {
                    let name = file_name(path);
                    if let Err(err) = send_file(&b, &s, &chat, &name, path).await {
                        failed.push(format!("Couldn't send {name}: {err}"));
                    }
                }
                match failed.as_slice() {
                    [] => Ok(format!("Sent {what}")),
                    [only] if paths.len() == 1 => Err(only.clone()),
                    [first, ..] => {
                        Err(format!("Sent {} of {what}. {first}", paths.len() - failed.len()))
                    }
                }
            },
            Message::ActionResult,
        )
    }

    /// Asks for a poll or changes it. `typed` is the option text that comes back if that fails.
    fn poll_request(
        &self,
        poll_id: i64,
        method: &'static str,
        action: &str,
        body: Option<Value>,
        typed: Option<String>,
    ) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let path = format!("/api/polls/{poll_id}{action}");
        Task::perform(
            async move { b.request_json::<PollDetail>(&s, method, &path, body).await },
            move |res| Message::PollChanged { poll_id, typed, res },
        )
    }

    /// Votes for exactly these options. Until the answer is in, further picks wait in `poll_votes`.
    fn send_poll_votes(&mut self, poll_id: i64, option_ids: Vec<i64>) -> Task<Message> {
        self.poll_votes.insert(poll_id, None);
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        let path = format!("/api/polls/{poll_id}/vote");
        Task::perform(
            async move {
                let body = json!({ "optionIds": option_ids });
                b.request_json::<PollDetail>(&s, "POST", &path, Some(body)).await
            },
            move |res| Message::PollVoted { poll_id, res },
        )
    }

    fn show_poll(&mut self, mut poll: PollDetail) {
        // What the core knew of my votes before the one that is on its way is out of date.
        if self.poll_votes.contains_key(&poll.poll_id) {
            if let Some(shown) = self.polls.get(&poll.poll_id) {
                poll.set_my_votes(shown.my_votes.clone());
            }
        }
        self.polls.insert(poll.poll_id, poll);
    }

    /// A message of the open chat.
    fn open_chat_message(&self, msg_id: &str) -> Option<&ChatMessage> {
        let key = self.active_thread.as_ref()?.key();
        self.messages_by_thread.get(&key)?.iter().find(|m| m.id == msg_id)
    }

    /// Opens a chat that may not be in the list, such as one with somebody new.
    fn open_chat(&mut self, chat: ThreadSummary) -> Task<Message> {
        self.active_modal = None;
        let tref = chat.thread_ref();
        self.add_thread(chat);
        Task::done(Message::SelectThread(tref))
    }

    fn select_thread(&mut self, tref: ThreadRef) -> Task<Message> {
        self.flush_drafts_if_dirty();
        let key = tref.key();
        if self.active_thread.as_ref() != Some(&tref) {
            // Typed for the chat that was open; saved here, they would go to this one.
            self.alias_input.clear();
            self.group_note_input.clear();
            self.reply_to = None;
            self.composer_panel = ComposerPanel::None;
        }
        // Beside the chat, the info follows it. Over the chat, it's in the way.
        self.chat_info_open &= chat::can_dock_info(self.window_width);
        self.active_thread = Some(tref.clone());
        self.unlocked_chat = self.concealed.conceals(&key).then(|| tref.clone());
        self.chat_scrolled_up = false;
        self.chat_unread_below = 0;
        self.chat_list.set_follow_mode(gpui_kit::FollowMode::Tail);
        self.thread_menu_open = None;
        self.expanded_msg_id = None;
        self.multi_select_mode = false;
        self.selected_msg_ids.clear();
        self.in_chat_search_open = false;
        self.in_chat_search_query.clear();
        self.in_chat_search_cursor = 0;
        self.composer_text = self.settings.drafts.get(&key).cloned().unwrap_or_default();
        self.group_rename_input =
            self.thread(&tref.kind, &tref.id).map(|t| t.name.clone()).unwrap_or_default();

        self.chats_not_loaded.remove(&key);
        let mut tasks = vec![
            self.fetch_messages_task(tref.clone(), None),
            self.fetch_thread_info_task(tref),
            self.focus_message_box(),
        ];
        // Opening a chat reads it: the badge goes at once and the core sends "seen".
        tasks.extend(self.mark_open_chat_read());
        Task::batch(tasks)
    }

    /// Has the open chat get what is typed from now on.
    fn focus_message_box(&self) -> Task<Message> {
        if self.active_thread.is_some() && self.chat_screen_in_use() {
            Task::focus_input(chat::COMPOSER_INPUT_ID)
        } else {
            Task::none()
        }
    }

    /// Goes to the end of the open chat, and stays there when messages are added.
    fn scroll_to_newest(&mut self) {
        self.chat_list.scroll_to_end();
        self.chat_list.set_follow_mode(gpui_kit::FollowMode::Tail);
        self.chat_scrolled_up = false;
        self.chat_unread_below = 0;
    }

    /// Something is on its way to `chat`: if that is open, the user gets to see it.
    fn show_sent(&mut self, chat: &ThreadRef) {
        if self.active_thread.as_ref() == Some(chat) {
            self.scroll_to_newest();
        }
    }

    fn close_chat(&mut self) {
        self.flush_drafts_if_dirty();
        self.active_thread = None;
        self.unlocked_chat = None;
        self.chat_scrolled_up = false;
        self.chat_unread_below = 0;
        self.chat_info_open = false;
        self.composer_panel = ComposerPanel::None;
        self.in_chat_search_open = false;
        self.in_chat_search_query.clear();
        self.in_chat_search_cursor = 0;
    }

    /// Whether the chat screen is what the user is looking at and working in.
    fn chat_screen_in_use(&self) -> bool {
        self.status.is_logged_in()
            && !self.settings_open
            && !self.app_locked
            && self.active_modal.is_none()
    }

    /// Sends a finished recording. Its file is only needed until the message is out; if it can't be
    /// sent, the file is all that is left of what was said, so it stays.
    pub(super) fn send_voice_message(
        &mut self,
        tref: ThreadRef,
        wav: PathBuf,
        duration_ms: i64,
    ) -> Task<Message> {
        let endpoint = format!(
            "/api/threads/{}/{}/voice?duration={duration_ms}",
            tref.kind, tref.id
        );
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        self.show_sent(&tref);
        self.show_toast("Sending voice message…");
        Task::perform(
            async move {
                match b.upload_file(&s, &endpoint, "audio/wav", &wav).await {
                    Ok(_) => {
                        let _ = tokio::fs::remove_file(&wav).await;
                        Ok("Voice message sent.".to_string())
                    }
                    Err(err) => Err(format!(
                        "Voice message not sent: {err} The recording is in {}",
                        wav.display()
                    )),
                }
            },
            Message::ActionResult,
        )
    }

    /// Stops a running voice recording and throws it away.
    fn cancel_voice_recording(&mut self) {
        if self.recording_voice_for.take().is_none() {
            return;
        }
        if let Ok(Some(path)) = self.backend.call_media.stop_voice_recording() {
            let _ = std::fs::remove_file(path);
        }
    }

    pub(crate) fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Noop => Task::none(),
            Message::Tick => {
                self.frame_count = self.frame_count.wrapping_add(1);
                self.housekeeping();
                if self.active_call.as_ref().is_some_and(|c| c.rings_here() && now_ms() >= c.rings_until) {
                    // Nobody told that it stopped ringing.
                    return self.clear_active_call();
                }
                if let Some(finished_id) = self.backend.voice_player.take_finished_msg_id() {
                    if let Some(next_voice) = self.find_next_voice_message(&finished_id) {
                        return Task::done(next_voice);
                    }
                }
                self.check_history_sync()
            }
            Message::WindowCloseRequested => {
                self.flush_drafts_if_dirty();
                // Nothing on screen would show that the microphone is still on.
                self.cancel_voice_recording();
                // In 2-process mode the tray icon is the daemon's, and this process goes with its
                // window. A call goes on, though, and so does what is being sent.
                let eco = self.settings.eco_tray_mode;
                let stays = eco && self._tray.is_some();
                let in_call = eco && self.backend.is_daemon_mode() && self.active_call.is_some();
                if !stays && !in_call && self.backend.work.is_empty() {
                    return self.leave();
                }
                self.hidden_to_tray = true;
                self.window_focused = false;
                self.leaving = !stays;
                self.leave_hidden_chats();
                Task::batch([
                    Task::effect(Effect::HideToTray),
                    self.release_memory_for_tray(),
                    self.leave_when_done(),
                ])
            }
            Message::WorkFinished => self.leave_when_done(),
            Message::WindowFocusChanged(true) => {
                self.window_focused = true;
                self.leaving = false;
                // Focus means the window is on screen, however it got there.
                let was_hidden = std::mem::take(&mut self.hidden_to_tray);
                self.housekeeping();
                let mut tasks = vec![self.read_open_chat_if_unread()];
                if was_hidden {
                    tasks.push(self.reload_images_on_screen());
                }
                if self.settings_open {
                    // Back from Windows Settings, maybe having just set up Windows Hello.
                    tasks.push(self.check_windows_hello_task());
                }
                Task::batch(tasks)
            }
            Message::WindowFocusChanged(false) => {
                self.window_focused = false;
                self.flush_drafts_if_dirty();
                Task::none()
            }
            Message::FilesDropped(paths) => {
                self.last_activity_ms = now_ms();
                // A drop reaches the window whatever it shows. Behind the app lock, the settings or
                // a dialog there is no chat to be seen that it could be meant for.
                if !self.chat_screen_in_use() {
                    return Task::none();
                }
                match self.active_thread.clone() {
                    Some(tref) => Task::done(Message::UploadFiles { tref, paths }),
                    None => {
                        self.show_toast("Open a conversation first to drop files.");
                        Task::none()
                    }
                }
            }
            Message::KeyPressed { key, modifiers } => {
                self.last_activity_ms = now_ms();
                // What is behind the lock screen stays as it is.
                if self.app_locked {
                    return Task::none();
                }
                if matches!(self.active_modal, Some(ActiveModal::Lightbox { .. }))
                    && !modifiers.control()
                    && !modifiers.alt()
                {
                    match key.to_ascii_lowercase().as_str() {
                        "left" | "arrowleft" => return Task::done(Message::LightboxStep(-1)),
                        "right" | "arrowright" => return Task::done(Message::LightboxStep(1)),
                        "+" | "=" => return Task::done(Message::LightboxZoom(0.25)),
                        "-" | "_" => return Task::done(Message::LightboxZoom(-0.25)),
                        "0" => return Task::done(Message::LightboxZoom(0.0)),
                        _ => {}
                    }
                }
                if modifiers.command() && !modifiers.alt() && !modifiers.shift() {
                    let in_chat_workspace = self.chat_screen_in_use();
                    match key.to_ascii_lowercase().as_str() {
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
                if key == "escape" && !modifiers.control() && !modifiers.alt() && !modifiers.shift() {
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
                        if self.settings_page != SettingsPage::Top && self.window_width < super::settings::SPLIT_WIDTH {
                            self.settings_page = SettingsPage::Top;
                        } else {
                            self.settings_open = false;
                        }
                    } else if self.in_chat_search_open {
                        return Task::done(Message::ToggleInChatSearch);
                    } else if self.search_open {
                        self.close_search();
                        return self.focus_message_box();
                    } else if self.multi_select_mode {
                        self.multi_select_mode = false;
                        self.selected_msg_ids.clear();
                    } else if self.suggested.get_mut().as_ref().is_some_and(|(text, _)| *text == self.composer_text) {
                        self.suggestions_closed_for = Some(self.composer_text.clone());
                    } else if self.composer_panel != ComposerPanel::None {
                        self.composer_panel = ComposerPanel::None;
                    } else if self.reply_to.is_some() {
                        self.reply_to = None;
                    } else if self.chat_info_open && !chat::can_dock_info(self.window_width) {
                        self.chat_info_open = false;
                    } else if self.window_width < chat::NARROW_WIDTH && self.recording_voice_for.is_none() {
                        self.close_chat();
                    }
                }
                Task::none()
            }
            Message::Backend(ev) => match ev {
                BackendEvent::ZaloRaw(raw) => self.handle_zalo_raw(&raw),
                BackendEvent::Resync => self.update_inner(Message::ResyncAfterLag),
                BackendEvent::RelayStatusChanged(st) => {
                    self.set_relay_status(st);
                    Task::none()
                }
                BackendEvent::IncomingCallWake {
                    call_id,
                    caller_name,
                    video,
                } => {
                    if self.active_call.is_none() {
                        self.active_call = Some(ActiveCall::ringing_here(IncomingCall {
                            call_id,
                            video,
                            caller_name: Some(caller_name),
                            ..Default::default()
                        }));
                    }
                    self.show_window_from_tray()
                }
                BackendEvent::CallVideoFrameReady => {
                    self.call_video_frame = self.backend.call_media.take_latest_video_frame();
                    Task::none()
                }
                BackendEvent::CallCameraFailed(reason) => {
                    if self.active_call.is_none() || !self.call_camera_on {
                        return Task::none();
                    }
                    self.show_toast(format!("Couldn't start the camera: {reason}"));
                    self.set_call_camera(false)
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
                    let b = self.backend.clone();
                    let b2 = self.backend.clone();
                    Task::batch(vec![
                        Task::perform(
                            async move { b.scheduled_list_async().await },
                            Message::ScheduledListLoaded,
                        ),
                        Task::perform(
                            async move { b2.reminders_list_async().await },
                            Message::RemindersListLoaded,
                        ),
                    ])
                }
                BackendEvent::NotificationClicked { chat } => {
                    // What the daemon knows of the hidden chats came before this, on another way.
                    let mut tasks = vec![self.follow_concealed_chats(), self.show_window_from_tray()];
                    if let Some(chat) = chat {
                        // The chat would open behind these.
                        self.settings_open = false;
                        self.active_modal = None;
                        self.close_menus();
                        tasks.push(Task::done(Message::SelectThread(chat)));
                    }
                    Task::batch(tasks)
                }
                BackendEvent::ActivateWindow { .. } => self.show_window_from_tray(),
                BackendEvent::SettingsSynced(next) => {
                    self.adopt_settings(next);
                    Task::none()
                }
                BackendEvent::DaemonQuit => self.exit_gui_process(),
                // An update restart stops the daemon on purpose; the new version starts its own.
                BackendEvent::DaemonDisconnected
                    if matches!(
                        self.update_state,
                        crate::backend::updater::UpdateState::Installing { .. }
                    ) =>
                {
                    Task::none()
                }
                BackendEvent::DaemonDisconnected => {
                    self.daemon_disconnected = true;
                    self.show_toast("Reconnecting to background service…");
                    if self.backend.is_daemon_mode() {
                        let root_dir = self.backend.core.root_dir().to_path_buf();
                        return Task::perform(
                            async move {
                                use crate::backend::daemon::{find_or_start_daemon, spawn_daemon_process};
                                tokio::time::sleep(Duration::from_millis(800)).await;
                                let wait = Duration::from_secs(30);
                                if let Err(err) =
                                    find_or_start_daemon(&root_dir, wait, spawn_daemon_process).await
                                {
                                    tracing::warn!("Failed to auto-respawn background daemon: {err}");
                                }
                            },
                            |_| Message::Noop,
                        );
                    }
                    Task::none()
                }
                BackendEvent::DaemonReconnected => {
                    self.daemon_disconnected = false;
                    self.show_toast("Background service reconnected.");
                    let b = self.backend.clone();
                    Task::perform(
                        async move { b.bootstrap_from_daemon().await },
                        Message::DaemonBootstrapLoaded,
                    )
                }
            },

            // ---- Auth / Session ----
            Message::StatusLoaded(res) => match res {
                Ok(st) => self.apply_status(st, true),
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
            Message::PollStatus => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move { b.request_json::<Value>(&s, "GET", "/api/status", None).await },
                    // Handled like the event that was missed; a failed poll changes nothing.
                    |res| match res {
                        Ok(status) => Message::Backend(BackendEvent::ZaloRaw(
                            serde_json::json!({ "type": "status", "status": status }).to_string(),
                        )),
                        Err(_) => Message::Noop,
                    },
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
                self.clear_account_data();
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
                let b = self.backend.clone();
                Task::perform(
                    async move { b.restart_core_async().await },
                    Message::CoreRestarted,
                )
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
                // Trimmed when it was set, too. Not so before the PIN was compared that way.
                let pins = [self.pin_input.trim(), self.pin_input.as_str()];
                if !self.settings.app_lock_pin_hash.is_empty()
                    && pins.iter().any(|pin| sha256_hex(pin) == self.settings.app_lock_pin_hash)
                {
                    return self.unlock_app();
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
                if pin.chars().count() < 4 {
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
                if en && self.settings.app_lock_pin_hash.is_empty() && !self.settings.app_lock_windows_hello {
                    self.show_toast("Set a PIN below or turn on Windows Hello before enabling App Lock.");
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
                if self.app_lock_armed() {
                    // Locked on purpose with the window in front: wait for the Windows Hello button.
                    self.lock_app(false);
                }
                Task::none()
            }
            Message::HelloAvailabilityChecked(availability) => {
                self.hello_availability = Some(availability);
                self.open_if_nothing_unlocks();
                Task::none()
            }
            Message::RunWindowsHello(purpose) => {
                let Some(hwnd) = self.hwnd else {
                    return Task::none();
                };
                if self.hello_in_progress {
                    return Task::none();
                }
                self.hello_in_progress = true;
                self.hello_prompted = true;
                self.pin_error = None;
                let prompt = match purpose {
                    HelloPurpose::Unlock => "Unlock Zalỏ",
                    HelloPurpose::Enable => "Confirm it's you to unlock Zalỏ with Windows Hello",
                };
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || crate::backend::windows_hello::verify(hwnd, prompt))
                            .await
                            .unwrap_or_else(|_| HelloOutcome::Failed("Windows Hello stopped unexpectedly.".into()))
                    },
                    move |outcome| Message::HelloFinished { purpose, outcome },
                )
            }
            Message::HelloFinished { purpose, outcome } => {
                self.hello_in_progress = false;
                match (purpose, outcome) {
                    (HelloPurpose::Unlock, HelloOutcome::Verified) => {
                        if self.app_locked {
                            return self.unlock_app();
                        }
                    }
                    (HelloPurpose::Unlock, HelloOutcome::Failed(reason)) => self.pin_error = Some(reason),
                    (HelloPurpose::Enable, HelloOutcome::Verified) => {
                        self.settings.app_lock_windows_hello = true;
                        self.settings.app_lock_enabled = true;
                        self.save_settings();
                        self.show_toast("Windows Hello will unlock Zalỏ.");
                    }
                    (HelloPurpose::Enable, HelloOutcome::Failed(reason)) => self.show_toast(reason),
                    (_, HelloOutcome::Canceled) => {}
                }
                Task::none()
            }
            Message::SetAppLockWindowsHello(on) => {
                if on {
                    match self.hello_availability {
                        Some(HelloAvailability::NotSetUp) => self.show_toast(
                            "Set up Windows Hello first: Windows Settings → Accounts → Sign-in options.",
                        ),
                        Some(HelloAvailability::Unsupported) => self.show_toast(
                            "No Windows Hello sign-in found. Add one in Windows Settings → Accounts → Sign-in options.",
                        ),
                        // Turned on only once it has verified the user, so it surely works.
                        _ => return Task::done(Message::RunWindowsHello(HelloPurpose::Enable)),
                    }
                } else {
                    self.settings.app_lock_windows_hello = false;
                    if self.settings.app_lock_pin_hash.is_empty() {
                        self.settings.app_lock_enabled = false;
                    }
                    self.save_settings();
                }
                Task::none()
            }

            // ---- Threads & Search ----
            Message::WsThreadsLoaded(res) => {
                let loaded = self.update_inner(Message::ThreadsLoaded(res));
                if self.ws_refreshes.finish_threads() {
                    Task::batch([loaded, self.request_threads_refresh()])
                } else {
                    loaded
                }
            }
            Message::ThreadsLoaded(res) => {
                let mut tasks = Vec::new();
                match res {
                    Ok(mut list) => {
                        // The core lists a new chat from its first message on. One that is open
                        // must not close because something arrived elsewhere.
                        let open = self.active_thread.as_ref().and_then(|open| self.thread(&open.kind, &open.id));
                        let new_chat = open.filter(|open| {
                            let last = open.last_message.as_ref();
                            last.is_none_or(|m| m.id.starts_with("pending-"))
                                && !list.iter().any(|t| t.thread_ref() == open.thread_ref())
                        });
                        list.splice(0..0, new_chat.cloned());
                        for t in &list {
                            if let Some(task) = self.preload_image(&t.avatar) {
                                tasks.push(task);
                            }
                        }
                        let mine = |t: &&ThreadSummary| t.kind == "user" && t.last_message.as_ref().is_some_and(|m| m.is_self);
                        self.note_written_in(list.iter().filter(mine).map(ThreadSummary::key).collect::<Vec<_>>());
                        self.set_threads(list);
                    }
                    Err(err) => tracing::debug!("Threads load error: {err}"),
                }
                Task::batch(tasks)
            }
            Message::SetThreadFilter(f) => {
                self.filter = f;
                Task::none()
            }
            Message::SelectLabelFilter(id) => {
                self.active_label_id = id;
                Task::none()
            }
            Message::LabelsLoaded(res) => {
                match res {
                    Ok(list) => self.set_labels(list.labels),
                    Err(err) => tracing::warn!("Labels load error: {err}"),
                }
                Task::none()
            }
            Message::LabelsSaved(res) => match res {
                Ok(list) => {
                    self.set_labels(list.labels);
                    self.show_toast("Labels updated.");
                    Task::none()
                }
                Err(err) => {
                    self.show_toast(format!("Couldn't change the label: {err}"));
                    // The change is already on screen; go back to what Zalo has.
                    self.fetch_labels_task()
                }
            },
            Message::ToggleGlobalSearch => {
                self.list_menu_open = false;
                if self.search_open {
                    self.close_search();
                    Task::none()
                } else {
                    self.search_open = true;
                    // Like Android's SearchTopBar, the field takes focus as soon as it opens.
                    Task::focus_input(thread_list::GLOBAL_SEARCH_INPUT_ID)
                }
            }
            Message::ToggleListMenu => {
                let open = !self.list_menu_open;
                self.close_menus();
                self.list_menu_open = open;
                Task::none()
            }
            Message::GlobalSearchChanged(q) => {
                self.thread_items_changed();
                self.search_query = q.clone();
                let trimmed = q.trim().to_string();
                if trimmed.len() < 2 || self.concealed.is_pin(&trimmed) {
                    self.search_hits.clear();
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                // The core also finds messages of hidden chats, which take up room among the hits.
                let limit = if self.concealed_threads.is_empty() { MAX_SEARCH_HITS } else { 100 };
                let encoded: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("q", &trimmed)
                    .append_pair("limit", &limit.to_string())
                    .finish();
                Task::perform(
                    async move {
                        b.request_json::<SearchResults>(
                            &s,
                            "GET",
                            &format!("/api/search?{encoded}"),
                            None,
                        )
                        .await
                        .map(|found| found.results)
                    },
                    |res| Message::SearchHitsLoaded { query: trimmed, res },
                )
            }
            Message::SearchHitsLoaded { query, res } => {
                // Replies can arrive out of order, or after the search was cleared.
                if query != self.search_query.trim() {
                    return Task::none();
                }
                self.thread_items_changed();
                match res {
                    Ok(mut hits) => {
                        hits.retain(|hit| !self.concealed.conceals(&hit.thread_key()));
                        hits.truncate(MAX_SEARCH_HITS);
                        self.search_hits = hits;
                    }
                    Err(err) => {
                        tracing::warn!("Search failed: {err}");
                        self.search_hits.clear();
                    }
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
                let open = self.thread_menu_open.as_ref() != Some(&key);
                self.close_menus();
                self.thread_menu_open = open.then_some(key);
                Task::none()
            }
            Message::SelectThread(tref) => {
                if self.out_of_sight(&tref.key()) && !self.hidden_chats_listed() {
                    self.ask_for_hidden_chat_pin(tref)
                } else {
                    self.select_thread(tref)
                }
            }
            Message::CloseActiveThread => {
                self.close_chat();
                Task::none()
            }
            Message::ConcealedChatsChanged => self.follow_concealed_chats(),
            Message::HiddenPinInputChanged(typed) => {
                self.hidden_pin_input = typed;
                Task::none()
            }
            Message::SubmitHiddenChatPin => {
                let Some(ActiveModal::HiddenChatPin(tref)) = self.active_modal.clone() else {
                    return Task::none();
                };
                let typed = std::mem::take(&mut self.hidden_pin_input);
                if self.concealed.is_pin(&typed) || !self.concealed.conceals(&tref.key()) {
                    self.active_modal = None;
                    self.select_thread(tref)
                } else {
                    self.hidden_pin_error = Some("Wrong PIN. Try again.".to_string());
                    Task::none()
                }
            }
            Message::DismissHiddenChatsNotice => {
                self.settings.hidden_chats_notice_read = true;
                self.thread_items_changed();
                self.save_settings();
                Task::none()
            }
            Message::MarkAllRead => {
                self.list_menu_open = false;
                let unread: Vec<ThreadRef> = self
                    .threads
                    .iter()
                    .filter(|t| t.unread > 0)
                    .map(|t| t.thread_ref())
                    .collect();
                self.thread_items_changed();
                for t in &mut self.threads {
                    t.unread = 0;
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let mut errors = Vec::new();
                        let total = unread.len();
                        for tr in unread {
                            let path = format!("/api/threads/{}/{}/read", tr.kind, tr.id);
                            errors.extend(b.request_empty(&s, "POST", &path, None).await.err());
                        }
                        batch_outcome("Marked all conversations read.", "marked read", total, &errors)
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
                self.thread_items_changed();
                if !self.settings.hidden_chats.remove(&key) {
                    self.settings.hidden_chats.insert(key);
                }
                self.save_settings();
                Task::none()
            }
            Message::MoveRequestToMain(key) => {
                self.thread_menu_open = None;
                self.thread_items_changed();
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
                let closed = if self.active_thread.as_ref() == Some(&tref) {
                    self.update_inner(Message::CloseActiveThread)
                } else {
                    Task::none()
                };
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let delete = Task::perform(
                    async move {
                        let path = format!("/api/threads/{}/{}", tref.kind, tref.id);
                        let res = b.request_empty(&s, "DELETE", &path, None).await;
                        (tref, res)
                    },
                    |(tref, res)| Message::ThreadDeleted { tref, res },
                );
                Task::batch([closed, delete])
            }
            Message::ThreadDeleted { tref, res } => {
                if res.is_ok() {
                    let key = tref.key();
                    // A draft would keep the chat in the list.
                    self.drop_draft(&key);
                    // Otherwise the next message from them would bring the deleted ones back.
                    self.messages_by_thread.remove(&key);
                    self.no_more_history_threads.remove(&key);
                    self.messages_changed();
                }
                self.update_inner(Message::ActionResult(res.map(|_| "Conversation deleted.".to_string())))
            }
            Message::ToggleVipChat(key) => {
                if !self.settings.vip_chats.remove(&key) {
                    self.settings.vip_chats.insert(key);
                }
                self.save_settings();
                Task::none()
            }

            // ---- Messages & Composer ----
            Message::WsMessagesLoaded(tref, res) => {
                let loaded = self.update_inner(Message::MessagesLoaded {
                    key: tref.key(),
                    prepend: false,
                    requested_before: None,
                    res,
                });
                if self.ws_refreshes.finish_messages(&tref) {
                    Task::batch([loaded, self.request_messages_refresh(tref)])
                } else {
                    loaded
                }
            }
            Message::MessagesLoaded {
                key,
                prepend,
                requested_before,
                res,
            } => {
                let mut tasks = Vec::new();
                if prepend {
                    self.loading_older_threads.remove(&key);
                }
                match res {
                    Ok(mut incoming) => {
                        self.messages_changed();
                        let own_id = self.status.own_id.as_deref();
                        for m in &mut incoming {
                            normalize_own_message(m, own_id);
                        }
                        if key.starts_with("user:") && incoming.iter().any(|m| m.is_self) {
                            self.note_written_in([key.clone()]);
                        }
                        incoming.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
                        let incoming_len = incoming.len();
                        let mut sent: Vec<(String, String)> = Vec::new();
                        for m in &incoming {
                            if !self.settings.data_saver {
                                if let Some(u) = m.picture_url() {
                                    if let Some(t) = self.preload_image(u) {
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
                            let oldest_returned_ts = incoming.first().map(|m| m.ts);
                            let older: Vec<ChatMessage> = incoming
                                .into_iter()
                                .filter(|m| !seen.contains(&m.id))
                                .collect();
                            if older.is_empty() {
                                // If we requested `oldest + 1` (inclusive boundary) and every slot
                                // in a full 50-item page was already seen at that exact millisecond,
                                // step back one millisecond to avoid getting stuck.
                                let same_ms_overflow = incoming_len >= 50
                                    && requested_before.is_some_and(|b| {
                                        oldest_returned_ts == Some(b.saturating_sub(1))
                                    });
                                if same_ms_overflow {
                                    if let Some(chat) = ThreadRef::from_key(&key) {
                                        let fallback_before =
                                            requested_before.map(|b| b.saturating_sub(1));
                                        self.loading_older_threads.insert(key.clone());
                                        tasks.push(self.fetch_messages_task(chat, fallback_before));
                                    }
                                } else {
                                    self.no_more_history_threads.insert(key.clone());
                                }
                            } else {
                                if incoming_len < 50 {
                                    self.no_more_history_threads.insert(key.clone());
                                }
                                let mut merged = older;
                                merged.append(existing);
                                merged.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
                                *existing = merged;
                                if self.active_thread.as_ref().is_some_and(|t| t.key() == key) {
                                    self.chat_list_prepended.set(true);
                                }
                            }
                        } else {
                            // Merge into existing history so background `"threads"` refreshes never
                            // discard older messages the user has paged in.
                            let existing = self.messages_by_thread.entry(key.clone()).or_default();
                            let full_page = incoming_len >= 50;
                            if full_page && drop_history_before_gap(existing, &incoming) {
                                self.no_more_history_threads.remove(&key);
                            }
                            if existing.is_empty() {
                                if full_page {
                                    self.no_more_history_threads.remove(&key);
                                } else {
                                    self.no_more_history_threads.insert(key.clone());
                                }
                                *existing = incoming;
                            } else {
                                for m in &incoming {
                                    if m.is_self && !m.id.starts_with("pending-") {
                                        let pending = reconcile_pending_placeholder(existing, m, true);
                                        sent.extend(pending.map(|pending| (pending, m.id.clone())));
                                    }
                                }
                                let mut by_id: HashMap<String, usize> = existing
                                    .iter()
                                    .enumerate()
                                    .map(|(i, m)| (m.id.clone(), i))
                                    .collect();
                                for m in incoming {
                                    if let Some(&idx) = by_id.get(&m.id) {
                                        existing[idx] = m;
                                    } else {
                                        let idx = existing.len();
                                        by_id.insert(m.id.clone(), idx);
                                        existing.push(m);
                                    }
                                }
                                existing
                                    .sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
                            }
                        }
                        for (pending, id) in sent {
                            self.sent_message_has_id(&pending, &id);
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
                    }
                    Err(err) => {
                        if !self.messages_by_thread.contains_key(&key) {
                            self.chats_not_loaded.insert(key);
                        }
                        self.show_toast(format!("Failed to load messages: {err}"));
                    }
                }
                Task::batch(tasks)
            }
            Message::LoadOlderMessages(tref) => {
                let key = tref.key();
                if self.loading_older_threads.contains(&key)
                    || self.no_more_history_threads.contains(&key)
                {
                    return Task::none();
                }
                // `before` on the server is strictly exclusive (`m.ts < before`); request
                // `oldest_ts + 1` so messages sharing the boundary millisecond are included and
                // deduplicated client-side by `id`.
                let before = self
                    .messages_by_thread
                    .get(&key)
                    .and_then(|v| v.first())
                    .map(|m| m.ts.saturating_add(1));
                if before.is_some() {
                    self.loading_older_threads.insert(key);
                }
                self.fetch_messages_task(tref, before)
            }
            Message::ToggleInChatSearch => {
                self.in_chat_search_open = !self.in_chat_search_open;
                self.in_chat_search_cursor = 0;
                if !self.in_chat_search_open {
                    self.in_chat_search_query.clear();
                    self.focus_message_box()
                } else {
                    Task::focus_input(chat::IN_CHAT_SEARCH_INPUT_ID)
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
            Message::ScrollChatToBottom => {
                self.scroll_to_newest();
                Task::none()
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
            Message::ThreadInfoLoaded { key, res } => {
                let known = self.thread_info.entry(key).or_default();
                if let Some(info) = res.info {
                    *known = ThreadInfoState {
                        group_link: known.group_link.take(),
                        board_notes: std::mem::take(&mut known.board_notes),
                        ..info
                    };
                }
                if res.group_link.is_some() {
                    known.group_link = res.group_link;
                }
                if let Some(notes) = res.board_notes {
                    known.board_notes = notes;
                }
                Task::none()
            }
            Message::ComposerTextChanged(v) => {
                self.composer_text = v.clone();
                if let Some(tref) = &self.active_thread {
                    let key = tref.key();
                    let was_empty = self.settings.drafts.get(&key).is_none_or(|d| d.trim().is_empty());
                    let now_empty = v.trim().is_empty();
                    // Draft text is read live by visible rows. Only a draft-only conversation
                    // can enter or leave the list when the first/last character changes.
                    if was_empty != now_empty
                        && self.threads.iter().any(|t| {
                            t.kind == tref.kind && t.id == tref.id
                                && t.last_message.is_none() && !t.pinned && t.unread <= 0
                        })
                    {
                        self.thread_list_rev = self.thread_list_rev.wrapping_add(1);
                    }
                    if now_empty {
                        self.settings.drafts.remove(&key);
                        self.settings.draft_mentions.remove(&key);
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
                match self.suggested.take() {
                    Some((text, Some(pick))) if text == self.composer_text => Task::done(pick),
                    _ => Task::done(Message::SendMessage),
                }
            }
            Message::SendMessage => {
                let text = self.composer_text.trim().to_string();
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                if text.is_empty() {
                    return Task::none();
                }
                let (picked_mentions, orig_reply) = self.take_composed(&tref);
                let mentions = Self::mentions_in(&tref, &text, &picked_mentions);
                let msg_payload = self.text_message(&tref, &text, &mentions, orig_reply.as_ref());
                let ttl = self.message_timer(&tref);
                // Standalone URL (no reply quote, no mentions) → try `/link` for a rich link
                // preview, and fall back to plain `/messages` if link preview lookup fails.
                let standalone_link = if orig_reply.is_none() && mentions.is_empty() {
                    crate::utils::extract_standalone_http_url(&text)
                } else {
                    None
                };

                // Insert an optimistic outgoing bubble immediately so sent messages appear even
                // before (or if) Zalo echoes them back over the WebSocket.
                static PENDING_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let seq = PENDING_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let now = now_ms();
                let temp_id = format!("pending-{now}-{seq}");
                let optimistic = ChatMessage {
                    id: temp_id.clone(),
                    thread_id: tref.id.clone(),
                    thread_kind: tref.kind.clone(),
                    from_id: self.status.own_id.clone().unwrap_or_default(),
                    from_name: self.status.own_name.clone().unwrap_or_default(),
                    is_self: true,
                    text: text.clone(),
                    ts: now,
                    status: Some("sending".to_string()),
                    quote: orig_reply.as_ref().map(|r| crate::models::Quote {
                        msg_id: r.id.clone(),
                        from_id: r.from_id.clone(),
                        from_name: r.from_name.clone(),
                        text: r.in_words(),
                    }),
                    mentions,
                    ..Default::default()
                };
                if let Some(th) = self.thread_mut(&tref.kind, &tref.id) {
                    th.last_message = Some(optimistic.clone());
                }
                self.messages_changed();
                self.messages_by_thread
                    .entry(tref.key())
                    .or_default()
                    .push(optimistic);
                self.show_sent(&tref);

                let msg_endpoint = format!("/api/threads/{}/{}/messages", tref.kind, tref.id);
                let link_endpoint = format!("/api/threads/{}/{}/link", tref.kind, tref.id);
                let orig_text = text;
                let tref_req = tref.clone();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        if let Some(link) = standalone_link {
                            let mut link_payload = json!({ "link": link });
                            if let Some(ttl) = ttl {
                                link_payload["ttl"] = json!(ttl);
                            }
                            if b.request_empty(&s, "POST", &link_endpoint, Some(link_payload))
                                .await
                                .is_ok()
                            {
                                return Ok(None);
                            }
                            // Link preview lookup failed (e.g. unreachable/private URL) — fall
                            // back to sending the URL as a plain text message so nothing is lost.
                        }
                        let resp: Value = b
                            .request_json(&s, "POST", &msg_endpoint, Some(msg_payload))
                            .await?;
                        let msg_id = resp
                            .get("msgId")
                            .and_then(|id| {
                                id.as_str()
                                    .map(str::to_string)
                                    .or_else(|| id.as_i64().map(|n| n.to_string()))
                            })
                            .filter(|id| !id.is_empty());
                        Ok(msg_id)
                    },
                    move |res| Message::SendMessageResult {
                        tref: tref_req,
                        temp_id,
                        orig_text,
                        orig_mentions: picked_mentions,
                        orig_reply,
                        res,
                    },
                )
            }
            Message::SendMessageResult {
                tref,
                temp_id,
                orig_text,
                orig_mentions,
                orig_reply,
                res,
            } => {
                self.messages_changed();
                let key = tref.key();
                match res {
                    Ok(real_id) => {
                        if let Some(id) = &real_id {
                            self.sent_message_has_id(&temp_id, id);
                        }
                        if let Some(list) = self.messages_by_thread.get_mut(&key) {
                            if let Some(rid) = real_id {
                                let echo_already_present = list.iter().any(|m| m.id == rid);
                                if echo_already_present {
                                    list.retain(|m| m.id != temp_id);
                                } else if let Some(slot) =
                                    list.iter_mut().find(|m| m.id == temp_id)
                                {
                                    slot.id = rid;
                                    slot.status = Some("sent".to_string());
                                }
                            } else if let Some(slot) = list.iter_mut().find(|m| m.id == temp_id) {
                                slot.status = Some("sent".to_string());
                            }
                        }
                        self.fetch_threads_task()
                    }
                    Err(err) => {
                        // The chat list shows it as the chat's last message, too.
                        let mut last = None;
                        if let Some(list) = self.messages_by_thread.get_mut(&key) {
                            list.retain(|m| m.id != temp_id);
                            last = list.last().cloned();
                        }
                        if let Some(th) = self.thread_mut(&tref.kind, &tref.id) {
                            th.last_message = last;
                        }
                        // There is nothing to reply to after all.
                        self.reply_to.take_if(|reply| reply.id == temp_id);
                        self.give_back_unsent(&tref, orig_text, orig_mentions, orig_reply);
                        self.tell_failure(format!("Failed to send: {err}"), Some(&tref));
                        self.fetch_threads_task()
                    }
                }
            }
            Message::StartReply(msg) => {
                self.reply_to = Some(msg);
                self.expanded_msg_id = None;
                Task::focus_input(chat::COMPOSER_INPUT_ID)
            }
            Message::CancelReply => {
                self.reply_to = None;
                Task::none()
            }
            Message::InsertMention { uid, name, over } => {
                let text = format!("@{name} ");
                if let Some(chat) = self.active_thread.as_ref().filter(|_| !uid.is_empty()) {
                    self.settings.draft_mentions.entry(chat.key()).or_default().push((uid, name));
                    self.drafts_dirty = true;
                }
                Task::effect(Effect::TypeInComposer { over: Some(over), text })
            }
            Message::ApplyQuickReply { text, over } => {
                let chat = self.active_thread.as_ref().and_then(|chat| self.thread(&chat.kind, &chat.id));
                let text = crate::utils::fill_placeholders(&text, |placeholder| match placeholder {
                    "name" => chat.map(|chat| chat.name.clone()),
                    "me" => Some(self.status.own_name.clone().unwrap_or_default()),
                    "date" => Some(crate::utils::format_date(now_ms())),
                    "time" => Some(crate::utils::format_clock(now_ms())),
                    _ => None,
                });
                Task::effect(Effect::TypeInComposer { over: Some(over), text })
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
            Message::InsertEmoji(text) => Task::effect(Effect::TypeInComposer { over: None, text }),
            Message::PickAttachmentFiles => {
                self.composer_panel = ComposerPanel::None;
                // The dialog leaves the window usable, so the open chat can change before it closes.
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Choose photos, videos, or files to send")
                            .pick_files()
                            .await;
                        picked.unwrap_or_default().iter().map(|h| h.path().to_path_buf()).collect()
                    },
                    |paths| Message::UploadFiles { tref, paths },
                )
            }
            Message::UploadFiles { tref, paths } => self.send_files_task(tref, paths),
            Message::PasteClipboardImage => {
                let Some(tref) = self.active_thread.clone() else {
                    return Task::none();
                };
                let core = std::sync::Arc::clone(&self.backend.core);
                let work = self.backend.work.clone();
                Task::perform(
                    async move {
                        let _work = work.begin();
                        tokio::task::spawn_blocking(move || -> Result<Option<(String, PathBuf)>, String> {
                            let mut clipboard = lock_clipboard();
                            let Ok(cb) = clipboard.get() else {
                                return Ok(None);
                            };
                            // Ctrl+V reaches here even while a text field is focused. Clipboards holding
                            // text too (a spreadsheet range, a web page selection) are a text paste,
                            // handled by the field itself; only a picture alone is sent as an image.
                            if cb.get_text().is_ok_and(|t| !t.trim().is_empty()) {
                                return Ok(None);
                            }
                            let Ok(img_data) = cb.get_image() else {
                                return Ok(None);
                            };
                            let Some(rgba) = image::RgbaImage::from_raw(
                                img_data.width as u32,
                                img_data.height as u32,
                                img_data.bytes.into_owned(),
                            ) else {
                                return Ok(None);
                            };
                            let mut png_bytes = Vec::new();
                            if image::DynamicImage::ImageRgba8(rgba)
                                .write_to(
                                    &mut std::io::Cursor::new(&mut png_bytes),
                                    image::ImageFormat::Png,
                                )
                                .is_err()
                            {
                                return Ok(None);
                            }
                            let fname = format!("clipboard-{}.png", now_ms());
                            let path = core.save_temp_bytes(&fname, &png_bytes)?;
                            Ok(Some((fname, path)))
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Clipboard read failed: {e}")))
                    },
                    move |res| Message::ClipboardImageReady { tref, res },
                )
            }
            Message::ClipboardImageReady { tref, res } => match res {
                Ok(Some((fname, path))) => {
                    self.show_sent(&tref);
                    self.show_toast("Sending pasted image…");
                    let b = self.backend.clone();
                    let s = self.settings.server.clone();
                    Task::perform(
                        async move {
                            let sent = send_file(&b, &s, &tref, &fname, &path).await;
                            let _ = tokio::fs::remove_file(&path).await;
                            sent.map(|()| "Sent pasted image".to_string())
                                .map_err(|err| format!("Couldn't send the pasted image: {err}"))
                        },
                        Message::ActionResult,
                    )
                }
                Ok(None) => Task::none(),
                Err(err) => {
                    self.tell_failure(err, Some(&tref));
                    Task::none()
                }
            },
            Message::ToggleVoiceRecording => {
                let Some(tref) = self.recording_voice_for.take() else {
                    let Some(tref) = self.active_thread.clone() else {
                        return Task::none();
                    };
                    self.set_audio_devices();
                    match self.backend.call_media.start_voice_recording() {
                        Ok(()) => {
                            self.recording_voice_for = Some(tref);
                            self.recording_started_ms = now_ms();
                        }
                        Err(err) => self.show_toast(format!("Mic error: {err}")),
                    }
                    return Task::none();
                };
                let dur_ms = (now_ms() - self.recording_started_ms).max(500);
                match self.backend.call_media.stop_voice_recording() {
                    Ok(Some(wav_path)) => self.send_voice_message(tref, wav_path, dur_ms),
                    Ok(None) => {
                        self.show_toast("Nothing was recorded. Check your microphone.");
                        Task::none()
                    }
                    Err(err) => {
                        self.show_toast(format!("Voice record failed: {err}"));
                        Task::none()
                    }
                }
            }
            Message::CancelVoiceRecording => {
                self.cancel_voice_recording();
                Task::none()
            }
            Message::SendContactCard { tref, user_id } => {
                self.composer_panel = ComposerPanel::None;
                self.show_sent(&tref);
                let mut card = json!({ "userId": user_id });
                if let Some(ttl) = self.message_timer(&tref) {
                    card["ttl"] = json!(ttl);
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "POST",
                            &format!("/api/threads/{}/{}/card", tref.kind, tref.id),
                            Some(card),
                        )
                        .await
                        .map(|_| "Contact card sent.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::StickerSearchChanged(q) => {
                self.sticker_query = q;
                if self.sticker_query.trim().is_empty() {
                    self.sticker_results.clear();
                }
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
                // Their pictures load as they are drawn.
                Ok(list) => {
                    if list.is_empty() {
                        self.show_toast("No stickers found.");
                    }
                    self.sticker_results = list;
                    Task::none()
                }
                Err(err) => {
                    self.show_toast(format!("Sticker search failed: {err}"));
                    Task::none()
                }
            },
            Message::SendSticker { tref, sticker } => {
                self.composer_panel = ComposerPanel::None;
                self.show_sent(&tref);
                if self.settings.sticker_extras_enabled {
                    let recent = &mut self.settings.recent_stickers;
                    recent.retain(|s| s.id != sticker.id);
                    recent.insert(0, sticker.clone());
                    recent.truncate(MAX_RECENT_STICKERS);
                    self.save_settings();
                }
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

            Message::ToggleFavoriteSticker(sticker) => {
                let favorites = &mut self.settings.favorite_stickers;
                let before = favorites.len();
                favorites.retain(|s| s.id != sticker.id);
                if favorites.len() == before {
                    favorites.insert(0, sticker);
                    self.show_toast("Added to your favorite stickers.");
                } else {
                    self.show_toast("Removed from your favorite stickers.");
                }
                self.save_settings();
                Task::none()
            }
            Message::AddMyStickers => Task::perform(
                async {
                    let picked = rfd::AsyncFileDialog::new()
                        .set_title("Choose pictures or GIFs to keep as stickers")
                        .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                        .pick_files()
                        .await;
                    picked.unwrap_or_default().iter().map(|h| h.path().to_path_buf()).collect()
                },
                Message::MyStickersPicked,
            ),
            Message::MyStickersPicked(paths) => {
                let mine = &mut self.settings.my_sticker_paths;
                let before = mine.len();
                for path in paths {
                    let path = path.to_string_lossy().into_owned();
                    if !mine.contains(&path) {
                        mine.push(path);
                    }
                }
                if mine.len() > before {
                    self.save_settings();
                }
                Task::none()
            }
            Message::RemoveMySticker(path) => {
                self.settings.my_sticker_paths.retain(|p| *p != path);
                self.show_toast("Removed from My stickers. The picture itself is still there.");
                self.save_settings();
                Task::none()
            }
            Message::SendMySticker { tref, path } => {
                self.composer_panel = ComposerPanel::None;
                self.show_sent(&tref);
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let path = Path::new(&path);
                        send_file(&b, &s, &tref, &file_name(path), path).await
                    },
                    |sent| match sent {
                        Ok(()) => Message::Noop,
                        Err(err) => Message::ActionResult(Err(format!("Couldn't send the sticker: {err}"))),
                    },
                )
            }

            // ---- Message Actions ----
            Message::MessageClicked { msg_id, clicks } => {
                self.message_click = self.message_click.wrapping_add(1);
                let click = self.message_click;
                let reacts = self.settings.double_click_react
                    && self.open_chat_message(&msg_id).is_some_and(ChatMessage::takes_reactions);
                match (reacts, clicks, self.active_thread.clone()) {
                    (true, 2, Some(tref)) => Task::done(Message::SendReaction {
                        tref,
                        msg_id,
                        reaction: "heart".to_string(),
                        custom: false,
                    }),
                    // The menu would cover the message before a second click could land on it.
                    (true, 1, _) => Task::perform(tokio::time::sleep(DOUBLE_CLICK_WAIT), move |()| {
                        Message::MessageClickedOnce { msg_id, click }
                    }),
                    (true, ..) => Task::none(),
                    (false, ..) => Task::done(Message::ToggleMessageActions(msg_id)),
                }
            }
            Message::MessageClickedOnce { msg_id, click } => {
                if click == self.message_click && self.open_chat_message(&msg_id).is_some() {
                    Task::done(Message::ToggleMessageActions(msg_id))
                } else {
                    Task::none()
                }
            }
            Message::ToggleMessageActions(id) => {
                self.custom_react_input.clear();
                let open = self.expanded_msg_id.as_ref() != Some(&id);
                self.close_menus();
                self.expanded_msg_id = open.then_some(id);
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
                custom,
            } => {
                self.expanded_msg_id = None;
                let payload = reaction_request_payload(&reaction, custom);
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
                            Some(payload),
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
                    custom: true,
                })
            }
            Message::CopyText(txt) => {
                // Copy from the focused-message overlay closes it, as on Android.
                self.expanded_msg_id = None;
                self.show_toast("Copied to clipboard.");
                Task::effect(Effect::CopyText(txt))
            }
            Message::OpenExternalUrl(url) => {
                if let Some(invite) = crate::utils::extract_zalo_group_link(&url) {
                    self.join_link_input = invite;
                    self.join_link_error = None;
                    self.join_link_busy = false;
                    return Task::done(Message::OpenContacts(ContactsTab::JoinLink));
                }
                // Whoever wrote the message chose the link. Only a web address goes to the system,
                // which would also run a program given its path.
                match url::Url::parse(&url) {
                    Ok(link) if matches!(link.scheme(), "http" | "https") => {
                        if let Err(e) = open::that_detached(link.as_str()) {
                            self.show_toast(format!("Couldn't open the link: {e}"));
                        }
                    }
                    _ => self.show_toast("This link can't be opened."),
                }
                Task::none()
            }
            Message::LoadMedia(url) => {
                self.image_failed.remove(&url);
                self.queue_image_fetch(&url).unwrap_or_else(Task::none)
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
                    let hidden = self.concealed.conceals(&thread_key);
                    self.settings.saved_messages.insert(
                        0,
                        SavedMessage {
                            text: msg.in_words(),
                            id: msg.id,
                            thread_key,
                            thread_name,
                            from_name: if msg.is_self {
                                "You".to_string()
                            } else {
                                msg.from_name
                            },
                            ts: msg.ts,
                            saved_at: now_ms(),
                        },
                    );
                    self.save_settings();
                    self.show_toast(if hidden {
                        "Message bookmarked. It is only listed while this hidden chat is open."
                    } else {
                        "Message bookmarked."
                    });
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
                self.pin_group_note_task(group_id, text, false)
            }
            Message::GroupNotePinned { group_id, typed, res } => match res {
                Ok(()) => {
                    self.show_toast("Pinned to the group board.");
                    self.fetch_thread_info_task(ThreadRef::new("group", group_id))
                }
                Err(err) => {
                    let group = ThreadRef::new("group", group_id);
                    let open = self.active_thread.as_ref() == Some(&group);
                    if let Some(text) = typed.filter(|_| open && self.group_note_input.is_empty()) {
                        self.group_note_input = text;
                    }
                    self.tell_failure(format!("Couldn't pin the note: {err}"), Some(&group));
                    Task::none()
                }
            },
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
                        let mut errors = Vec::new();
                        let total = ids.len();
                        for id in ids {
                            let path = format!("/api/threads/{}/{}/messages/{id}", tref.kind, tref.id);
                            errors.extend(b.request_empty(&s, "DELETE", &path, None).await.err());
                        }
                        batch_outcome("Deleted selected messages.", "deleted", total, &errors)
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
                    self.show_poll(detail);
                }
                Task::none()
            }
            Message::ShowPoll(poll_id) => self.poll_request(poll_id, "GET", "", None, None),
            Message::VotePollOption { poll_id, option_id } => {
                let Some(poll) = self.polls.get_mut(&poll_id) else {
                    return Task::none();
                };
                // Shown at once, so the next click builds on it.
                let votes = poll.choose(option_id);
                if let Some(next) = self.poll_votes.get_mut(&poll_id) {
                    *next = Some(votes);
                    return Task::none();
                }
                self.send_poll_votes(poll_id, votes)
            }
            Message::PollVoted { poll_id, res } => {
                let next = self.poll_votes.remove(&poll_id).flatten();
                match (next, res) {
                    // They picked more meanwhile. That is the vote that counts.
                    (Some(votes), _) => self.send_poll_votes(poll_id, votes),
                    (None, Ok(poll)) => {
                        self.show_poll(poll);
                        Task::none()
                    }
                    (None, Err(err)) => {
                        self.tell_failure(format!("Couldn't vote: {err}"), None);
                        Task::done(Message::FetchPoll(poll_id))
                    }
                }
            }
            Message::PollChanged { poll_id, typed, res } => match res {
                Ok(poll) => {
                    self.show_poll(poll);
                    Task::none()
                }
                Err(err) => {
                    self.tell_failure(err, None);
                    if let Some(typed) = typed {
                        let field = self.poll_new_option.entry(poll_id).or_default();
                        if field.trim().is_empty() {
                            *field = typed;
                        }
                    }
                    Task::none()
                }
            },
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
                self.poll_request(poll_id, "POST", "/options", Some(json!({ "options": [opt] })), Some(opt))
            }
            Message::LockPoll(poll_id) => self.poll_request(poll_id, "POST", "/lock", None, None),
            Message::OpenCreatePollModal => {
                self.composer_panel = ComposerPanel::None;
                self.poll_question_input.clear();
                self.poll_options_input = vec![String::new(), String::new()];
                self.poll_allow_multiple = false;
                self.poll_allow_add = true;
                self.poll_anonymous = false;
                self.poll_hide_vote_preview = false;
                self.poll_expiry_hours = None;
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
            Message::SetPollHideVotePreview(v) => {
                self.poll_hide_vote_preview = v;
                Task::none()
            }
            Message::SetPollExpiryHours(hours) => {
                self.poll_expiry_hours = hours;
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
                let mut body = json!({
                    "question": q,
                    "options": opts,
                    "allowMultiple": self.poll_allow_multiple,
                    "allowAddOptions": self.poll_allow_add,
                    "anonymous": self.poll_anonymous,
                    "hideVotePreview": self.poll_hide_vote_preview,
                });
                if let Some(hours) = self.poll_expiry_hours {
                    let expires_at = now_ms().saturating_add((hours as i64) * 3_600_000);
                    body["expiresAt"] = json!(expires_at);
                }
                let path = format!("/api/groups/{}/polls", tref.id);
                Task::perform(
                    async move { b.request_empty(&s, "POST", &path, Some(body)).await },
                    move |res| Message::PollCreated { tref, res },
                )
            }
            Message::PollCreated { tref, res } => match res {
                Ok(()) => {
                    self.show_sent(&tref);
                    Task::done(Message::ActionResult(Ok("Poll created.".to_string())))
                }
                Err(err) => {
                    self.tell_failure(format!("Couldn't create the poll: {err}"), Some(&tref));
                    // What they typed is still in the form.
                    if self.active_modal.is_none() && self.active_thread.as_ref() == Some(&tref) {
                        self.active_modal = Some(ActiveModal::CreatePoll);
                    }
                    Task::none()
                }
            },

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
                    // The file may have been missing or broken before.
                    self.image_failed.remove(p.to_string_lossy().as_ref());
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
                self.thread_items_changed();
                if note.trim().is_empty() {
                    self.settings.chat_notes.remove(&thread_key);
                } else {
                    self.settings.chat_notes.insert(thread_key, note);
                }
                self.save_settings();
                Task::none()
            }
            Message::ToggleThreadLabel { label_id, thread } => {
                let Some(label) = self.labels.iter_mut().find(|l| l.id == label_id) else {
                    return Task::none();
                };
                let on = !label.has_thread(&thread.kind, &thread.id);
                label.set_thread(&thread, on);
                self.thread_items_changed();
                self.save_thread_label_task(label_id, thread, on)
            }
            Message::SetMessageTimer { tref, timer } => {
                match timer {
                    Some(ms) => self.settings.message_timers.insert(tref.key(), ms),
                    None => self.settings.message_timers.remove(&tref.key()),
                };
                self.save_settings();
                self.show_toast(match timer {
                    Some(ms) => format!("New messages you send here disappear after {}.", crate::models::message_timer_label(ms)),
                    None => "Disappearing messages turned off.".to_string(),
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
                self.pin_group_note_task(group_id, title, true)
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
            Message::OpenAddGroupMembers {
                group_id,
                group_name,
            } => {
                self.add_group_member_targets.clear();
                self.active_modal = Some(ActiveModal::AddGroupMembers {
                    group_id,
                    group_name,
                });
                self.fetch_friends_task()
            }
            Message::ToggleAddGroupMember(uid) => {
                if !self.add_group_member_targets.remove(&uid) {
                    self.add_group_member_targets.insert(uid);
                }
                Task::none()
            }
            Message::ConfirmAddGroupMembers => {
                let Some(ActiveModal::AddGroupMembers { group_id, .. }) = self.active_modal.take()
                else {
                    return Task::none();
                };
                let members: Vec<String> =
                    self.add_group_member_targets.drain().collect();
                if members.is_empty() {
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let count = members.len();
                Task::perform(
                    async move {
                        let resp: Value = b
                            .request_json(
                                &s,
                                "POST",
                                &format!("/api/groups/{group_id}/members"),
                                Some(json!({ "members": members })),
                            )
                            .await?;
                        let failed = resp
                            .get("failed")
                            .and_then(Value::as_array)
                            .map(|a| a.len())
                            .unwrap_or(0);
                        let added = count.saturating_sub(failed);
                        Ok(if failed > 0 {
                            format!("Added {added} member(s); {failed} could not be added.")
                        } else {
                            format!("Added {added} member(s) to group.")
                        })
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenRemoveMember { group_id, user_id, name } => {
                self.active_modal = Some(ActiveModal::RemoveMember { group_id, user_id, name });
                Task::none()
            }
            Message::ConfirmRemoveMember => {
                let Some(ActiveModal::RemoveMember { group_id, user_id, .. }) = self.active_modal.clone() else {
                    return Task::none();
                };
                self.active_modal = None;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(
                            &s,
                            "DELETE",
                            &format!("/api/groups/{group_id}/members/{user_id}"),
                            None,
                        )
                        .await
                        .map(|_| "Member removed from group.".to_string())
                    },
                    Message::ActionResult,
                )
            }
            Message::LeaveGroup { group_id, silent } => {
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let closed = self.update_inner(Message::CloseActiveThread);
                let leave = Task::perform(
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
                );
                Task::batch([closed, leave])
            }
            Message::ExportChat {
                tref,
                thread_name,
                format,
            } => {
                let b = self.backend.clone();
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
                        b.export_chat_async(
                            tref.kind,
                            tref.id,
                            thread_name,
                            format,
                            handle.path().to_path_buf(),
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
                if tab != ContactsTab::JoinLink {
                    self.join_link_error = None;
                }
                self.active_modal = Some(ActiveModal::Contacts { tab });
                Task::batch(vec![
                    self.fetch_friends_task(),
                    self.fetch_friend_requests_task(),
                ])
            }
            Message::FriendsLoaded(res) => {
                if let Ok(list) = res {
                    self.thread_items_changed();
                    self.friends = list;
                }
                Task::none()
            }
            Message::FriendRequestsLoaded { received, sent } => {
                self.friend_requests = received;
                self.sent_requests = sent;
                Task::none()
            }
            Message::OpenUserThread { user_id, name } => self.open_chat(ThreadSummary {
                id: user_id,
                kind: "user".to_string(),
                name,
                ..Default::default()
            }),
            Message::OpenChat(chat) => self.open_chat(chat),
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
                self.join_link_error = None;
                Task::none()
            }
            Message::JoinGroupByLink => {
                if self.join_link_busy {
                    return Task::none();
                }
                let raw = self.join_link_input.trim().to_string();
                if raw.is_empty() {
                    self.join_link_error =
                        Some("Paste a Zalo group invite link (https://zalo.me/g/…).".to_string());
                    return Task::none();
                }
                let Some(link) = crate::utils::extract_zalo_group_link(&raw) else {
                    self.join_link_error = Some(
                        "Not a valid Zalo group invite link. Expected https://zalo.me/g/…"
                            .to_string(),
                    );
                    return Task::none();
                };
                self.join_link_input = link.clone();
                self.join_link_error = None;
                self.join_link_busy = true;
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        let resp: Value = b
                            .request_json(
                                &s,
                                "POST",
                                "/api/groups/join-link",
                                Some(json!({ "link": link })),
                            )
                            .await?;
                        let group_id = resp
                            .get("groupId")
                            .or_else(|| resp.get("grid"))
                            .and_then(|v| {
                                v.as_str()
                                    .map(str::to_string)
                                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                            })
                            .filter(|id| !id.is_empty());
                        Ok(group_id)
                    },
                    Message::JoinGroupByLinkResult,
                )
            }
            Message::JoinGroupByLinkResult(res) => {
                self.join_link_busy = false;
                match res {
                    Ok(group_id) => {
                        self.active_modal = None;
                        self.join_link_input.clear();
                        self.join_link_error = None;
                        self.show_toast("Joined group.");
                        let mut tasks = vec![self.fetch_threads_task()];
                        if let Some(gid) = group_id {
                            tasks.push(self.open_chat(ThreadSummary {
                                id: gid,
                                kind: "group".to_string(),
                                name: "Group chat".to_string(),
                                ..Default::default()
                            }));
                        }
                        Task::batch(tasks)
                    }
                    Err(err) => {
                        let (friendly, soft_ok) =
                            crate::utils::format_join_group_link_error(&err);
                        if soft_ok {
                            self.active_modal = None;
                            self.join_link_input.clear();
                            self.join_link_error = None;
                            self.show_toast(friendly);
                        } else if matches!(
                            self.active_modal,
                            Some(ActiveModal::Contacts {
                                tab: ContactsTab::JoinLink
                            })
                        ) {
                            self.join_link_error = Some(friendly);
                        } else {
                            self.show_toast(friendly);
                        }
                        Task::none()
                    }
                }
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
                let Some(ActiveModal::Forward { mut msg_ids }) = self.active_modal.take() else {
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
                // Selected in any order, but they should arrive in the order they were written.
                if let Some(list) = self.messages_by_thread.get(&src.key()) {
                    let position: HashMap<&str, usize> =
                        list.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
                    msg_ids.sort_by_key(|id| position.get(id.as_str()).copied().unwrap_or(usize::MAX));
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let base = format!("/api/threads/{}/{}/messages", src.kind, src.id);
                Task::perform(
                    async move {
                        let mut errors = Vec::new();
                        let total = msg_ids.len();
                        for mid in msg_ids {
                            let path = format!("{base}/{mid}/forward");
                            let mut failed = None;
                            for to in targets.chunks(MAX_FORWARD_TARGETS) {
                                let body = json!({ "to": to });
                                if let Err(err) = b.request_empty(&s, "POST", &path, Some(body)).await {
                                    failed = Some(err);
                                }
                            }
                            errors.extend(failed);
                        }
                        let done = if total == 1 { "Message forwarded." } else { "Messages forwarded." };
                        batch_outcome(done, "forwarded", total, &errors)
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenLightbox { url, title } => {
                let mut gallery: Vec<(String, String)> = Vec::new();
                if let Some(active) = self.active_thread.as_ref() {
                    if let Some(msgs) = self.messages_by_thread.get(&active.key()) {
                        for m in msgs {
                            if m.recalled {
                                continue;
                            }
                            let Some(att) = m.attachment.as_ref() else {
                                continue;
                            };
                            if !matches!(att.kind.as_deref(), Some("photo" | "gif")) || att.clip_url().is_some() {
                                continue;
                            }
                            let Some(item_url) = att.remote_href().or_else(|| att.remote_thumb())
                            else {
                                continue;
                            };
                            if gallery.iter().any(|(u, _)| u == item_url) {
                                continue;
                            }
                            let item_title = att
                                .title
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("Photo")
                                .to_string();
                            gallery.push((item_url.to_string(), item_title));
                        }
                    }
                }
                let index = if let Some(idx) = gallery.iter().position(|(u, _)| u == &url) {
                    idx
                } else {
                    gallery.push((url.clone(), title.clone()));
                    gallery.len() - 1
                };
                self.lightbox_gallery = gallery;
                self.lightbox_index = index;
                self.lightbox_zoom = 1.0;
                // This is what "Retry" does, too.
                self.image_failed.remove(&url);

                let mut tasks = Vec::new();
                if let Some(t) = self.queue_picture_fetch(&url, pictures::VIEWER_MAX_SIDE) {
                    tasks.push(t);
                }
                // Prefetch immediate gallery neighbors for instant Left/Right navigation.
                for neighbor in [index.checked_sub(1), index.checked_add(1)]
                    .into_iter()
                    .flatten()
                {
                    if let Some((n_url, _)) = self.lightbox_gallery.get(neighbor).cloned() {
                        if let Some(t) =
                            self.queue_picture_fetch(&n_url, pictures::VIEWER_MAX_SIDE)
                        {
                            tasks.push(t);
                        }
                    }
                }
                self.active_modal = Some(ActiveModal::Lightbox { url, title });
                Task::batch(tasks)
            }
            Message::CopyImageToClipboard(url) => {
                let photo = self.fetch_photo_file(url);
                Task::perform(
                    async move {
                        let bytes = photo.await?;
                        tokio::task::spawn_blocking(move || {
                            let rgba = crate::image_file::decode(&bytes)
                                .ok_or("Couldn't copy the image: this isn't a picture.")?
                                .to_rgba8();
                            let (w, h) = rgba.dimensions();
                            lock_clipboard().get()?.set_image(arboard::ImageData {
                                width: w as usize,
                                height: h as usize,
                                bytes: std::borrow::Cow::Owned(rgba.into_raw()),
                            })
                            .map_err(|e| format!("Failed to copy image: {e}"))?;
                            Ok::<String, String>("Image copied to clipboard.".to_string())
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Clipboard copy task failed: {e}")))
                    },
                    Message::ActionResult,
                )
            }
            Message::LightboxStep(delta) => {
                if !matches!(self.active_modal, Some(ActiveModal::Lightbox { .. }))
                    || self.lightbox_gallery.is_empty()
                {
                    return Task::none();
                }
                let max_idx = self.lightbox_gallery.len().saturating_sub(1) as isize;
                let next_idx = (self.lightbox_index as isize + delta).clamp(0, max_idx) as usize;
                if next_idx == self.lightbox_index {
                    return Task::none();
                }
                self.lightbox_index = next_idx;
                self.lightbox_zoom = 1.0;
                let (url, title) = self.lightbox_gallery[next_idx].clone();
                let mut tasks = Vec::new();
                if let Some(t) = self.queue_picture_fetch(&url, pictures::VIEWER_MAX_SIDE) {
                    tasks.push(t);
                }
                for neighbor in [next_idx.checked_sub(1), next_idx.checked_add(1)]
                    .into_iter()
                    .flatten()
                {
                    if let Some((n_url, _)) = self.lightbox_gallery.get(neighbor).cloned() {
                        if let Some(t) =
                            self.queue_picture_fetch(&n_url, pictures::VIEWER_MAX_SIDE)
                        {
                            tasks.push(t);
                        }
                    }
                }
                self.active_modal = Some(ActiveModal::Lightbox { url, title });
                Task::batch(tasks)
            }
            Message::LightboxZoom(delta) => {
                if delta == 0.0 {
                    self.lightbox_zoom = 1.0;
                } else {
                    self.lightbox_zoom = (self.lightbox_zoom + delta).clamp(1.0, 3.0);
                }
                Task::none()
            }
            Message::SaveMediaToDisk {
                url,
                suggested_name,
            } => {
                let photo = self.fetch_photo_file(url);
                let work = self.backend.work.clone();
                Task::perform(
                    async move {
                        let bytes = photo.await?;
                        let (file, name) = tokio::task::spawn_blocking(move || {
                            let (file, extension) = crate::image_file::for_keeping(bytes);
                            (file, crate::backend::downloads::photo_name(&suggested_name, extension))
                        })
                        .await
                        .map_err(|e| format!("Save failed: {e}"))?;
                        let Some(handle) =
                            rfd::AsyncFileDialog::new().set_file_name(&name).save_file().await
                        else {
                            return Ok(String::new());
                        };
                        let _work = work.begin();
                        tokio::fs::write(handle.path(), &file)
                            .await
                            .map_err(|e| format!("Save failed: {e}"))?;
                        Ok(format!("Saved to {}", handle.path().display()))
                    },
                    Message::ActionResult,
                )
            }
            Message::OpenAttachment { url, name, ext } => {
                if !self.attachments_opening.insert(url.clone()) {
                    return Task::none();
                }
                self.show_toast(format!("Opening {name}…"));
                let downloads = self.backend.downloads.clone();
                let work = self.backend.work.clone();
                Task::perform(
                    async move {
                        let _work = work.begin();
                        let result = match downloads.fetch(&url, &name, ext.as_deref()).await {
                            Ok(path) => tokio::task::spawn_blocking(move || {
                                crate::backend::downloads::open_saved(&path)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("Couldn't open the file: {e}"))),
                            Err(err) => Err(err),
                        };
                        (url, result)
                    },
                    |(url, result)| Message::AttachmentOpened { url, result },
                )
            }
            Message::AttachmentOpened { url, result } => {
                self.attachments_opening.remove(&url);
                match result {
                    Ok(msg) => self.show_toast(msg),
                    Err(err) => self.tell_failure(err, None),
                }
                Task::none()
            }
            Message::OpenHistorySyncModal => {
                self.list_menu_open = false;
                self.active_modal = Some(ActiveModal::HistorySync);
                self.fetch_history_sync_task()
            }
            Message::HistorySyncLoaded(res) => {
                let was_running = self.history_sync.is_running();
                match res {
                    Ok(status) => self.set_history_sync(status),
                    Err(err) => self.show_toast(err),
                }
                if was_running && !self.history_sync.is_running() {
                    // The event that says so got lost, and the one about the chats may have too.
                    return self.handle_zalo_raw(r#"{"type":"threads"}"#);
                }
                Task::none()
            }
            Message::StartHistorySync => {
                self.history_sync_request("POST", "/api/history-sync/start")
            }
            Message::CancelHistorySync => {
                self.history_sync_request("POST", "/api/history-sync/cancel")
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
                let text = self.composer_text.trim().to_string();
                if text.is_empty() {
                    return Task::none();
                }
                let mins = delay_minutes(&self.schedule_delay_mins, 30);
                let thread_name = self
                    .thread(&tref.kind, &tref.id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| tref.id.clone());
                let (mentions, reply) = self.take_composed(&tref);
                self.active_modal = None;
                let places = Self::mentions_in(&tref, &text, &mentions);
                let mut item = self.text_message(&tref, &text, &places, reply.as_ref());
                item["kind"] = json!(tref.kind);
                item["threadId"] = json!(tref.id);
                item["threadName"] = json!(thread_name);
                item["sendAt"] = json!(now_ms() + mins * 60_000);
                let b = self.backend.clone();
                Task::perform(
                    async move { b.scheduled_add_async(item).await },
                    move |res| Message::MessageScheduled { tref, text, mentions, reply, mins, res },
                )
            }
            Message::MessageScheduled { tref, text, mentions, reply, mins, res } => {
                if let Err(err) = res {
                    self.give_back_unsent(&tref, text, mentions, reply);
                    self.tell_failure(format!("Couldn't schedule the message: {err}"), Some(&tref));
                    return Task::none();
                }
                self.show_toast(format!("Scheduled to send in {mins} min."));
                self.update_inner(Message::ScheduledListLoaded(res))
            }
            Message::RemoveScheduledMessage(id) => {
                let b = self.backend.clone();
                Task::perform(
                    async move { b.scheduled_remove_async(&id).await },
                    Message::ScheduledListLoaded,
                )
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
                let mins = delay_minutes(&self.reminder_delay_mins, 15);
                let remind_at = now_ms() + mins * 60_000;
                self.active_modal = None;
                let item = json!({
                    "threadKey": thread_key,
                    "threadName": thread_name,
                    "text": text,
                    "remindAt": remind_at,
                });
                let b = self.backend.clone();
                self.show_toast(format!("Reminder set for {mins} min."));
                Task::perform(
                    async move { b.reminders_add_async(item).await },
                    Message::RemindersListLoaded,
                )
            }
            Message::RemoveReminder(id) => {
                let b = self.backend.clone();
                Task::perform(
                    async move { b.reminders_remove_async(&id).await },
                    Message::RemindersListLoaded,
                )
            }

            // ---- Calls ----
            Message::StartCall { user_id, video } => {
                if self.active_call.is_some() || self.calling.is_some() {
                    self.show_toast("You're already in a call.");
                    return Task::none();
                }
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.calling = Some(user_id.clone());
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
            Message::CallLoaded(res) => {
                // Hung up, or ended by the other side, before the core was done placing it.
                if self.calling.take().is_none() {
                    return Task::none();
                }
                match res {
                    // Its events are faster than this answer and say as much.
                    Ok(call) if self.active_call.as_ref().is_some_and(|c| c.call_id == call.call_id) => {
                        Task::none()
                    }
                    Ok(call) => self.track_call(call),
                    Err(err) => {
                        let task = self.clear_active_call();
                        self.show_toast(format!("Call failed: {err}"));
                        task
                    }
                }
            }
            Message::AnswerCall { call_id, video } => {
                let Some(call) =
                    self.active_call.as_mut().filter(|c| c.call_id == call_id && c.rings_here())
                else {
                    return Task::none();
                };
                call.state = "connecting".to_string();
                self.call_muted = false;
                self.call_camera_on = video;
                // Wait for `/api/calls/{id}/answer` to transition the core's active call (and the
                // resulting `connected` CallEvent) before opening `/ws/call-audio`, avoiding a
                // premature 1008 "No active call" close race.
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                let route = format!("/api/calls/{call_id}/answer");
                Task::perform(
                    async move { b.request_empty(&s, "POST", &route, Some(json!({ "video": video }))).await },
                    move |res| Message::CallAnswered { call_id: call_id.clone(), res },
                )
            }
            Message::CallAnswered { call_id, res } => {
                let connecting = self
                    .active_call
                    .as_ref()
                    .is_some_and(|c| c.call_id == call_id && c.state == "connecting");
                match res {
                    // The core says so with an event too; this is in case it was missed.
                    Ok(()) if connecting => self.check_call_task(call_id),
                    // The core drops a call it couldn't answer without another word.
                    Err(err) if connecting => {
                        let task = self.clear_active_call();
                        self.show_toast(format!("Couldn't answer the call: {err}"));
                        task
                    }
                    _ => Task::none(),
                }
            }
            Message::CallChecked { call_id, res } => {
                let ours = |c: &ActiveCall| c.call_id == call_id && !c.rings_here();
                if !self.active_call.as_ref().is_some_and(ours) {
                    return Task::none();
                }
                match res {
                    Ok(call) if call.call_id == call_id => self.track_call(call),
                    Ok(_) => self.clear_active_call(),
                    Err(err) if is_not_found(&err) => self.clear_active_call(),
                    Err(_) => Task::none(),
                }
            }
            Message::DeclineCall(call_id) => {
                let over = self.clear_active_call();
                Task::batch([over, self.end_call_task(format!("/api/calls/{call_id}/decline"))])
            }
            Message::HangUpCall => {
                let over = self.clear_active_call();
                Task::batch([over, self.end_call_task("/api/calls/hangup".to_string())])
            }
            Message::ToggleCallMute => {
                self.call_muted = !self.call_muted;
                self.backend.call_media.set_muted(self.call_muted);
                self.tell_call_task("mute", json!({ "muted": self.call_muted }))
            }
            Message::ToggleCallCamera => self.set_call_camera(!self.call_camera_on),
            Message::SelectInputDevice(name) => {
                self.settings.input_device = name;
                self.audio_device_chosen()
            }
            Message::SelectOutputDevice(name) => {
                self.settings.output_device = name;
                self.audio_device_chosen()
            }
            Message::RefreshAudioDevices => {
                let b = self.backend.clone();
                self.show_toast("Refreshing audio devices…");
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let inputs = b.call_media.list_input_devices();
                            let outputs = b.call_media.list_output_devices();
                            (inputs, outputs)
                        })
                        .await
                        .unwrap_or_default()
                    },
                    |(inputs, outputs)| Message::AudioDevicesLoaded { inputs, outputs },
                )
            }

            // ---- Settings ----
            Message::OpenSettings(open) => {
                self.list_menu_open = false;
                self.settings_open = open;
                self.server_form = None;
                if open {
                    // Like Android, Settings opens on its category list.
                    self.settings_page = SettingsPage::Top;
                    let b = self.backend.clone();
                    return Task::batch(vec![
                        Task::perform(
                            async move { b.relay_status_async().await },
                            Message::RelayStatusLoaded,
                        ),
                        self.fetch_core_prefs_task(),
                        self.fetch_storage_breakdown_task(),
                    ]);
                }
                self.read_open_chat_if_unread()
            }
            Message::SelectSettingsPage(page) => {
                self.settings_page = page;
                self.server_form = None;
                if page == SettingsPage::Connection {
                    let b = self.backend.clone();
                    return Task::perform(
                        async move { b.relay_status_async().await },
                        Message::RelayStatusLoaded,
                    );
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
            Message::SetNotificationSound(v) => {
                self.settings.notification_sound = v;
                self.save_settings();
                Task::none()
            }
            Message::SetHideOfficialAccounts(v) => {
                self.thread_items_changed();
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
            Message::CorePrefSaved(res) => match res {
                Ok(prefs) => {
                    self.core_prefs = prefs;
                    Task::none()
                }
                Err(err) => {
                    self.show_toast(format!("Setting not saved: {err}"));
                    // The switch has already moved; go back to what the core has.
                    self.fetch_core_prefs_task()
                }
            },
            Message::SetKeepRecalled(v) => {
                self.core_prefs.keep_recalled = v;
                self.save_core_pref_task("keepRecalled", v)
            }
            Message::SetReadReceipts(v) => {
                self.core_prefs.read_receipts = v;
                self.save_core_pref_task("readReceipts", v)
            }
            Message::SetSendTyping(v) => {
                self.core_prefs.send_typing = v;
                self.save_core_pref_task("sendTyping", v)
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
                self.thread_items_changed();
                self.settings.labels_enabled = v;
                self.save_settings();
                if v {
                    self.fetch_labels_task()
                } else {
                    // The chips that could turn the filter off are gone now.
                    self.active_label_id = None;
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
                self.thread_items_changed();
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
                self.backend.call_media.set_record_beep(v);
                self.save_settings();
                Task::none()
            }
            Message::SetDataSaver(v) => {
                self.settings.data_saver = v;
                self.save_settings();
                self.reload_images_on_screen()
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
                let b = self.backend.clone();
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
                        b.export_backup_async(pwd, handle.path().to_path_buf())
                            .await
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
                Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .add_filter("Zalỏ Backup", &["zalobak"])
                            .pick_file()
                            .await
                            .map(|handle| handle.path().to_path_buf())
                    },
                    |picked| picked.map_or(Message::Noop, Message::RestoreBackupFrom),
                )
            }
            Message::RestoreBackupFrom(path) => {
                // The backup brings its own settings. Those from here must not land on top of them.
                self.flush_drafts_if_dirty();
                self.restoring_backup = true;
                let password = self.backup_password.clone();
                let b = self.backend.clone();
                let outbox = self.settings_outbox.clone();
                Task::perform(
                    async move {
                        outbox.send(&b).await;
                        b.restore_backup_async(password, path).await
                    },
                    Message::BackupRestored,
                )
            }
            Message::BackupRestored(Err(err)) => {
                self.restoring_backup = false;
                self.save_settings();
                self.update_inner(Message::ActionResult(Err(err)))
            }
            Message::BackupRestored(Ok(())) => {
                self.drafts_dirty = false;
                self.leave_session();
                self.show_toast("Backup restored and core restarted.");
                if self.backend.is_daemon_mode() {
                    let b = self.backend.clone();
                    return Task::perform(
                        async move { b.bootstrap_from_daemon().await },
                        Message::DaemonBootstrapLoaded,
                    );
                }
                self.restoring_backup = false;
                self.settings = self.backend.load_desktop_settings();
                self.scheduled_items =
                    serde_json::from_value(self.backend.scheduler.scheduled_list()).unwrap_or_default();
                self.reminder_items =
                    serde_json::from_value(self.backend.scheduler.reminders_list()).unwrap_or_default();
                if let Ok(relay) = self.backend.relay.get_status() {
                    self.set_relay_status(relay);
                }
                self.fetch_status_task()
            }

            // ---- Connection & Relay ----
            Message::SetServerOnDevice(true) => {
                let server = ServerSettings { on_device: true, ..self.settings.server.clone() };
                self.use_server(server)
            }
            Message::SetServerOnDevice(false) => {
                // Only shows the fields: there may be no address yet to connect to.
                self.server_form_mut();
                Task::none()
            }
            Message::SetRemoteServerUrl(u) => {
                self.server_form_mut().server_url = u;
                Task::none()
            }
            Message::SetRemoteServerToken(t) => {
                self.server_form_mut().token = t;
                Task::none()
            }
            Message::ApplyServerSettings => {
                let server = self.server_form_mut().clone();
                if let Err(err) = server.url("/") {
                    self.show_toast(err);
                    return Task::none();
                }
                self.use_server(server)
            }
            Message::ServerAnswered { server, res } => {
                if server != self.settings.server {
                    return Task::none();
                }
                match &res {
                    Ok(_) if server.on_device => self.show_toast("Connected through this PC."),
                    Ok(_) => self.show_toast("Connected to the server."),
                    Err(err) => self.show_toast(err.clone()),
                }
                self.update_inner(Message::StatusLoaded(res))
            }
            Message::RelayStatusLoaded(res) => {
                match res {
                    Ok(st) => self.set_relay_status(st),
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::ToggleRelay(enabled) => {
                let b = self.backend.clone();
                let host = Some(self.relay_host_input.clone());
                let port = self.relay_port_input.trim().parse::<u16>().ok();
                let custom = Some(self.relay_custom_url_input.trim().to_string());
                Task::perform(
                    async move {
                        b.relay_configure_async(enabled, host, port, custom, Some(false))
                            .await
                    },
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
                let b = self.backend.clone();
                let enabled = self.relay_status.as_ref().is_some_and(|r| r.enabled);
                let host = Some(self.relay_host_input.clone());
                let port = self.relay_port_input.trim().parse::<u16>().ok();
                let custom = Some(self.relay_custom_url_input.trim().to_string());
                Task::perform(
                    async move {
                        b.relay_configure_async(
                            enabled,
                            host,
                            port,
                            custom,
                            Some(regenerate_token),
                        )
                        .await
                    },
                    Message::RelayStatusLoaded,
                )
            }
            Message::SelectRelayUrl(url) => {
                let b = self.backend.clone();
                let url_clone = url.clone();
                Task::perform(
                    async move {
                        let res = b.relay_qr_async(&url_clone).await;
                        (url_clone, res)
                    },
                    |(url, res)| Message::RelayQrLoaded { url, res },
                )
            }
            Message::SetEcoTrayMode(v) => {
                self.settings.eco_tray_mode = v;
                self.save_settings();
                Task::none()
            }
            Message::SetAutostart(v) => {
                self.settings.autostart = v;
                self.save_settings();
                if let Err(err) = self.backend.set_autostart(v, self.settings.start_minimized) {
                    self.show_toast(err);
                }
                Task::none()
            }
            Message::SetStartMinimized(v) => {
                self.settings.start_minimized = v;
                self.save_settings();
                if self.settings.autostart {
                    if let Err(err) = self.backend.set_autostart(true, v) {
                        self.show_toast(err);
                    }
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
                    let b = self.backend.clone();
                    return Task::perform(
                        async move { ("Startup log".to_string(), b.startup_log_async().await) },
                        |(title, content)| Message::DebugLogLoaded { title, content },
                    );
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
            Message::ClearDebugLog(kind) => {
                let path = match kind.as_str() {
                    "call" => "/api/debug/call-log",
                    "replay" => "/api/debug/replay-log",
                    "socket" => "/api/debug/socket-log",
                    _ => return Task::none(),
                };
                self.debug_log_text.clear();
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                Task::perform(
                    async move {
                        b.request_empty(&s, "DELETE", path, None)
                            .await
                            .map(|_| "Debug log cleared.".to_string())
                    },
                    Message::ActionResult,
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
                // Drop decoded pictures (those on screen are fetched again) and the backend RAM cache.
                self.pictures.clear();
                self.image_inflight.clear();
                self.image_failed.clear();
                self.backend.media_cache.clear_memory();

                let b = self.backend.clone();
                Task::perform(
                    async move { b.clear_media_cache_async().await },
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
            Message::ImageLoaded { url, link, max_side, picture } => {
                match picture {
                    Ok(decoded) => {
                        self.image_inflight.remove(&url);
                        self.image_failed.remove(&url);
                        if self.active_thread_uses_media_url(&url) {
                            self.chat_media_gen = self.chat_media_gen.wrapping_add(1);
                        }
                        self.pictures.insert(url, decoded);
                    }
                    Err(err) => {
                        tracing::debug!("Picture failed to load ({link}): {err}");
                        if link == url {
                            if let Some(other) = self.other_picture_url(&url) {
                                return self.load_picture(url, other, max_side);
                            }
                        }
                        self.image_inflight.remove(&url);
                        let failure = self.image_failed.entry(url).or_default();
                        if let Some(delay) = failure.count(max_side, Instant::now()) {
                            return Task::perform(tokio::time::sleep(delay), |()| Message::ImageRetryDue);
                        }
                    }
                }
                Task::none()
            }
            Message::ImageRetryDue => Task::none(),
            // ---- Inline voice note playback ----
            Message::ToggleVoicePlayback {
                msg_id,
                url,
                duration_ms,
            } => {
                if self.backend.voice_player.toggle_pause_if_active(&msg_id) {
                    return Task::none();
                }
                if url.trim().is_empty() {
                    self.show_toast("Voice note has no audio URL.");
                    return Task::none();
                }
                let gen = self
                    .backend
                    .voice_player
                    .begin_loading(msg_id.clone(), duration_ms);
                let cache = std::sync::Arc::clone(&self.backend.media_cache);
                let player = std::sync::Arc::clone(&self.backend.voice_player);
                let preferred_out = self.settings.output_device.clone();
                Task::perform(
                    async move {
                        let bytes = match cache.fetch_bytes(&url).await {
                            Ok(b) => b,
                            Err(e) => {
                                player.fail_loading(gen);
                                return Err(format!("Failed to fetch voice note: {e}"));
                            }
                        };
                        let ext = crate::backend::voice_player::infer_audio_extension(&url)
                            .map(str::to_string);
                        let decoded = tokio::task::spawn_blocking(move || {
                            crate::backend::voice_player::decode_audio_bytes(
                                &bytes,
                                ext.as_deref(),
                            )
                        })
                        .await
                        .map_err(|e| format!("Voice decoder task failed: {e}"))
                        .and_then(|r| r);
                        match decoded {
                            Ok(audio) => {
                                if let Err(e) =
                                    player.play_decoded(gen, msg_id, audio, preferred_out.as_deref())
                                {
                                    player.fail_loading(gen);
                                    return Err(e);
                                }
                                Ok(())
                            }
                            Err(e) => {
                                player.fail_loading(gen);
                                cache.forget(&url);
                                Err(e)
                            }
                        }
                    },
                    Message::VoicePlaybackResult,
                )
            }
            Message::VoicePlaybackResult(res) => {
                if let Err(err) = res {
                    self.show_toast(err);
                }
                Task::none()
            }
            Message::StopVoicePlayback => {
                self.backend.voice_player.stop();
                Task::none()
            }
            Message::CycleVoiceSpeed => {
                self.backend.voice_player.cycle_speed();
                Task::none()
            }
            Message::SeekVoicePlayback { msg_id, fraction } => {
                self.backend.voice_player.seek_fraction(&msg_id, fraction);
                Task::none()
            }

            // ---- In-app GitHub Releases auto-updater ----
            Message::CheckForUpdates => self.start_update_check(false),
            Message::AutoCheckForUpdates => {
                use crate::backend::updater::UpdateState;
                // Leave a running check, a download or a ready update alone. `Available` means
                // an earlier background download failed, so try again.
                if self.demo
                    || !self.settings.auto_update
                    || !matches!(
                        self.update_state,
                        UpdateState::Idle
                            | UpdateState::UpToDate { .. }
                            | UpdateState::Available(_)
                            | UpdateState::Error(_)
                    )
                {
                    return Task::none();
                }
                self.start_update_check(true)
            }
            Message::UpdateChecked { res, auto } => {
                use crate::backend::updater::{prune_updates, UpdateState, CURRENT_VERSION};
                match res {
                    Ok(info) if info.has_update => {
                        if self.settings.auto_update && info.download_url.is_some() {
                            if !auto {
                                self.show_toast(format!("Downloading Zalỏ v{}…", info.version));
                            }
                            return self.start_update_download(info, auto);
                        }
                        if !auto {
                            self.show_toast(format!("Update available: v{}", info.version));
                        }
                        self.update_state = UpdateState::Available(info);
                    }
                    Ok(info) => {
                        if !auto {
                            self.show_toast(format!("You're up to date (v{CURRENT_VERSION})"));
                        }
                        self.update_state = UpdateState::UpToDate { latest_version: info.version };
                        // Drop downloads left over from an update that's now installed.
                        tokio::task::spawn_blocking(|| prune_updates(None));
                    }
                    Err(err) if auto => {
                        tracing::info!("Background update check failed: {err}");
                        self.update_state = UpdateState::Idle;
                    }
                    Err(err) => {
                        self.show_toast(err.clone());
                        self.update_state = UpdateState::Error(err);
                    }
                }
                Task::none()
            }
            Message::DownloadUpdate => match &self.update_state {
                crate::backend::updater::UpdateState::Available(info) => {
                    let info = info.clone();
                    self.start_update_download(info, false)
                }
                _ => Task::none(),
            },
            Message::UpdateDownloaded { info, auto, res } => {
                use crate::backend::updater::UpdateState;
                match res {
                    Ok(update) => {
                        let version = info.version.clone();
                        if update.installs_automatically() {
                            self.show_toast(format!(
                                "Zalỏ v{version} is ready. Restart to update."
                            ));
                        } else if let crate::backend::updater::InstallMethod::Manual { reason } =
                            &update.method
                        {
                            self.show_toast(format!("Downloaded Zalỏ v{version}. {reason}"));
                        }
                        self.update_state = UpdateState::ReadyToInstall { version, update };
                    }
                    Err(err) if auto => {
                        tracing::info!("Background update download failed: {err}");
                        self.update_state = UpdateState::Available(*info);
                    }
                    Err(err) => {
                        self.show_toast(err.clone());
                        self.update_state = UpdateState::Error(err);
                    }
                }
                Task::none()
            }
            Message::LaunchUpdate => {
                use crate::backend::updater::{open_manual_update, UpdateState};
                if self.demo {
                    self.show_toast("Demo mode doesn't install updates");
                    return Task::none();
                }
                // Restarting would hang up.
                if self.active_call.is_some() {
                    self.show_toast("Finish your call first, then restart to update");
                    return Task::none();
                }
                let UpdateState::ReadyToInstall { version, update } = &self.update_state else {
                    return Task::none();
                };
                if !update.installs_automatically() {
                    match open_manual_update(update) {
                        Ok((msg, quit)) => {
                            self.show_toast(msg);
                            if quit && self.backend.is_daemon_mode() {
                                return self.quit_app();
                            }
                        }
                        Err(err) => self.show_toast(err),
                    }
                    return Task::none();
                }
                let update = update.clone();
                self.update_state = UpdateState::Installing { version: version.clone() };
                let work = self.backend.work.clone();
                Task::perform(
                    async move {
                        let _work = work.begin();
                        tokio::task::spawn_blocking(move || {
                            crate::backend::updater::apply_update(&update)
                        })
                        .await
                        .map_err(|e| format!("Update task failed: {e}"))?
                    },
                    Message::UpdateApplied,
                )
            }
            Message::UpdateApplied(res) => match res {
                Ok(()) => {
                    self.show_toast("Restarting Zalỏ to finish the update…");
                    self.quit_app()
                }
                Err(err) => {
                    self.tell_failure(err.clone(), None);
                    self.update_state = crate::backend::updater::UpdateState::Error(err);
                    Task::none()
                }
            },
            Message::SetAutoUpdate(v) => {
                self.settings.auto_update = v;
                self.save_settings();
                if v {
                    return Task::done(Message::AutoCheckForUpdates);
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
                    Err(err) => self.tell_failure(err, None),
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

            // ---- 2-process daemon synchronization ----
            Message::DaemonBootstrapLoaded(res) => match res {
                Ok(boot) => {
                    self.restoring_backup = false;
                    self.daemon_disconnected = false;
                    self.adopt_settings(boot.settings);
                    if let Ok(cp) = serde_json::from_value::<CorePrefs>(boot.core_prefs) {
                        self.core_prefs = cp;
                    }
                    if let Some(st) = boot.relay_status {
                        self.set_relay_status(st);
                    }
                    self.scheduled_items =
                        serde_json::from_value(boot.scheduled).unwrap_or_default();
                    self.reminder_items =
                        serde_json::from_value(boot.reminders).unwrap_or_default();

                    // The daemon pushes this too, but not one of an older version.
                    let presence = &self.backend.presence;
                    if *presence.watch_concealed().borrow() == ConcealedChats::Unknown {
                        presence.set_concealed(boot.concealed_chats.unwrap_or(ConcealedChats::Unavailable));
                    }
                    let concealed = self.follow_concealed_chats();

                    // Reconcile RAM-only app lock state carried across GUI exits/respawns.
                    let first = !std::mem::replace(&mut self.daemon_bootstrapped, true);
                    let lock_settled = std::mem::replace(&mut self.lock_settled, true);
                    if !self.settings.app_lock_configured() {
                        self.app_locked = false;
                    } else if !lock_settled {
                        let elapsed_ms = now_ms().saturating_sub(boot.lock_state.last_activity_ms);
                        let timeout_ms =
                            (self.settings.app_lock_timeout_secs as i64).saturating_mul(1000);
                        let timed_out = timeout_ms > 0 && elapsed_ms >= timeout_ms;
                        self.app_locked = boot.lock_state.explicitly_locked
                            || !boot.lock_state.ever_unlocked
                            || timed_out;
                        if !self.app_locked {
                            self.last_activity_ms = now_ms();
                        }
                        self.open_if_nothing_unlocks();
                    }

                    let Ok(status) = serde_json::from_value::<SessionStatus>(boot.status) else {
                        self.core_error = boot.status_error;
                        return concealed;
                    };
                    let (just_logged_in, mut tasks) = self.set_status(status);
                    tasks.push(concealed);
                    if self.status.is_logged_in() {
                        tasks.push(match serde_json::from_value::<Vec<ThreadSummary>>(boot.threads) {
                            Ok(threads) => Task::done(Message::ThreadsLoaded(Ok(threads))),
                            Err(_) => self.fetch_threads_task(),
                        });
                        if let Ok(list) = serde_json::from_value::<LabelList>(boot.labels) {
                            self.set_labels(list.labels);
                        }
                        if just_logged_in || !first {
                            tasks.push(self.fetch_friends_task());
                            tasks.push(self.fetch_friend_requests_task());
                        }
                        if let Some(active) = self.active_thread.clone() {
                            tasks.push(self.fetch_messages_task(active, None));
                        }
                    }
                    Task::batch(tasks)
                }
                Err(err) => {
                    self.restoring_backup = false;
                    // No answer about the lock either, so it stays on.
                    self.lock_settled = true;
                    self.core_error = Some(err);
                    self.fetch_status_task()
                }
            },
            Message::ScheduledListLoaded(res) => {
                match res {
                    Ok(v) => {
                        self.scheduled_items = serde_json::from_value(v).unwrap_or_default();
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::RemindersListLoaded(res) => {
                match res {
                    Ok(v) => {
                        self.reminder_items = serde_json::from_value(v).unwrap_or_default();
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::RelayQrLoaded { url, res } => {
                match res {
                    Ok(qr) => {
                        if let Some(st) = &mut self.relay_status {
                            st.selected_url = url;
                            st.pairing_uri = qr.pairing_uri;
                            st.qr_svg = qr.qr_svg;
                        }
                    }
                    Err(err) => self.show_toast(err),
                }
                Task::none()
            }
            Message::CoreRestarted(res) => {
                match res {
                    Ok(_) => self.show_toast("Embedded core restarted."),
                    Err(err) => self.show_toast(format!("Restart failed: {err}")),
                }
                self.fetch_status_task()
            }
            Message::ResyncAfterLag => {
                // Any event may be among the missed ones: a new status, a call or an upload that ended.
                self.upload_progress_by_thread.clear();
                let call = self.backend.presence.call_event();
                let mut tasks = vec![self.fetch_status_task(), self.handle_zalo_raw(&call)];
                if let Some(active) = self.active_thread.clone() {
                    tasks.push(self.fetch_messages_task(active, None));
                }
                Task::batch(tasks)
            }
            Message::SystemAccentLoaded(hex) => {
                self.system_accent_hex = hex;
                Task::none()
            }
            Message::AudioDevicesLoaded { inputs, outputs } => {
                self.input_devices = inputs;
                self.output_devices = outputs;
                Task::none()
            }
            Message::FinishQuit => {
                self.backend.stop_local_core_if_owned();
                self._tray = None;
                Task::effect(Effect::Quit)
            }
        }
    }

    /// Saves one preference. The others are left out, so that copies here that are out of date (or
    /// were never loaded) aren't written over the real ones.
    fn save_core_pref_task(&self, key: &'static str, value: bool) -> Task<Message> {
        let b = self.backend.clone();
        let s = self.settings.server.clone();
        Task::perform(
            async move {
                b.request_json::<CorePrefs>(&s, "PUT", "/api/prefs", Some(json!({ key: value })))
                    .await
            },
            Message::CorePrefSaved,
        )
    }

    /// If the message immediately following `finished_msg_id` in the open chat is another
    /// non-recalled voice message with a playable URL, returns a `ToggleVoicePlayback` message
    /// so consecutive voice notes auto-play seamlessly.
    fn find_next_voice_message(&self, finished_msg_id: &str) -> Option<Message> {
        let active = self.active_thread.as_ref()?;
        let msgs = self.messages_by_thread.get(&active.key())?;
        let idx = msgs.iter().position(|m| m.id == finished_msg_id)?;
        let next = msgs.get(idx + 1)?;
        if next.recalled {
            return None;
        }
        let att = next.attachment.as_ref()?;
        if att.kind.as_deref() != Some("voice") {
            return None;
        }
        let url = att
            .remote_href()
            .or_else(|| att.remote_thumb())
            .map(str::to_string)?;
        let duration_ms = att.duration.unwrap_or(0).max(0) as u64;
        Some(Message::ToggleVoicePlayback {
            msg_id: next.id.clone(),
            url,
            duration_ms,
        })
    }
}

/// Compacts all Windows process heaps so freed memory segments are decommitted back to the OS
/// (lowering **Commit Size**), then trims untouched pages from the **Working Set**.
fn trim_working_set() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn GetProcessHeap() -> isize;
            fn GetProcessHeaps(number_of_heaps: u32, process_heaps: *mut isize) -> u32;
            fn HeapCompact(h_heap: isize, dw_flags: u32) -> usize;
            fn SetProcessWorkingSetSize(process: isize, minimum: usize, maximum: usize) -> i32;
        }
        // SAFETY: Standard Win32 kernel32 calls on this process's own heaps & pseudo-handle.
        unsafe {
            let count = GetProcessHeaps(0, std::ptr::null_mut());
            if count > 0 && count <= 256 {
                let mut heaps = vec![0isize; count as usize];
                let got = GetProcessHeaps(count, heaps.as_mut_ptr());
                for &h in heaps.iter().take(got as usize) {
                    if h != 0 {
                        HeapCompact(h, 0);
                    }
                }
            } else {
                let h = GetProcessHeap();
                if h != 0 {
                    HeapCompact(h, 0);
                }
            }
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
    // glibc: return freed heap pages (top of heap and free chunks) to the kernel, lowering RSS.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim has no preconditions; it only releases unused allocator memory.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// The core answered a request with "no such thing".
fn is_not_found(err: &str) -> bool {
    err.starts_with("HTTP 404")
}

/// What the end of a call we placed says when nobody picked up, by the core's `act`. Nothing when we
/// ended it ourselves.
fn unanswered_reason(act: &str) -> Option<&'static str> {
    match act {
        "declined" => Some("They declined the call."),
        "busy" => Some("They're in another call."),
        "no_answer" => Some("No answer."),
        "unreachable" => Some("Couldn't reach them."),
        "failed" => Some("The call failed."),
        _ => None,
    }
}

/// The core takes files up to this size.
const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Sends the file at `path` to `chat` as an attachment called `name`.
async fn send_file(
    backend: &DesktopBackend,
    server: &ServerSettings,
    chat: &ThreadRef,
    name: &str,
    path: &Path,
) -> Result<(), String> {
    let file = tokio::fs::metadata(path).await.map_err(|err| err.to_string())?;
    if file.is_dir() {
        return Err("folders can't be sent.".to_string());
    }
    if file.len() > MAX_FILE_BYTES {
        return Err("files can be at most 100 MB.".to_string());
    }
    // Zalo only takes names with an extension.
    let name = match name.rsplit_once('.') {
        Some((_, extension)) if !extension.is_empty() => name.to_string(),
        _ => format!("{}.bin", name.trim_end_matches('.')),
    };
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("name", &name).finish();
    let endpoint = format!("/api/threads/{}/{}/attachments?{query}", chat.kind, chat.id);
    backend.upload_file(server, &endpoint, guess_content_type(&name), path).await.map(|_| ())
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

/// Ensures messages authored by the logged-in user are marked `is_self = true` even when Zalo's
/// group history endpoint returns the real `own_id` instead of `"0"`.
fn normalize_own_message(msg: &mut ChatMessage, own_id: Option<&str>) {
    if !msg.is_self {
        if let Some(oid) = own_id {
            if !oid.is_empty() && msg.from_id == oid {
                msg.is_self = true;
            }
        }
    }
}

/// A delay typed in minutes, at least one and at most a year.
fn delay_minutes(typed: &str, default: i64) -> i64 {
    typed.trim().parse().unwrap_or(default).clamp(1, 366 * 24 * 60)
}

/// The core forwards a message to at most this many chats per request.
const MAX_FORWARD_TARGETS: usize = 20;

/// What to say after doing something to `total` items one by one, some of which may have failed.
/// `verb` completes "3 of 5 not …".
fn batch_outcome(done: &str, verb: &str, total: usize, errors: &[String]) -> Result<String, String> {
    match errors {
        [] => Ok(done.to_string()),
        [err, ..] if total == 1 => Err(format!("Not {verb}: {err}")),
        [err, ..] => Err(format!("{} of {total} not {verb}: {err}", errors.len())),
    }
}

/// Removes an optimistic `pending-*` placeholder when the matching echoed message from Zalo
/// arrives (same trimmed text), preventing duplicate outgoing bubbles. `check_time`: also only if
/// it was sent within 30s of it, for a message that may just as well be an old one with that text.
/// Returns the id of the placeholder.
fn reconcile_pending_placeholder(
    list: &mut Vec<ChatMessage>,
    incoming: &ChatMessage,
    check_time: bool,
) -> Option<String> {
    let target_text = incoming.text.trim();
    let href = incoming.attachment.as_ref().and_then(|a| a.href.as_deref());
    let pos = list.iter().position(|m| {
        m.is_self
            && m.id.starts_with("pending-")
            && (!check_time || (m.ts - incoming.ts).abs() <= 30_000)
            && (m.text.trim() == target_text || href.is_some_and(|href| same_link(href, &m.text)))
    })?;
    Some(list.remove(pos).id)
}

/// Whether two links lead to the same place; Zalo returns `https://example.com` with a slash added.
fn same_link(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    a == b || matches!((url::Url::parse(a), url::Url::parse(b)), (Ok(a), Ok(b)) if a == b)
}

/// `page` is a chat's newest messages, a full page of them. Loaded messages older than all of them
/// may have others missing in between, received while this app was offline: unless they reach into
/// the page, they are dropped, to be loaded again by scrolling up. Returns whether any were.
fn drop_history_before_gap(loaded: &mut Vec<ChatMessage>, page: &[ChatMessage]) -> bool {
    let Some(first) = page.first() else {
        return false;
    };
    if loaded.iter().any(|m| m.id == first.id) {
        return false;
    }
    let before = loaded.len();
    loaded.retain(|m| m.id.starts_with("pending-") || (m.ts, m.id.as_str()) > (first.ts, first.id.as_str()));
    loaded.len() != before
}

/// Builds the JSON payload for `PUT /api/threads/{kind}/{id}/messages/{msgId}/reaction`.
///
/// `zalo-server` rejects a reaction that isn't one of Zalo's own keys unless `"custom": true` is
/// sent, and sends anything marked custom as literal text. So every key it knows goes out plain
/// (not just the quick six: a tap on someone's 😘 is `kiss`), and everything else as custom.
fn reaction_request_payload(reaction: &str, custom: bool) -> Value {
    let trimmed = reaction.trim();
    if !trimmed.is_empty() && (custom || !crate::models::is_standard_reaction(trimmed)) {
        json!({ "reaction": trimmed, "custom": true })
    } else {
        json!({ "reaction": trimmed })
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use crate::models::Attachment;

    #[test]
    fn active_thread_uses_media_url_only_for_displayed_attachments() {
        let active = ThreadRef { kind: "user".into(), id: "42".into() };
        let other = ThreadRef { kind: "group".into(), id: "42".into() };
        let photo = |url: &str| ChatMessage {
            attachment: Some(Attachment {
                kind: Some("photo".into()),
                thumb: Some(url.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let url = "https://cdn.example/active.jpg";
        let background = "https://cdn.example/background.jpg";
        let messages = HashMap::from([
            (active.key(), vec![ChatMessage::default(), photo(url)]),
            (other.key(), vec![photo(background)]),
        ]);

        let cache = Memo::default();
        let uses = |thread, url| active_thread_uses_media_url(&cache, 1, thread, &messages, url);
        assert!(uses(Some(&active), url));
        assert!(!uses(Some(&active), background));
        assert!(!uses(Some(&active), "avatar"));
        assert!(!uses(None, url));
        assert!(uses(Some(&other), background));
        assert!(!uses(Some(&other), url));
    }

    #[test]
    fn media_index_tracks_replaced_stickers_and_video_previews() {
        let active = ThreadRef::new("user", "42");
        let cache = MediaUrls::default();
        let sticker = "https://cdn.example/sticker.png";
        let video = "https://cdn.example/video.jpg";
        let media = |kind: &str, url: &str| ChatMessage {
            attachment: Some(Attachment {
                kind: Some(kind.into()),
                thumb: Some(url.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut messages = HashMap::from([(active.key(), vec![media("sticker", sticker)])]);
        assert!(active_thread_uses_media_url(&cache, 1, Some(&active), &messages, sticker));
        messages.insert(active.key(), vec![media("video", video)]);
        assert!(!active_thread_uses_media_url(&cache, 2, Some(&active), &messages, sticker));
        assert!(active_thread_uses_media_url(&cache, 2, Some(&active), &messages, video));
    }

    #[test]
    fn request_threads_refresh_queues_one_follow_up_per_burst() {
        let mut refresh = WsRefreshes::default();
        assert!(refresh.start_threads());
        for _ in 0..8 {
            assert!(!refresh.start_threads());
        }
        assert!(refresh.finish_threads());
        assert!(refresh.start_threads());
        // Another burst during the follow-up still gets a final refresh.
        assert!(!refresh.start_threads());
        assert!(refresh.finish_threads());
        assert!(refresh.start_threads());
        assert!(!refresh.finish_threads());
        assert!(refresh.start_threads());
    }

    #[test]
    fn request_messages_refresh_coalesces_independently_per_thread() {
        let mut refresh = WsRefreshes::default();
        let a = ThreadRef::new("user", "42");
        let b = ThreadRef::new("group", "42");
        assert!(refresh.start_messages(&a));
        for _ in 0..8 {
            assert!(!refresh.start_messages(&a));
        }
        assert!(refresh.start_messages(&b));
        assert!(!refresh.finish_messages(&b));
        assert!(refresh.finish_messages(&a));
        assert!(refresh.start_messages(&a));
        assert!(!refresh.finish_messages(&a));
        assert!(refresh.messages.is_empty());
    }
}

#[cfg(test)]
mod reaction_tests {
    use super::*;

    #[test]
    fn reaction_payload_sets_custom_flag_for_non_presets_and_custom_input() {
        assert_eq!(
            reaction_request_payload("heart", false),
            json!({ "reaction": "heart" })
        );
        assert_eq!(
            reaction_request_payload("", false),
            json!({ "reaction": "" })
        );
        assert_eq!(
            reaction_request_payload("🔥", true),
            json!({ "reaction": "🔥", "custom": true })
        );
        // Clicking an existing custom reaction chip (custom=false) still sets custom=true.
        assert_eq!(
            reaction_request_payload("🔥", false),
            json!({ "reaction": "🔥", "custom": true })
        );
        // Typing literal "heart" in the custom reaction box sends custom=true (text reaction).
        assert_eq!(
            reaction_request_payload("heart", true),
            json!({ "reaction": "heart", "custom": true })
        );
        // "cry" is zalo-server's preset key for 😭.
        assert_eq!(
            reaction_request_payload("cry", false),
            json!({ "reaction": "cry" })
        );
    }

    #[test]
    fn normalizes_own_group_messages_and_reconciles_pending_placeholders() {
        let mut msg = ChatMessage {
            id: "real-1".into(),
            thread_id: "g1".into(),
            thread_kind: "group".into(),
            from_id: "me123".into(),
            is_self: false,
            text: "Hello group!".into(),
            ts: 1_700_000_005_000,
            ..Default::default()
        };
        normalize_own_message(&mut msg, Some("me123"));
        assert!(msg.is_self);

        let pending = ChatMessage {
            id: "pending-1-1".into(),
            thread_id: "g1".into(),
            thread_kind: "group".into(),
            is_self: true,
            text: "Hello group!".into(),
            ts: 1_700_000_000_000,
            ..Default::default()
        };
        let mut list = vec![pending];
        reconcile_pending_placeholder(&mut list, &msg, true);
        assert!(list.is_empty());
    }

    #[test]
    fn a_sent_link_is_recognized_in_zalos_spelling() {
        assert!(same_link("https://Example.com/", " https://example.com"));
        assert!(same_link("https://example.com/a?b=1", "https://example.com/a?b=1"));
        assert!(!same_link("https://example.com/a", "https://example.com/b"));
        assert!(!same_link("", "https://example.com"));
    }

    #[test]
    fn delays_stay_between_a_minute_and_a_year() {
        assert_eq!(delay_minutes(" 45 ", 30), 45);
        assert_eq!(delay_minutes("", 30), 30);
        assert_eq!(delay_minutes("-5", 30), 1);
        assert_eq!(delay_minutes("9000000000000000000", 30), 366 * 24 * 60);
    }
}
