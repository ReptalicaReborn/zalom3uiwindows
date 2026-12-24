//! The controller: `ZaloApp::update` and the backend tasks it starts.
//!
//! An Elm-style state machine (message in, state changed, follow-up [`Task`] out), carried over
//! from the iced version. [`Task`] is the GPUI shim in `runtime.rs` with the same API, so this logic
//! is framework-independent apart from the few window [`Effect`]s.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use serde_json::{json, Value};

use super::runtime::{Effect, Task};
use super::*;
use crate::backend::tray::{spawn_exit_watchdog, TrayCommand};
use crate::backend::BackendEvent;
use crate::models::{
    ActiveCall, BoardNoteItem, ChatLabel, ChatMessage, CorePrefs, FoundUser, FriendRequest,
    GroupLinkInfo, GroupMember, HistorySyncStatus, MessageSearchHit, Person, PollDetail,
    QuickReplyTemplate, SavedMessage, SessionStatus, StickerInfo, ThreadMessagesResponse,
    ThreadRef, ThreadSummary,
};
use crate::utils::{format_bytes, now_ms, sha256_hex};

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
            .filter_map(|msg| msg.attachment.as_ref()?.display_image_url())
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
        if self.backend.is_daemon_mode() {
            let b = self.backend.clone();
            let s = self.settings.clone();
            let lock = self.settings_save_lock.clone();
            let inflight = self.settings_save_inflight.clone();
            inflight.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let _guard = lock.lock().await;
                if let Err(err) = b.save_desktop_settings_async(s).await {
                    tracing::warn!("Failed to persist settings via daemon: {err}");
                }
                inflight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        } else if let Err(err) = self.backend.save_desktop_settings(&self.settings) {
            tracing::warn!("Failed to persist settings: {err}");
        }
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

    /// Exits only the GUI process in 2-process daemon mode (flushing drafts & lock state to the
    /// daemon first), leaving the headless tray daemon running at < 15 MB Commit Size.
    pub(crate) fn exit_gui_process(&mut self) -> Task<Message> {
        self.backend.voice_player.stop();
        self.backend.call_media.stop_call_media();
        let _ = self.backend.call_media.stop_voice_recording();
        self.backend.set_call_active(false);
        self.backend.set_window_focused(false);
        let b = self.backend.clone();
        let dirty = std::mem::take(&mut self.drafts_dirty);
        let settings = self.settings.clone();
        let lock_state = crate::backend::daemon_ipc::AppLockState {
            explicitly_locked: self.app_locked,
            ever_unlocked: !self.app_locked,
            last_activity_ms: self.last_activity_ms,
        };
        spawn_exit_watchdog(Duration::from_secs(3));
        Task::perform(
            async move {
                if dirty {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(1200),
                        b.save_desktop_settings_async(settings),
                    )
                    .await;
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    b.push_lock_state_async(lock_state),
                )
                .await;
            },
            |_| Message::FinishQuit,
        )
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

    /// Quits the app: stops call media, flushes and stops the core (or signals daemon Quit All in
    /// 2-process mode), removes the tray icon, and quits GPUI's event loop directly.
    pub(crate) fn quit_app(&mut self) -> Task<Message> {
        self.flush_drafts_if_dirty();
        self.backend.voice_player.stop();
        self.backend.call_media.stop_call_media();
        let _ = self.backend.call_media.stop_voice_recording();
        self.backend.set_call_active(false);
        if self.backend.is_daemon_mode() {
            let b = self.backend.clone();
            spawn_exit_watchdog(Duration::from_secs(5));
            return Task::perform(
                async move {
                    let _ = tokio::time::timeout(Duration::from_secs(2), b.quit_daemon_async())
                        .await;
                },
                |_| Message::FinishQuit,
            );
        }
        self.backend.stop_local_core_if_owned();
        self._tray = None;
        spawn_exit_watchdog(Duration::from_secs(5));
        Task::effect(Effect::Quit)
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
        let mut changed = false;
        for t in self.threads.iter_mut().filter(|t| t.kind == kind && t.id == id) {
            changed |= t.unread != 0;
            t.unread = 0;
        }
        if changed {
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

    /// Marks the open chat read when the user can actually see it, clearing its badge at once.
    /// Not while a saved session is still reconnecting: Zalo can't be sent the "seen" receipt then,
    /// and marking it read would drop that receipt for good (Android waits the same way).
    pub(crate) fn mark_open_chat_read(&mut self) -> Option<Task<Message>> {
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
    pub(crate) fn read_open_chat_if_unread(&mut self) -> Task<Message> {
        let has_unread = self.active_thread.as_ref().is_some_and(|a| {
            self.threads.iter().any(|t| t.kind == a.kind && t.id == a.id && t.unread > 0)
        });
        if has_unread {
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
        let call_clock = self.active_call.as_ref().is_some_and(|c| c.state == "connected");
        let voice_active = {
            let snap = self.backend.voice_player.snapshot();
            snap.playing || snap.loading
        };
        if self.toast.is_some() || typing || self.recording_voice || call_clock || voice_active {
            return Some(Duration::from_secs(1));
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

    /// Locks the app. With `offer_hello`, Windows Hello prompts by itself once the window is in front.
    pub(crate) fn lock_app(&mut self, offer_hello: bool) {
        self.app_locked = true;
        self.pin_input.clear();
        self.pin_error = None;
        self.hello_prompted = !offer_hello;
    }

    fn unlock_app(&mut self) -> Task<Message> {
        self.app_locked = false;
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

    /// Back from the tray: fetch the pictures now on screen that `release_memory_for_tray` dropped.
    pub(crate) fn reload_images_on_screen(&mut self) -> Task<Message> {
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
        let mut tasks: Vec<Task<Message>> = urls.iter().filter_map(|u| self.queue_image_fetch(u)).collect();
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
            async move { b.request_json::<Vec<ChatLabel>>(&s, "GET", "/api/labels", None).await },
            Message::LabelsLoaded,
        )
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

    /// Fetches a picture for drawing in the app (avatars, chat photos, stickers).
    pub(crate) fn queue_image_fetch(&mut self, url: &str) -> Option<Task<Message>> {
        self.queue_picture_fetch(url, pictures::MAX_SIDE)
    }

    /// Fetches a picture and decodes it off the UI thread, scaled to fit `max_side` pixels.
    pub(crate) fn queue_picture_fetch(&mut self, url: &str, max_side: u32) -> Option<Task<Message>> {
        // Nothing is drawn while hidden to the tray; `reload_images_on_screen` fetches on return.
        if self.hidden_to_tray
            || url.is_empty()
            || !(url.starts_with("http://") || url.starts_with("https://"))
            || !self.pictures.needs_fetch(url, max_side)
            || !self.image_inflight.insert(url.to_string())
        {
            return None;
        }
        self.image_failed.remove(url);
        let cache = self.backend.media_cache.clone();
        let url_owned = url.to_string();
        Some(Task::perform(
            async move {
                let picture = match cache.fetch_bytes(&url_owned).await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || pictures::decode(&bytes, max_side))
                        .await
                        .ok()
                        .flatten()
                        .ok_or_else(|| "Not a picture".to_string()),
                    Err(err) => Err(err),
                };
                (url_owned, picture)
            },
            |(url, picture)| Message::ImageLoaded { url, picture },
        ))
    }

    pub(crate) fn start_native_call_media(&self, call: &ActiveCall) {
        self.backend
            .call_media
            .set_preferred_input_device(self.selected_input_device.clone());
        self.backend
            .call_media
            .set_preferred_output_device(self.selected_output_device.clone());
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
            if let Some(u) = msg.attachment.as_ref().and_then(|a| a.display_image_url()) {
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
        let key = msg.thread_key();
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
        let list = self.messages_by_thread.entry(key).or_default();
        // If this is a real echo of our own message, replace any matching optimistic `pending-*`
        // placeholder so there is never a duplicate bubble.
        if msg.is_self && !msg.id.starts_with("pending-") {
            reconcile_pending_placeholder(list, &msg);
        }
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
        if !is_self
            && self.settings.notifications_enabled
            && !self.window_focused
            && !self.hidden_to_tray
        {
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

    fn clear_active_call(&mut self) -> Task<Message> {
        self.backend.call_media.stop_call_media();
        self.backend.set_call_active(false);
        self.active_call = None;
        self.call_video_frame = None;
        if self.exit_after_call && self.hidden_to_tray && self.backend.is_daemon_mode() {
            self.exit_after_call = false;
            return self.exit_gui_process();
        }
        Task::none()
    }

    pub(crate) fn handle_zalo_raw(&mut self, raw: &str) -> Task<Message> {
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
                        let avatar = self.status.own_avatar.clone()
                            .and_then(|url| self.queue_image_fetch(&url));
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
                            tasks.extend(avatar);
                            return Task::batch(tasks);
                        } else if let Some(fetch) = avatar {
                            return fetch;
                        }
                    }
                }
                Task::none()
            }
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
                let mut tasks = Vec::new();
                if let Some(msg_val) = val.get("message") {
                    if let Ok(msg) = serde_json::from_value::<ChatMessage>(msg_val.clone()) {
                        self.upsert_chat_message(msg, &mut tasks);
                    }
                }
                Task::batch(tasks)
            }
            "messages_updated" => {
                let mut tasks = Vec::new();
                if let Some(items) = val.get("messages").and_then(Value::as_array) {
                    for item in items {
                        if let Ok(msg) = serde_json::from_value::<ChatMessage>(item.clone()) {
                            self.upsert_chat_message(msg, &mut tasks);
                        }
                    }
                }
                Task::batch(tasks)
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
                    if done {
                        self.upload_progress_by_thread.remove(&key);
                    } else {
                        let upload_id = val
                            .get("uploadId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let sent = val.get("sent").and_then(Value::as_u64).unwrap_or(0);
                        let total = val.get("total").and_then(Value::as_u64).unwrap_or(0);
                        self.upload_progress_by_thread.insert(
                            key,
                            super::UploadProgressState {
                                upload_id,
                                sent,
                                total,
                                updated_at: now_ms(),
                            },
                        );
                    }
                }
                Task::none()
            }
            "call" => {
                if let Some(call_val) = val.get("call") {
                    if call_val.is_null() {
                        return self.clear_active_call();
                    }
                    let call_type = call_val.get("type").and_then(Value::as_str).unwrap_or("");
                    match call_type {
                        "ended" => {
                            let ended_id = call_val.get("callId").and_then(Value::as_str);
                            let matches_active = match (&self.active_call, ended_id) {
                                (Some(cur), Some(eid)) if !eid.is_empty() => cur.call_id == eid,
                                _ => true,
                            };
                            if matches_active {
                                return self.clear_active_call();
                            }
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
                            let inner = call_val.get("call").unwrap_or(call_val);
                            let call_id = inner
                                .get("callId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let caller_id = inner
                                .get("callerId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let caller_name = inner
                                .get("callerName")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .or_else(|| inner.get("displayName").and_then(Value::as_str))
                                .unwrap_or("Incoming call")
                                .to_string();
                            let video = inner.get("video").and_then(Value::as_bool).unwrap_or(false);
                            let already_answered = self.active_call.as_ref().is_some_and(|cur| {
                                cur.call_id == call_id
                                    && matches!(cur.state.as_str(), "connecting" | "connected")
                            });
                            if !call_id.is_empty() && !already_answered {
                                self.active_call = Some(ActiveCall {
                                    call_id,
                                    caller_id,
                                    caller_name,
                                    video,
                                    state: "incoming".to_string(),
                                    connected_at: None,
                                    outgoing: false,
                                    peer_muted: false,
                                    peer_camera_on: video,
                                });
                            }
                        }
                        _ => {
                            if let Ok(mut c) = serde_json::from_value::<ActiveCall>(call_val.clone()) {
                                if let Some(prev) = &self.active_call {
                                    if prev.call_id == c.call_id {
                                        c.peer_muted = prev.peer_muted;
                                        c.peer_camera_on = prev.peer_camera_on;
                                    }
                                }
                                let should_start = c.state == "connected"
                                    && !self.backend.call_media.is_active();
                                if should_start {
                                    self.start_native_call_media(&c);
                                }
                                self.active_call = Some(c);
                            }
                        }
                    }
                }
                Task::none()
            }
            "history_sync" => {
                if let Some(hs_val) = val.get("status").or_else(|| val.get("historySync")) {
                    if let Ok(hs) = serde_json::from_value::<HistorySyncStatus>(hs_val.clone()) {
                        if hs.imported > self.history_sync.imported || hs.state == "done" {
                            self.no_more_history_threads.clear();
                        }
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

    pub(crate) fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Noop => Task::none(),
            Message::Tick => {
                self.frame_count = self.frame_count.wrapping_add(1);
                self.housekeeping();
                if let Some(finished_id) = self.backend.voice_player.take_finished_msg_id() {
                    if let Some(next_voice) = self.find_next_voice_message(&finished_id) {
                        return Task::done(next_voice);
                    }
                }
                Task::none()
            }
            Message::WindowCloseRequested => {
                self.flush_drafts_if_dirty();
                if self.backend.is_daemon_mode() {
                    if self.settings.eco_tray_mode {
                        if self.active_call.is_some() || self.recording_voice {
                            self.exit_after_call = true;
                            self.hidden_to_tray = true;
                            self.show_toast(
                                "Call in progress — minimized; closing will resume after call ends.",
                            );
                            return Task::effect(Effect::HideToTray);
                        }
                        return self.exit_gui_process();
                    }
                    return self.quit_app();
                }
                if self.settings.eco_tray_mode && self._tray.is_some() {
                    self.hidden_to_tray = true;
                    Task::batch(vec![
                        Task::effect(Effect::HideToTray),
                        self.release_memory_for_tray(),
                    ])
                } else {
                    self.quit_app()
                }
            }
            Message::WindowFocusChanged(true) => {
                self.window_focused = true;
                self.exit_after_call = false;
                self.backend.set_window_focused(true);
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
                self.keyboard_modifiers = Modifiers::default();
                self.flush_drafts_if_dirty();
                self.backend.set_window_focused(false);
                Task::none()
            }
            Message::FileDropped(path) => {
                self.last_activity_ms = now_ms();
                if self.active_thread.is_some() {
                    Task::done(Message::UploadFileSelected(Some(path)))
                } else {
                    self.show_toast("Open a conversation first to drop files.");
                    Task::none()
                }
            }
            Message::KeyPressed { key, modifiers } => {
                self.keyboard_modifiers = modifiers;
                self.last_activity_ms = now_ms();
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
                    let in_chat_workspace = self.status.is_logged_in()
                        && !self.settings_open
                        && !self.app_locked
                        && self.active_modal.is_none();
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
                BackendEvent::CallVideoFrameReady => {
                    self.call_video_frame = self.backend.call_media.take_latest_video_frame();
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
                BackendEvent::ActivateWindow { .. } => self.show_window_from_tray(),
                BackendEvent::SettingsSynced(next) => {
                    if self
                        .settings_save_inflight
                        .load(std::sync::atomic::Ordering::SeqCst)
                        == 0
                    {
                        self.thread_items_changed();
                        self.settings = next;
                    }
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
                                tokio::time::sleep(Duration::from_millis(800)).await;
                                if crate::backend::daemon::probe_running_daemon(&root_dir)
                                    .await
                                    .is_none()
                                {
                                    if let Err(err) =
                                        crate::backend::daemon::spawn_daemon_process()
                                    {
                                        tracing::warn!(
                                            "Failed to auto-respawn background daemon: {err}"
                                        );
                                    }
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
                self.active_thread = None;
                self.thread_items_changed();
                self.threads.clear();
                self.messages_changed();
                self.messages_by_thread.clear();
                self.ws_refreshes = WsRefreshes::default();
                self.loading_older_threads.clear();
                self.no_more_history_threads.clear();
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
                if !self.settings.app_lock_pin_hash.is_empty()
                    && sha256_hex(&self.pin_input) == self.settings.app_lock_pin_hash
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
                // Locked with Windows Hello alone on a PC where it's gone: don't keep the user out.
                if self.app_locked && !self.app_lock_armed() {
                    self.app_locked = false;
                    self.show_toast(
                        "Windows Hello isn't available, so Zalỏ opened unlocked. Set an app PIN in Settings → Privacy.",
                    );
                }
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
                    Ok(list) => {
                        for t in &list {
                            if let Some(task) = self.queue_image_fetch(&t.avatar) {
                                tasks.push(task);
                            }
                        }
                        self.thread_items_changed();
                        self.threads = list;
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
                if let Ok(labels) = res {
                    self.thread_items_changed();
                    self.labels = labels;
                }
                Task::none()
            }
            Message::ToggleGlobalSearch => {
                self.search_open = !self.search_open;
                self.list_menu_open = false;
                if !self.search_open {
                    self.thread_items_changed();
                    self.search_query.clear();
                    self.search_hits.clear();
                    Task::none()
                } else {
                    // Like Android's SearchTopBar, the field takes focus as soon as it opens.
                    Task::focus_input(thread_list::GLOBAL_SEARCH_INPUT_ID)
                }
            }
            Message::ToggleListMenu => {
                self.list_menu_open = !self.list_menu_open;
                Task::none()
            }
            Message::GlobalSearchChanged(q) => {
                self.thread_items_changed();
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
                    self.thread_items_changed();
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
                self.chat_scrolled_up = false;
                self.chat_unread_below = 0;
                self.chat_list.set_follow_mode(gpui_kit::FollowMode::Tail);
                self.thread_menu_open = None;
                self.reply_to = None;
                self.expanded_msg_id = None;
                self.multi_select_mode = false;
                self.selected_msg_ids.clear();
                self.in_chat_search_open = false;
                self.in_chat_search_query.clear();
                self.in_chat_search_cursor = 0;
                self.composer_mentions.clear();
                self.composer_text = self.settings.drafts.get(&key).cloned().unwrap_or_default();
                self.group_rename_input = self
                    .threads
                    .iter()
                    .find(|t| t.kind == tref.kind && t.id == tref.id)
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
                self.chat_scrolled_up = false;
                self.chat_unread_below = 0;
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
                self.thread_items_changed();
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
                        incoming.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
                        let incoming_len = incoming.len();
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
                                    if let Some((kind, id)) = key.split_once(':') {
                                        let fallback_before =
                                            requested_before.map(|b| b.saturating_sub(1));
                                        self.loading_older_threads.insert(key.clone());
                                        tasks.push(self.fetch_messages_task(
                                            ThreadRef {
                                                kind: kind.to_string(),
                                                id: id.to_string(),
                                            },
                                            fallback_before,
                                        ));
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
                            if existing.is_empty() {
                                if incoming_len < 50 {
                                    self.no_more_history_threads.insert(key.clone());
                                }
                                *existing = incoming;
                            } else {
                                for m in &incoming {
                                    if m.is_self && !m.id.starts_with("pending-") {
                                        reconcile_pending_placeholder(existing, m);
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
                    Task::none()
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
                self.chat_list.scroll_to_end();
                self.chat_list.set_follow_mode(gpui_kit::FollowMode::Tail);
                self.chat_scrolled_up = false;
                self.chat_unread_below = 0;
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
            Message::ThreadInfoLoaded { key, mut info } => {
                // The disappearing-message timer is set here, not by the core: keep it.
                if let Some(old) = self.thread_info.get(&key) {
                    info.ttl_ms = old.ttl_ms;
                }
                self.thread_info.insert(key, info);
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
                        self.composer_mentions.clear();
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
                let picked_mentions = std::mem::take(&mut self.composer_mentions);
                self.thread_items_changed();
                self.settings.drafts.remove(&tref.key());
                self.drafts_dirty = false;
                self.save_settings();
                let orig_reply = self.reply_to.take();
                let quote_id = orig_reply.as_ref().map(|m| m.id.clone());
                let ttl_ms = self
                    .thread_info
                    .get(&tref.key())
                    .map(|i| i.ttl_ms)
                    .unwrap_or(0);

                let mentions = if tref.kind == "group" {
                    crate::utils::compute_utf16_mentions(&text, &picked_mentions)
                } else {
                    Vec::new()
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
                        text: r.text.clone(),
                    }),
                    mentions: mentions
                        .iter()
                        .map(|(uid, pos, len)| crate::models::Mention {
                            uid: uid.clone(),
                            pos: *pos,
                            len: *len,
                        })
                        .collect(),
                    ..Default::default()
                };
                if let Some(th) = self.threads.iter_mut().find(|t| t.kind == tref.kind && t.id == tref.id) {
                    th.last_message = Some(optimistic.clone());
                }
                self.messages_changed();
                self.messages_by_thread
                    .entry(tref.key())
                    .or_default()
                    .push(optimistic);

                // Standalone URL (no reply quote, no mentions) → try `/link` for a rich link
                // preview, and fall back to plain `/messages` if link preview lookup fails.
                let standalone_link = if quote_id.is_none() && mentions.is_empty() {
                    crate::utils::extract_standalone_http_url(&text)
                } else {
                    None
                };

                let mut msg_payload = json!({ "text": text });
                if let Some(qid) = quote_id {
                    msg_payload["quoteId"] = json!(qid);
                }
                if !mentions.is_empty() {
                    msg_payload["mentions"] = json!(mentions
                        .into_iter()
                        .map(|(uid, pos, len)| json!({ "uid": uid, "pos": pos, "len": len }))
                        .collect::<Vec<_>>());
                }
                if ttl_ms > 0 {
                    msg_payload["ttl"] = json!(ttl_ms);
                }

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
                            if ttl_ms > 0 {
                                link_payload["ttl"] = json!(ttl_ms);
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
                        if let Some(list) = self.messages_by_thread.get_mut(&key) {
                            list.retain(|m| m.id != temp_id);
                        }
                        // Restore composer contents on failure if user hasn't started typing anew.
                        if self.active_thread.as_ref().map(ThreadRef::key).as_deref()
                            == Some(key.as_str())
                            && self.composer_text.trim().is_empty()
                        {
                            self.composer_text = orig_text;
                            self.composer_mentions = orig_mentions;
                            if self.reply_to.is_none() {
                                self.reply_to = orig_reply;
                            }
                        }
                        self.show_toast(format!("Failed to send: {err}"));
                        Task::none()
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
            Message::InsertMention { uid, name } => {
                if let Some(pos) = self.composer_text.rfind('@') {
                    self.composer_text.truncate(pos);
                    self.composer_text.push('@');
                    self.composer_text.push_str(&name);
                    self.composer_text.push(' ');
                    if !uid.is_empty() {
                        self.composer_mentions.push((uid, name));
                    }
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
                let core = std::sync::Arc::clone(&self.backend.core);
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || -> Result<Option<(String, PathBuf)>, String> {
                            let Ok(mut cb) = arboard::Clipboard::new() else {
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
                Ok(None) => Task::none(),
                Err(err) => {
                    self.show_toast(err);
                    Task::none()
                }
            },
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
                self.custom_react_input.clear();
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
                Task::perform(
                    async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(mut cb) = arboard::Clipboard::new() {
                                let _ = cb.set_text(txt);
                            }
                        })
                        .await;
                    },
                    |_| Message::Noop,
                )
            }
            Message::OpenExternalUrl(url) => {
                if let Some(invite) = crate::utils::extract_zalo_group_link(&url) {
                    self.join_link_input = invite;
                    self.join_link_error = None;
                    self.join_link_busy = false;
                    return Task::done(Message::OpenContacts(ContactsTab::JoinLink));
                }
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
                self.thread_items_changed();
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
                self.thread_items_changed();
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
            Message::OpenUserThread { user_id, name } => {
                self.active_modal = None;
                let tref = ThreadRef::new("user", user_id.clone());
                if !self.threads.iter().any(|t| t.kind == tref.kind && t.id == tref.id) {
                    self.thread_items_changed();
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
                            let tref = ThreadRef::new("group", gid.clone());
                            if !self.threads.iter().any(|t| t.kind == tref.kind && t.id == tref.id) {
                                self.thread_items_changed();
                                self.threads.insert(
                                    0,
                                    ThreadSummary {
                                        id: gid,
                                        kind: "group".to_string(),
                                        name: "Group chat".to_string(),
                                        ..Default::default()
                                    },
                                );
                            }
                            tasks.push(Task::done(Message::SelectThread(tref)));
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
                            if !matches!(att.kind.as_deref(), Some("photo" | "gif")) {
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
                let cache = self.backend.media_cache.clone();
                Task::perform(
                    async move {
                        let bytes = cache.fetch_bytes(&url).await?;
                        tokio::task::spawn_blocking(move || {
                            let rgba = image::load_from_memory(&bytes)
                                .map_err(|e| format!("Failed to decode image: {e}"))?
                                .to_rgba8();
                            let (w, h) = rgba.dimensions();
                            let mut cb = arboard::Clipboard::new()
                                .map_err(|e| format!("Clipboard unavailable: {e}"))?;
                            cb.set_image(arboard::ImageData {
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
            Message::OpenAttachment { url, name, ext } => {
                if !self.attachments_opening.insert(url.clone()) {
                    return Task::none();
                }
                self.show_toast(format!("Opening {name}…"));
                let downloads = self.backend.downloads.clone();
                Task::perform(
                    async move {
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
                self.show_toast(result.unwrap_or_else(|err| err));
                Task::none()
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
                    .find(|t| t.kind == tref.kind && t.id == tref.id)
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
                let b = self.backend.clone();
                self.show_toast(format!("Scheduled to send in {mins} min."));
                Task::perform(
                    async move { b.scheduled_add_async(item).await },
                    Message::ScheduledListLoaded,
                )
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
                let mins: i64 = self.reminder_delay_mins.trim().parse().unwrap_or(15).max(1);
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
                let b = self.backend.clone();
                let s = self.settings.server.clone();
                self.call_muted = false;
                self.call_camera_on = video;
                self.backend.call_media.set_muted(false);
                self.backend.call_media.set_camera_on(video);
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
                self.backend.call_media.set_muted(false);
                self.backend.call_media.set_camera_on(video);
                self.backend.call_media.set_muted(false);
                self.backend.call_media.set_camera_on(video);
                if let Some(c) = &mut self.active_call {
                    c.state = "connecting".to_string();
                    c.video = video;
                }
                // Wait for `/api/calls/{id}/answer` to transition the core's active call (and the
                // resulting `connected` CallEvent) before opening `/ws/call-audio`, avoiding a
                // premature 1008 "No active call" close race.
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
                self.backend.set_call_active(false);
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
                self.backend.set_call_active(false);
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
                self.selected_input_device = Some(d.clone());
                self.backend.call_media.set_preferred_input_device(Some(d));
                // If a call is already active, restart local media so the new microphone takes effect immediately.
                if let Some(c) = self.active_call.clone() {
                    if c.state == "connected" && self.backend.call_media.is_active() {
                        self.start_native_call_media(&c);
                    }
                }
                Task::none()
            }
            Message::SelectOutputDevice(d) => {
                self.selected_output_device = Some(d.clone());
                self.backend.call_media.set_preferred_output_device(Some(d));
                if let Some(c) = self.active_call.clone() {
                    if c.state == "connected" && self.backend.call_media.is_active() {
                        self.start_native_call_media(&c);
                    }
                }
                Task::none()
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
                self.thread_items_changed();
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
                let b = self.backend.clone();
                Task::perform(
                    async move {
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .add_filter("Zalỏ Backup", &["zalobak"])
                            .pick_file()
                            .await
                        else {
                            return Ok(String::new());
                        };
                        b.restore_backup_async(pwd, handle.path().to_path_buf())
                            .await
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
                    if !self.backend.is_daemon_mode() {
                        let _ = self.backend.core.start();
                    }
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
                if !self.backend.is_daemon_mode() {
                    if !self.settings.server.on_device {
                        self.remote_ws_task =
                            Some(self.backend.spawn_remote_ws(self.settings.server.clone()));
                    } else {
                        let _ = self.backend.core.start();
                    }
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
                let b = self.backend.clone();
                let host = Some(self.relay_host_input.clone());
                let port = self.relay_port_input.trim().parse::<u16>().ok();
                let custom = if self.relay_custom_url_input.trim().is_empty() {
                    None
                } else {
                    Some(self.relay_custom_url_input.trim().to_string())
                };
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
                let custom = if self.relay_custom_url_input.trim().is_empty() {
                    None
                } else {
                    Some(self.relay_custom_url_input.trim().to_string())
                };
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
            Message::ImageLoaded { url, picture } => {
                self.image_inflight.remove(&url);
                match picture {
                    Ok(decoded) => {
                        self.image_failed.remove(&url);
                        if self.active_thread_uses_media_url(&url) {
                            self.chat_media_gen = self.chat_media_gen.wrapping_add(1);
                        }
                        self.pictures.insert(url, decoded);
                    }
                    Err(err) => {
                        tracing::debug!("Picture failed to load ({url}): {err}");
                        self.image_failed.insert(url);
                    }
                }
                Task::none()
            }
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
                let preferred_out = self.selected_output_device.clone();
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
                Task::perform(
                    async move {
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
                    self.show_toast(err.clone());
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

            // ---- 2-process daemon synchronization ----
            Message::DaemonBootstrapLoaded(res) => match res {
                Ok(boot) => {
                    self.core_error = None;
                    self.daemon_disconnected = false;
                    self.thread_items_changed();
                    self.settings = boot.settings;
                    if let Ok(cp) = serde_json::from_value::<CorePrefs>(boot.core_prefs) {
                        self.core_prefs = cp;
                    }
                    if let Some(st) = boot.relay_status {
                        self.relay_host_input = st.host.clone();
                        self.relay_port_input = st.port.to_string();
                        self.relay_status = Some(st);
                    }
                    self.scheduled_items =
                        serde_json::from_value(boot.scheduled).unwrap_or_default();
                    self.reminder_items =
                        serde_json::from_value(boot.reminders).unwrap_or_default();

                    // Reconcile RAM-only app lock state carried across GUI exits/respawns.
                    if self.settings.app_lock_configured() {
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
                    } else {
                        self.app_locked = false;
                    }

                    let mut tasks = Vec::new();
                    if let Ok(st) = serde_json::from_value::<SessionStatus>(boot.status) {
                        let logged_in = st.is_logged_in();
                        self.status = st;
                        if let Some(u) = self.status.own_avatar.clone() {
                            if let Some(t) = self.queue_image_fetch(&u) {
                                tasks.push(t);
                            }
                        }
                        if logged_in {
                            if let Ok(threads) =
                                serde_json::from_value::<Vec<ThreadSummary>>(boot.threads)
                            {
                                tasks.push(Task::done(Message::ThreadsLoaded(Ok(threads))));
                            } else {
                                tasks.push(self.fetch_threads_task());
                            }
                            if let Ok(labels) =
                                serde_json::from_value::<Vec<ChatLabel>>(boot.labels)
                            {
                                self.thread_items_changed();
                                self.labels = labels;
                            }
                            if let Some(active) = self.active_thread.clone() {
                                tasks.push(self.fetch_messages_task(active, None));
                            }
                        }
                    } else {
                        tasks.push(self.fetch_status_task());
                    }
                    Task::batch(tasks)
                }
                Err(err) => {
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
                let mut tasks = vec![self.fetch_threads_task()];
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
            Message::FinishQuit => Task::effect(Effect::Quit),
        }
    }

    pub(crate) fn push_core_prefs(&self) -> Task<Message> {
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

/// Removes an optimistic `pending-*` placeholder when the matching echoed message from Zalo
/// arrives (same trimmed text within 30s), preventing duplicate outgoing bubbles.
fn reconcile_pending_placeholder(list: &mut Vec<ChatMessage>, incoming: &ChatMessage) {
    let target_text = incoming.text.trim();
    if let Some(pos) = list.iter().position(|m| {
        m.is_self
            && m.id.starts_with("pending-")
            && (m.ts - incoming.ts).abs() <= 30_000
            && (m.text.trim() == target_text
                || incoming
                    .attachment
                    .as_ref()
                    .and_then(|a| a.href.as_deref())
                    .is_some_and(|href| href.trim() == m.text.trim()))
    }) {
        list.remove(pos);
    }
}

/// Builds the JSON payload for `PUT /api/threads/{kind}/{id}/messages/{msgId}/reaction`.
///
/// `zalo-server` rejects any non-preset reaction unless `"custom": true` is sent. Setting it
/// whenever `custom` is true OR `reaction` is non-empty and not one of `QUICK_REACTIONS` ensures
/// both typed custom reactions and clicks on existing custom reaction chips succeed.
fn reaction_request_payload(reaction: &str, custom: bool) -> Value {
    let trimmed = reaction.trim();
    let is_preset = crate::models::QUICK_REACTIONS
        .iter()
        .any(|(k, _)| *k == trimmed);
    if !trimmed.is_empty() && (custom || !is_preset) {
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
        reconcile_pending_placeholder(&mut list, &msg);
        assert!(list.is_empty());
    }
}
