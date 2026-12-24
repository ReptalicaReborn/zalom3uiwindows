//! Resident background event loop reading `EmbeddedCore::events()`, or the `/ws` of the remote
//! server the settings name.
//!
//! Broadcasts raw JSON events via `tokio::sync::broadcast::Sender<BackendEvent>`,
//! maintains active presence and unread counts, enforces notification rules
//! (quiet hours, VIPs, keyword and mention alerts, hidden chats, official accounts),
//! extracts OTP codes, fires native desktop notifications via `notify-rust`,
//! and emits wake events on incoming calls.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use serde_json::{json, Value};
use futures_util::{FutureExt, SinkExt, StreamExt};
use tokio::sync::{broadcast, watch, Notify};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::http::{header, HeaderValue};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use zalo_server::embedded::EventPoll;

use crate::backend::concealed_chats;
use crate::backend::core_manager::CoreManager;
use crate::backend::settings_store::NotificationRules;
use crate::backend::BackendEvent;
use crate::models::{ConcealedChats, IncomingCall, ServerSettings, SessionStatus, CALL_RINGS_FOR};
use crate::utils::fold_for_search;

/// Extracts a 4–8 digit verification / OTP code from message text using the exact
/// `zalo-server` heuristics (Vietnamese & English banking/auth patterns).
pub fn extract_otp_code(text: &str) -> Option<String> {
    zalo_server::store::extract_otp_code(text)
}

/// A call the core told about that hasn't ended.
#[derive(Debug)]
struct KnownCall {
    id: String,
    /// The `call` of the event that says where it is now.
    event: Value,
    /// Set while it rings here, unanswered.
    rings_until: Option<Instant>,
}

/// What the chat list says about a chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatFacts {
    pub unread: usize,
    /// Whether it is an Official Account's. Not known of a chat that is newer than the last look
    /// at the list.
    pub official: Option<bool>,
}

/// Tracks which conversation the user is actively viewing, window focus,
/// unread counts, the call there is, and core connection status.
#[derive(Debug)]
pub struct PresenceState {
    active: RwLock<Option<(String, String)>>,
    /// The chats there are, keyed `"kind:id"`.
    chats: Mutex<HashMap<String, ChatFacts>>,
    /// Bumped by every change made to a count here, so a full refresh that raced with one can be
    /// discarded.
    unread_epoch: AtomicU64,
    /// The `state` of the session.
    connection_state: watch::Sender<String>,
    concealed: watch::Sender<ConcealedChats>,
    concealed_wanted: Notify,
    window_focused: AtomicBool,
    /// The active conversation as long as the window is focused, i.e. the one that is being read.
    viewing: watch::Sender<Option<(String, String)>>,
    /// The `status` of the last event that told one.
    status: Mutex<Option<Value>>,
    call: Mutex<Option<KnownCall>>,
}

impl Default for PresenceState {
    fn default() -> Self {
        Self::new()
    }
}

impl PresenceState {
    pub fn new() -> Self {
        Self {
            active: RwLock::new(None),
            chats: Mutex::new(HashMap::new()),
            unread_epoch: AtomicU64::new(0),
            connection_state: watch::Sender::new("starting".to_string()),
            concealed: watch::Sender::new(ConcealedChats::Unknown),
            concealed_wanted: Notify::new(),
            window_focused: AtomicBool::new(true),
            viewing: watch::Sender::new(None),
            status: Mutex::new(None),
            call: Mutex::new(None),
        }
    }

    /// Follows the session through the core's events; like [`Self::track_call`], before anyone
    /// else hears of `event`.
    fn track_status(&self, event: &Value) {
        if event.get("type").and_then(Value::as_str) != Some("status") {
            return;
        }
        let Some(status) = event.get("status").filter(|status| status.is_object()) else {
            return;
        };
        if let Some(state) = status.get("state").and_then(Value::as_str) {
            self.set_connection_state(state);
        }
        if let Ok(mut known) = self.status.lock() {
            *known = Some(status.clone());
        }
    }

    /// The core's last word on the session, as the event it came with, for a window that wasn't
    /// there to hear it.
    pub fn status_event(&self) -> Option<String> {
        let known = self.status.lock().ok()?;
        let status = known.as_ref()?;
        Some(json!({ "type": "status", "status": status }).to_string())
    }

    /// Forgets all that only holds for the core it came from.
    fn forget_session(&self) {
        self.set_connection_state("starting");
        self.unread_epoch.fetch_add(1, Ordering::SeqCst);
        self.set_chats([]);
        if let Ok(mut status) = self.status.lock() {
            *status = None;
        }
        self.forget_call();
    }

    fn forget_call(&self) {
        if let Ok(mut call) = self.call.lock() {
            *call = None;
        }
    }

    /// Follows the call there is through the core's events. To be called before anyone else hears
    /// of `event`, so that [`Self::call_event`] is never behind what was sent out already.
    pub fn track_call(&self, event: &Value) {
        if event.get("type").and_then(Value::as_str) != Some("call") {
            return;
        }
        let (Some(event), Ok(mut known)) = (event.get("call"), self.call.lock()) else {
            return;
        };
        let id = || event.get("callId").and_then(Value::as_str).unwrap_or("").to_string();
        match event.get("type").and_then(Value::as_str) {
            Some("incoming") => {
                // Of a call that rings while another one is on, only the notification tells.
                let on = known.as_ref().is_some_and(|call| call.rings_until.is_none());
                if let Some(call) = IncomingCall::from_event(event).filter(|call| !call.group && !on) {
                    *known = Some(KnownCall {
                        id: call.call_id,
                        event: event.clone(),
                        rings_until: Some(Instant::now() + CALL_RINGS_FOR),
                    });
                }
            }
            Some("outgoing" | "ringing" | "connected") => {
                *known = Some(KnownCall { id: id(), event: event.clone(), rings_until: None });
            }
            Some("ended") => {
                let ended = id();
                known.take_if(|call| ended.is_empty() || call.id == ended);
            }
            None if event.is_null() => *known = None,
            _ => {}
        }
    }

    /// [`Self::track_call`] for an event that wasn't parsed yet.
    pub fn track_raw_call(&self, raw: &str) {
        // Most events are about something else, and those can be large.
        if raw.contains("\"call\"") {
            if let Ok(event) = serde_json::from_str(raw) {
                self.track_call(&event);
            }
        }
    }

    /// The core's last word on the call there is, as the event it came with, for a window that
    /// wasn't there to hear it. Its `call` is null when there is none.
    pub fn call_event(&self) -> String {
        let call = self.call.lock().ok().and_then(|known| {
            let call = known.as_ref()?;
            let rings = call.rings_until.is_none_or(|until| Instant::now() < until);
            rings.then(|| call.event.clone())
        });
        serde_json::json!({ "type": "call", "call": call }).to_string()
    }

    /// Whether `call_id` rings here and could be answered.
    fn call_rings(&self, call_id: &str) -> bool {
        self.call.lock().is_ok_and(|known| {
            known.as_ref().is_some_and(|call| call.id == call_id && call.rings_until.is_some())
        })
    }

    /// Whether a call was placed or answered.
    fn call_is_on(&self) -> bool {
        self.call
            .lock()
            .is_ok_and(|known| known.as_ref().is_some_and(|call| call.rings_until.is_none()))
    }

    pub fn set_active(&self, kind: Option<String>, id: Option<String>) {
        if let Ok(mut guard) = self.active.write() {
            *guard = match (kind, id) {
                (Some(k), Some(i)) if !k.is_empty() && !i.is_empty() => Some((k, i)),
                _ => None,
            };
        }
        self.update_viewing();
    }

    fn update_viewing(&self) {
        self.viewing.send_if_modified(|viewing| {
            let now = if self.is_window_focused() { self.active() } else { None };
            let changed = *viewing != now;
            *viewing = now;
            changed
        });
    }

    /// Whether the user has this conversation in front of them.
    fn is_viewing(&self, kind: &str, id: &str) -> bool {
        self.viewing.borrow().as_ref().is_some_and(|(k, i)| k == kind && i == id)
    }

    pub fn active(&self) -> Option<(String, String)> {
        self.active.read().ok().and_then(|g| g.clone())
    }

    pub fn set_window_focused(&self, focused: bool) {
        if !self.window_focused.swap(focused, Ordering::Relaxed) && focused {
            // The user may come from another device, on which they hid a chat.
            self.concealed_wanted.notify_one();
        }
        self.update_viewing();
    }

    pub fn is_window_focused(&self) -> bool {
        self.window_focused.load(Ordering::Relaxed)
    }

    /// Unread messages in all chats that `rules` leave in sight, as the chat list counts them.
    pub fn unread_count(&self, rules: &NotificationRules) -> usize {
        let Ok(chats) = self.chats.lock() else {
            return 0;
        };
        chats
            .iter()
            .filter(|(key, chat)| {
                chat.unread > 0 && !rules.hides(key, chat.official == Some(true)) && !self.conceals(key)
            })
            .map(|(_, chat)| chat.unread)
            .sum()
    }

    /// Replaces what is known of the chats with a full `/api/threads` snapshot.
    pub fn set_chats(&self, snapshot: impl IntoIterator<Item = (String, ChatFacts)>) {
        if let Ok(mut chats) = self.chats.lock() {
            chats.clear();
            chats.extend(snapshot);
        }
    }

    /// Counts one new unread message in `kind:id`.
    pub fn increment_thread_unread(&self, kind: &str, id: &str) {
        self.unread_epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut chats) = self.chats.lock() {
            chats.entry(thread_key(kind, id)).or_default().unread += 1;
        }
    }

    /// Clears `kind:id`'s unread count after a read. O(1), no core request.
    pub fn mark_thread_read(&self, kind: &str, id: &str) {
        self.unread_epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut chats) = self.chats.lock() {
            if let Some(chat) = chats.get_mut(&thread_key(kind, id)) {
                chat.unread = 0;
            }
        }
    }

    /// Unread count for one thread as currently tracked.
    pub fn thread_unread(&self, kind: &str, id: &str) -> usize {
        self.chat(kind, id).unread
    }

    fn chat(&self, kind: &str, id: &str) -> ChatFacts {
        self.chats
            .lock()
            .ok()
            .and_then(|chats| chats.get(&thread_key(kind, id)).copied())
            .unwrap_or_default()
    }

    fn set_official(&self, kind: &str, id: &str, official: bool) {
        if let Ok(mut chats) = self.chats.lock() {
            chats.entry(thread_key(kind, id)).or_default().official = Some(official);
        }
    }

    fn unread_epoch(&self) -> u64 {
        self.unread_epoch.load(Ordering::SeqCst)
    }

    pub fn set_connection_state(&self, state: &str) {
        self.connection_state.send_if_modified(|current| {
            let changed = current != state;
            if changed {
                *current = state.to_string();
            }
            changed
        });
    }

    pub fn connection_state(&self) -> String {
        self.connection_state.borrow().clone()
    }

    /// Follows [`Self::connection_state`].
    pub fn watch_session(&self) -> watch::Receiver<String> {
        self.connection_state.subscribe()
    }

    pub fn set_concealed(&self, now: ConcealedChats) {
        self.concealed.send_if_modified(|known| {
            let changed = *known != now;
            *known = now;
            changed
        });
    }

    /// Tells which chats are hidden in Zalo, now and whenever that changes.
    pub fn watch_concealed(&self) -> watch::Receiver<ConcealedChats> {
        self.concealed.subscribe()
    }

    /// Whether nothing may tell of this chat: it is hidden in Zalo.
    pub fn conceals(&self, key: &str) -> bool {
        self.concealed.borrow().conceals(key)
    }

    /// Waits until it matters that [`Self::watch_concealed`] is up to date.
    pub async fn concealed_chats_wanted(&self) {
        self.concealed_wanted.notified().await;
    }
}

fn thread_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// Parses an `"HH:MM"` string into minutes since midnight (`0..1440`).
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h_str, m_str) = s.trim().split_once(':')?;
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

/// Returns `true` if `now_minutes` falls inside `[start, end)` (supports overnight wrap such as `22:00`–`07:00`).
pub fn is_within_quiet_hours(now_minutes: u16, start_hhmm: &str, end_hhmm: &str) -> bool {
    let (Some(start), Some(end)) = (parse_hhmm(start_hhmm), parse_hhmm(end_hhmm)) else {
        return false;
    };
    if start == end {
        return false;
    }
    if start < end {
        now_minutes >= start && now_minutes < end
    } else {
        now_minutes >= start || now_minutes < end
    }
}

/// Source of "now" and of the local UTC offset. Injectable so quiet-hours logic can be tested
/// for any timezone; production uses [`SystemLocalClock`].
pub trait LocalClock: Send + Sync {
    /// Current time as seconds since the Unix epoch (UTC).
    fn now_unix_secs(&self) -> i64;
    /// Local offset from UTC in seconds at `unix_secs`, east positive (UTC+7 → `25_200`).
    fn utc_offset_secs(&self, unix_secs: i64) -> i32;
}

/// The OS clock and the OS's configured timezone (incl. DST).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLocalClock;

impl LocalClock for SystemLocalClock {
    fn now_unix_secs(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        }
    }

    fn utc_offset_secs(&self, unix_secs: i64) -> i32 {
        os_utc_offset_secs(unix_secs)
    }
}

/// A fixed instant and offset, for tests.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    pub unix_secs: i64,
    pub utc_offset_secs: i32,
}

#[cfg(test)]
impl LocalClock for FixedClock {
    fn now_unix_secs(&self) -> i64 {
        self.unix_secs
    }

    fn utc_offset_secs(&self, _unix_secs: i64) -> i32 {
        self.utc_offset_secs
    }
}

/// Local wall-clock minutes since midnight (`0..1440`) for a UTC instant and a UTC offset.
pub fn minutes_since_midnight(unix_secs: i64, utc_offset_secs: i32) -> u16 {
    ((unix_secs + i64::from(utc_offset_secs)).rem_euclid(86_400) / 60) as u16
}

/// Local wall-clock minutes since midnight (`0..1440`) according to `clock`.
pub fn local_minutes_since_midnight_with(clock: &dyn LocalClock) -> u16 {
    let now = clock.now_unix_secs();
    minutes_since_midnight(now, clock.utc_offset_secs(now))
}

/// Returns `true` if quiet hours are enabled in `rules` and the local time per `clock` is inside them.
pub fn quiet_hours_active(rules: &NotificationRules, clock: &dyn LocalClock) -> bool {
    rules.quiet_hours_enabled
        && is_within_quiet_hours(
            local_minutes_since_midnight_with(clock),
            &rules.quiet_start,
            &rules.quiet_end,
        )
}

/// Returns the current OS local wall-clock minutes since midnight (`0..1440`).
fn local_minutes_since_midnight() -> u16 {
    local_minutes_since_midnight_with(&SystemLocalClock)
}

/// The OS timezone's UTC offset at `unix_secs` (honours `TZ` and DST via `localtime_r`).
#[cfg(target_os = "linux")]
pub(crate) fn os_utc_offset_secs(unix_secs: i64) -> i32 {
    let secs = unix_secs as libc::time_t;
    // SAFETY: `tm` is a plain-old-data struct, valid when zero-initialised; `localtime_r` is the
    // thread-safe variant and only writes into the buffer we pass it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let res = unsafe { libc::localtime_r(&secs, &mut tm) };
    if res.is_null() {
        return 0;
    }
    // Real offsets are within ±18 h; anything else is garbage, fall back to UTC.
    i32::try_from(tm.tm_gmtoff)
        .ok()
        .filter(|o| o.abs() <= 18 * 3600)
        .unwrap_or(0)
}

/// The OS timezone's UTC offset at `unix_secs`, by the daylight saving rules Windows has for it.
#[cfg(windows)]
pub(crate) fn os_utc_offset_secs(unix_secs: i64) -> i32 {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };

    // A `FILETIME` counts steps of 100 ns since the year 1601.
    const STEPS_PER_SEC: i64 = 10_000_000;
    const UNIX_EPOCH_SECS: i64 = 11_644_473_600;
    let utc = unix_secs.saturating_add(UNIX_EPOCH_SECS).saturating_mul(STEPS_PER_SEC);
    let utc_time = FILETIME { dwLowDateTime: utc as u32, dwHighDateTime: (utc >> 32) as u32 };
    let (mut utc_date, mut local_date) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut local_time = FILETIME::default();
    // SAFETY: they only read and write the structs passed to them, which outlive the calls.
    let converted = unsafe {
        FileTimeToSystemTime(&utc_time, &mut utc_date)
            .and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc_date, &mut local_date))
            .and_then(|()| SystemTimeToFileTime(&local_date, &mut local_time))
    };
    if converted.is_err() {
        return 0;
    }
    let local = i64::from(local_time.dwHighDateTime) << 32 | i64::from(local_time.dwLowDateTime);
    ((local - utc) / STEPS_PER_SEC) as i32
}

/// Fallback for platforms without a wired-up local-time API: UTC.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn os_utc_offset_secs(_unix_secs: i64) -> i32 {
    0
}

/// Pure notification decision input for unit-testable gating logic.
#[derive(Debug, Clone)]
pub struct MessageNotifyInput<'a> {
    pub thread_kind: &'a str,
    pub thread_id: &'a str,
    pub text: &'a str,
    pub is_self: bool,
    pub recalled: bool,
    pub server_notify: bool,
    pub muted_only: bool,
    /// The message mentions the user, or everyone in the group.
    pub mentions_me: bool,
    pub is_official_account: bool,
    pub window_focused: bool,
    pub active_thread: Option<&'a (String, String)>,
    pub now_minutes: u16,
}

/// Decides whether an incoming message event should trigger a desktop notification.
pub fn should_notify_message(input: &MessageNotifyInput<'_>, rules: &NotificationRules) -> bool {
    if !rules.notify_on_messages || input.is_self || input.recalled {
        return false;
    }

    let composite_key = thread_key(input.thread_kind, input.thread_id);
    if rules.hides(&composite_key, input.is_official_account) {
        return false;
    }

    // Suppress notification if the user is actively focused on this exact conversation.
    if input.window_focused {
        if let Some((active_kind, active_id)) = input.active_thread {
            if active_kind == input.thread_kind && active_id == input.thread_id {
                return false;
            }
        }
    }

    // Keyword alert matches bypass both muted threads and quiet hours.
    let folded_text = fold_for_search(input.text);
    let keyword_hit = rules.keyword_alerts.iter().any(|kw| contains_word(&folded_text, kw));
    if keyword_hit && (input.server_notify || input.muted_only) {
        return true;
    }

    // If the server said not to notify (e.g., muted or historical replay), respect it. A mention
    // gets through to the user from a muted thread, but doesn't end quiet hours.
    let mention_alert = rules.mention_alerts && input.mentions_me && input.muted_only;
    if !input.server_notify && !mention_alert {
        return false;
    }

    // VIP threads bypass quiet hours.
    let is_vip = rules.vip_thread_ids.contains(input.thread_id)
        || rules.vip_thread_ids.contains(&composite_key);
    if is_vip {
        return true;
    }

    if rules.quiet_hours_enabled
        && is_within_quiet_hours(input.now_minutes, &rules.quiet_start, &rules.quiet_end)
    {
        return false;
    }

    true
}

/// Whether `keyword` stands in `folded_text` as whole words, whatever its case and accents: "an"
/// is in "An ơi" but not in "bank".
fn contains_word(folded_text: &str, keyword: &str) -> bool {
    let keyword = fold_for_search(keyword.trim());
    let Some(first) = keyword.chars().next() else {
        return false;
    };
    let in_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut from = 0;
    while let Some(at) = folded_text[from..].find(&keyword).map(|at| from + at) {
        let (before, rest) = folded_text.split_at(at);
        let after = &rest[keyword.len()..];
        if !in_word(before.chars().next_back()) && !in_word(after.chars().next()) {
            return true;
        }
        from = at + first.len_utf8();
    }
    false
}

/// Extracts OTP code from a message JSON object (checking `message.otp`, `attachment.otp`, and text).
pub fn message_otp_code(msg: &Value) -> Option<String> {
    if let Some(code) = msg.get("otp").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Some(code.to_string());
    }
    if let Some(code) = msg
        .pointer("/attachment/otp")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(code.to_string());
    }
    let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
    if let Some(code) = extract_otp_code(text) {
        return Some(code);
    }
    let title = msg
        .pointer("/attachment/title")
        .and_then(Value::as_str)
        .unwrap_or("");
    let desc = msg
        .pointer("/attachment/description")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !title.is_empty() || !desc.is_empty() {
        let combined = format!("{title}\n{desc}");
        return extract_otp_code(&combined);
    }
    None
}

/// Minimum interval between consecutive notification chimes (prevents audio spam on message bursts).
const CHIME_DEBOUNCE_MS: u64 = 1_200;

static LAST_CHIME_MS: AtomicU64 = AtomicU64::new(0);

fn should_play_chime_at(now_ms: u64, last: &AtomicU64) -> bool {
    let mut prev = last.load(Ordering::Relaxed);
    loop {
        if prev != 0 && now_ms.saturating_sub(prev) < CHIME_DEBOUNCE_MS {
            return false;
        }
        match last.compare_exchange_weak(
            prev,
            now_ms.max(1),
            Ordering::SeqCst,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => prev = actual,
        }
    }
}

/// Synthesizes a soft ~220 ms two-note marimba/bell chime (C6 1046.5 Hz → E6 1318.5 Hz)
/// with smooth exponential attack/decay envelopes and peak amplitude around 0.18.
pub fn synthesize_notification_chime(sample_rate: u32) -> Vec<f32> {
    if sample_rate == 0 {
        return Vec::new();
    }
    const DURATION_MS: u64 = 220;
    const F1_HZ: f32 = 1046.5; // C6
    const F2_HZ: f32 = 1318.5; // E6
    const NOTE2_START_S: f32 = 0.085;
    const ATTACK_TAU_S: f32 = 0.004;
    const DECAY1_TAU_S: f32 = 0.055;
    const DECAY2_TAU_S: f32 = 0.065;
    const TAIL_FADE_S: f32 = 0.008;

    let total_samples = ((sample_rate as u64 * DURATION_MS) / 1000) as usize;
    if total_samples == 0 {
        return Vec::new();
    }
    let fade_samples = ((sample_rate as f32 * TAIL_FADE_S).round() as usize)
        .max(1)
        .min(total_samples);
    let sr = sample_rate as f32;
    let tau = std::f32::consts::TAU;

    let mut out = Vec::with_capacity(total_samples);
    for i in 0..total_samples {
        let t = i as f32 / sr;

        // Note 1 (C6): fundamental + soft 2nd harmonic
        let env1 = (1.0 - (-t / ATTACK_TAU_S).exp()) * (-t / DECAY1_TAU_S).exp();
        let tone1 = (tau * F1_HZ * t).sin() + 0.18 * (tau * (2.0 * F1_HZ) * t).sin();
        let mut sample = 0.16 * env1 * (tone1 / 1.18);

        // Note 2 (E6): enters gently at 85 ms for a warm two-tone interval
        if t >= NOTE2_START_S {
            let dt = t - NOTE2_START_S;
            let env2 = (1.0 - (-dt / ATTACK_TAU_S).exp()) * (-dt / DECAY2_TAU_S).exp();
            let tone2 = (tau * F2_HZ * dt).sin() + 0.16 * (tau * (2.0 * F2_HZ) * dt).sin();
            sample += 0.17 * env2 * (tone2 / 1.16);
        }

        // Smooth fade to exact zero on the final sample to avoid any DC/stop click.
        let remaining = total_samples - 1 - i;
        if remaining < fade_samples {
            let fade = remaining as f32 / fade_samples as f32;
            sample *= fade;
        }

        out.push(sample);
    }
    out
}

fn write_chime_frames<T: Copy>(
    data: &mut [T],
    channels: usize,
    samples: &[f32],
    cursor: &AtomicUsize,
    convert: impl Fn(f32) -> T,
    silence: T,
) {
    let ch = channels.max(1);
    let mut pos = cursor.load(Ordering::Relaxed);
    for frame in data.chunks_mut(ch) {
        let v = if pos < samples.len() {
            let s = samples[pos];
            pos += 1;
            convert(s)
        } else {
            silence
        };
        for slot in frame.iter_mut() {
            *slot = v;
        }
    }
    cursor.store(pos, Ordering::Relaxed);
}

/// Plays the subtle two-tone notification chime on a detached background thread via `cpal`,
/// debounced to at most once every 1200 ms. Gracefully no-ops if no audio output device exists.
pub fn play_notification_chime() {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    if !should_play_chime_at(now_ms, &LAST_CHIME_MS) {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("zalo-notif-chime".to_string())
        .spawn(|| {
            let _ = std::panic::catch_unwind(|| {
                let host = cpal::default_host();
                let Some(device) = host.default_output_device() else {
                    return;
                };
                let Ok(supported) = device.default_output_config() else {
                    return;
                };
                let sample_rate = supported.sample_rate().0;
                let channels = supported.channels().max(1) as usize;
                let sample_format = supported.sample_format();
                let stream_config: cpal::StreamConfig = supported.into();

                let samples = Arc::new(synthesize_notification_chime(sample_rate));
                if samples.is_empty() {
                    return;
                }

                let cursor = Arc::new(AtomicUsize::new(0));
                let stream_res = match sample_format {
                    SampleFormat::F32 => {
                        let samples = Arc::clone(&samples);
                        let cursor = Arc::clone(&cursor);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [f32], _| {
                                write_chime_frames(
                                    data,
                                    channels,
                                    &samples,
                                    &cursor,
                                    |s| s.clamp(-1.0, 1.0),
                                    0.0_f32,
                                );
                            },
                            |_| {},
                            None,
                        )
                    }
                    SampleFormat::I16 => {
                        let samples = Arc::clone(&samples);
                        let cursor = Arc::clone(&cursor);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [i16], _| {
                                write_chime_frames(
                                    data,
                                    channels,
                                    &samples,
                                    &cursor,
                                    |s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
                                    0_i16,
                                );
                            },
                            |_| {},
                            None,
                        )
                    }
                    SampleFormat::U16 => {
                        let samples = Arc::clone(&samples);
                        let cursor = Arc::clone(&cursor);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [u16], _| {
                                write_chime_frames(
                                    data,
                                    channels,
                                    &samples,
                                    &cursor,
                                    |s| ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16,
                                    u16::MAX / 2,
                                );
                            },
                            |_| {},
                            None,
                        )
                    }
                    _ => return,
                };

                let Ok(stream) = stream_res else {
                    return;
                };
                if stream.play().is_ok() {
                    std::thread::sleep(Duration::from_millis(260));
                }
                drop(stream);
            });
        });
}

/// Fires a native OS notification via `notify-rust`, gracefully ignoring errors
/// on headless Linux / CI environments where no DBus notification daemon exists.
#[cfg(not(test))]
pub fn show_desktop_notification(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    // Spawn blocking so a slow or absent DBus daemon never stalls the Tokio event loop.
    let _ = tokio::task::spawn_blocking(move || {
        let mut notification = notify_rust::Notification::new();
        notification.appname("Zalỏ").summary(&title).body(&body);
        #[cfg(windows)]
        if let Some(app_id) = notification_app_id() {
            notification.app_id(app_id);
        }
        let _ = notification.show();
    });
}

/// The id under which Windows knows the name and picture to put on this app's notifications. For an
/// app without one, notify-rust takes that of PowerShell.
#[cfg(all(windows, not(test)))]
fn notification_app_id() -> Option<&'static str> {
    const APP_ID: &str = "com.zalom3ui.windows";
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let register = || -> std::io::Result<()> {
        let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
        let current_user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let (key, _) = current_user.create_subkey(path)?;
        key.set_value("DisplayName", &"Zalỏ")?;
        // It works without the picture, too.
        let picture = crate::backend::settings_store::resolve_app_root_dir().join("notification.png");
        if std::fs::write(&picture, include_bytes!("../../icons/icon.png")).is_ok() {
            key.set_value("IconUri", &picture.as_os_str())?;
        }
        Ok(())
    };
    let registered = REGISTERED.get_or_init(|| match register() {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("Couldn't register the app's name for notifications: {err}");
            false
        }
    });
    registered.then_some(APP_ID)
}

#[cfg(test)]
thread_local! {
    /// Title and text of the notifications a test would have shown.
    pub static SHOWN_NOTIFICATIONS: std::cell::RefCell<Vec<(String, String)>> = Default::default();
}

#[cfg(test)]
pub fn show_desktop_notification(title: &str, body: &str) {
    SHOWN_NOTIFICATIONS.with_borrow_mut(|shown| shown.push((title.to_string(), body.to_string())));
}

/// Spawns the resident Tokio task that follows the events of the core the settings name, in this
/// process or on a remote server, broadcasts them to subscribers, maintains presence/unread
/// counts, fires native notifications, and emits wake events on incoming calls.
pub fn spawn_event_loop(
    core_mgr: Arc<CoreManager>,
    presence: Arc<PresenceState>,
    event_tx: broadcast::Sender<BackendEvent>,
) -> tokio::task::JoinHandle<()> {
    let sink = EventSink { core_mgr, presence, event_tx, unread_refresh: Arc::new(Notify::new()) };
    tokio::spawn(async move {
        // Both stop when this loop ends or its JoinHandle is aborted.
        let core_mgr = Arc::clone(&sink.core_mgr);
        let refresher = run_unread_refresher(
            Arc::clone(&sink.presence),
            Arc::clone(&sink.unread_refresh),
            move || fetch_chats(Arc::clone(&core_mgr)),
        );
        let _refresher = AbortOnDrop(tokio::spawn(refresher).abort_handle());
        let reporter =
            report_viewing(Arc::clone(&sink.core_mgr), Arc::clone(&sink.presence), VIEWING_REFRESH);
        let _reporter = AbortOnDrop(tokio::spawn(reporter).abort_handle());
        let concealed = concealed_chats::follow(Arc::clone(&sink.core_mgr), Arc::clone(&sink.presence));
        let _concealed = AbortOnDrop(tokio::spawn(concealed).abort_handle());

        let mut server = sink.core_mgr.settings().watch_server();
        loop {
            let current = server.borrow_and_update().clone();
            tokio::select! {
                () = sink.follow(&current) => return,
                changed = server.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    sink.presence.forget_session();
                    sink.tell_no_call();
                    // The core of this process has to be out of the way of a remote one, and to run
                    // otherwise.
                    let core_mgr = Arc::clone(&sink.core_mgr);
                    match tokio::task::spawn_blocking(move || core_mgr.follow_settings()).await {
                        Ok(Err(err)) => tracing::error!("Failed to switch EmbeddedCore: {err}"),
                        Err(err) => tracing::error!("Failed to switch EmbeddedCore: {err}"),
                        Ok(Ok(_)) => {}
                    }
                }
            }
        }
    })
}

/// A server that can't be reached is tried again after this long, then twice as long each time, up
/// to the maximum.
const RECONNECT_AFTER: Duration = Duration::from_secs(1);
const RECONNECT_AFTER_MAX: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How often a server is asked for a sign of life, and how long it may give none before the
/// connection is taken for dead. Nothing else tells when the network just went away.
const SERVER_PING_EVERY: Duration = Duration::from_secs(30);
const SERVER_SILENT_FOR: Duration = Duration::from_secs(75);

/// Where the events of a core go: to the windows, the counters and the notifications.
#[derive(Clone)]
struct EventSink {
    core_mgr: Arc<CoreManager>,
    presence: Arc<PresenceState>,
    event_tx: broadcast::Sender<BackendEvent>,
    unread_refresh: Arc<Notify>,
}

impl EventSink {
    /// Passes on the events of the core that `server` stands for, until the end of the program.
    async fn follow(&self, server: &ServerSettings) {
        if server.on_device {
            self.follow_embedded_core().await;
        } else {
            self.follow_remote_server(server).await;
        }
    }

    async fn follow_embedded_core(&self) {
        let mut generation = self.core_mgr.subscribe_generation();
        loop {
            let Some(core) = self.core_mgr.current() else {
                if generation.changed().await.is_err() {
                    return;
                }
                continue;
            };
            let events = core.events();
            loop {
                tokio::select! {
                    poll = events.next(Duration::from_secs(30)) => match poll {
                        EventPoll::Event(raw) => self.handle(&raw),
                        // Of a flood of events, the core drops the ones that don't get through.
                        EventPoll::Timeout => self.check_status().await,
                        EventPoll::Closed => break,
                    },
                    _ = generation.changed() => break,
                }
            }
            events.close();
            // A call ends with the core it was made on, which had no time to say so.
            self.presence.forget_call();
            self.tell_no_call();
        }
    }

    async fn follow_remote_server(&self, server: &ServerSettings) {
        let request = match server_events_request(server) {
            Ok(request) => request,
            Err(err) => {
                tracing::warn!("No live events from the remote server: {err}");
                return std::future::pending().await;
            }
        };
        let mut wait = RECONNECT_AFTER;
        let mut missed_events = false;
        loop {
            let connect = tokio_tungstenite::connect_async(request.clone());
            match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                Ok(Ok((socket, _))) => {
                    if missed_events {
                        self.catch_up().await;
                    }
                    self.pass_on_events_of(socket).await;
                    self.server_is_gone();
                    missed_events = true;
                    wait = RECONNECT_AFTER;
                }
                Ok(Err(err)) => tracing::debug!("Can't connect to {}: {err}", request.uri()),
                Err(_) => tracing::debug!("Can't connect to {}: no answer", request.uri()),
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RECONNECT_AFTER_MAX);
        }
    }

    /// Passes on what the server sends, until the connection ends or gives no sign of life.
    async fn pass_on_events_of<S>(&self, mut socket: tokio_tungstenite::WebSocketStream<S>)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let mut ping = tokio::time::interval(SERVER_PING_EVERY);
        let mut last_heard = Instant::now();
        loop {
            tokio::select! {
                frame = socket.next() => {
                    last_heard = Instant::now();
                    match frame {
                        Some(Ok(WsMessage::Text(raw))) => self.handle(&raw),
                        Some(Ok(WsMessage::Close(_)) | Err(_)) | None => return,
                        Some(Ok(_)) => {}
                    }
                }
                _ = ping.tick() => {
                    let silent = last_heard.elapsed() > SERVER_SILENT_FOR;
                    if silent || socket.send(WsMessage::Ping(Default::default())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// Asks the core where its session stands, and passes that on if it is news.
    async fn check_status(&self) {
        let Ok((200, body)) = self.core_mgr.api("GET", "/api/status", None).await else {
            return;
        };
        let Ok(status) = serde_json::from_slice::<Value>(&body) else {
            return;
        };
        let news = self.presence.status.lock().is_ok_and(|known| known.as_ref() != Some(&status));
        if news {
            self.handle(&json!({ "type": "status", "status": status }).to_string());
        }
    }

    /// The connection to the server is lost. What it has a session for stays on screen, as when
    /// Zalo itself can't be reached.
    fn server_is_gone(&self) {
        let known = self.presence.status.lock().ok().and_then(|status| status.clone());
        let session = known.and_then(|status| serde_json::from_value::<SessionStatus>(status).ok());
        if let Some(mut status) = session.filter(SessionStatus::is_logged_in) {
            status.state = "disconnected".to_string();
            self.handle(&json!({ "type": "status", "status": status }).to_string());
        } else {
            self.presence.set_connection_state("disconnected");
        }
    }

    /// Connected again: finds out what went on in the meantime.
    async fn catch_up(&self) {
        if self.presence.call_is_on() {
            let call = self.core_mgr.api("GET", "/api/calls/current", None);
            let call = match tokio::time::timeout(CONNECT_TIMEOUT, call).await {
                Ok(Ok((404, _))) => Some(Value::Null),
                Ok(Ok((200, body))) => serde_json::from_slice::<Value>(&body).ok(),
                _ => None,
            };
            if let Some(mut call) = call {
                if let Some(call) = call.as_object_mut() {
                    let connected = call.get("state").and_then(Value::as_str) == Some("connected");
                    let now = if connected { "connected" } else { "outgoing" };
                    call.insert("type".to_string(), json!(now));
                }
                self.handle(&json!({ "type": "call", "call": call }).to_string());
            }
        }
        let _ = self.event_tx.send(BackendEvent::Resync);
    }

    /// Tells the windows that whatever call they knew of is over.
    fn tell_no_call(&self) {
        let _ = self.event_tx.send(BackendEvent::ZaloRaw(self.presence.call_event()));
    }

    fn handle(&self, raw: &str) {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            return;
        };

        self.presence.track_status(&val);
        self.presence.track_call(&val);
        // Broadcast raw JSON frame to native Iced UI subscribers.
        let _ = self.event_tx.send(BackendEvent::ZaloRaw(raw.to_string()));

        match unread_update_for(&val) {
            UnreadUpdate::None => {}
            UnreadUpdate::ThreadRead { kind, id } => {
                self.presence.mark_thread_read(kind, id);
            }
            UnreadUpdate::Refresh => self.unread_refresh.notify_one(),
        }

        let event_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "message" => self.message_came(&val),
            "messages" => {
                if let Some(items) = val
                    .get("events")
                    .or_else(|| val.get("messages"))
                    .and_then(Value::as_array)
                {
                    for item in items {
                        self.message_came(item);
                    }
                }
            }
            "call" => {
                handle_call_event(&self.core_mgr, &self.presence, &self.event_tx, &val);
            }
            _ => {}
        }
    }

    /// Counts a message that came in, and tells the user about it if they want to know.
    fn message_came(&self, payload: &Value) {
        let Some(msg) = payload.get("message") else {
            return;
        };
        let flag = |of: &Value, name: &str| of.get(name).and_then(Value::as_bool).unwrap_or(false);
        if flag(msg, "isSelf") || flag(msg, "recalled") {
            return;
        }
        let kind = msg.get("threadKind").and_then(Value::as_str).unwrap_or("user");
        let id = msg.get("threadId").and_then(Value::as_str).unwrap_or("");
        if !self.presence.is_viewing(kind, id) {
            if flag(payload, "notify") || flag(payload, "muted") {
                self.presence.increment_thread_unread(kind, id);
            } else {
                // Caught up on after being offline, or on screen elsewhere: maybe read already.
                self.unread_refresh.notify_one();
            }
        }

        let rules = self.core_mgr.settings().notification_rules_cached();
        if !rules.hide_official_accounts || kind != "user" {
            return self.notify_about_message(payload, false);
        }
        // Only an Official Account sends these. The core knows of others before their message.
        let msg_type = msg.get("msgType").and_then(Value::as_str).unwrap_or("");
        let official = matches!(msg_type, "chat.webcontent" | "chat.webcontent.v2").then_some(true);
        if let Some(official) = official.or(self.presence.chat(kind, id).official) {
            return self.notify_about_message(payload, official);
        }
        let (sink, payload) = (self.clone(), payload.clone());
        let (kind, id) = (kind.to_string(), id.to_string());
        tokio::spawn(async move {
            let key = thread_key(&kind, &id);
            let chats = fetch_chats(Arc::clone(&sink.core_mgr)).await.unwrap_or_default();
            let official = chats.iter().any(|(k, chat)| *k == key && chat.official == Some(true));
            sink.presence.set_official(&kind, &id, official);
            sink.notify_about_message(&payload, official);
        });
    }

    fn notify_about_message(&self, payload: &Value, official: bool) {
        handle_message_event(&self.core_mgr, &self.presence, payload, official);
    }
}

fn server_events_request(server: &ServerSettings) -> Result<Request, String> {
    let url = server.ws_url("/ws")?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|err| format!("Invalid address {url}: {err}"))?;
    if let Some(token) = server.bearer() {
        let bearer = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "The access token has characters that can't be sent.".to_string())?;
        request.headers_mut().insert(header::AUTHORIZATION, bearer);
    }
    Ok(request)
}

/// How often the core is told again which chat is being read: it forgets that after 90 s.
const VIEWING_REFRESH: Duration = Duration::from_secs(30);

/// Tells the core which chat is being read, whenever that changes and every `refresh` until then:
/// it has nobody notified of what arrives there, on this computer or on a phone that uses the same
/// core.
async fn report_viewing(core_mgr: Arc<CoreManager>, presence: Arc<PresenceState>, refresh: Duration) {
    let mut viewing = presence.viewing.subscribe();
    if viewing.borrow().is_some() {
        viewing.mark_changed();
    }
    let mut reading = false;
    loop {
        tokio::select! {
            changed = viewing.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(refresh), if reading => {}
        }
        let (kind, id) = viewing.borrow_and_update().clone().unzip();
        reading = id.is_some();
        let body = json!({ "kind": kind, "id": id });
        if let Err(err) = core_mgr.api("PUT", "/api/presence", Some(body)).await {
            tracing::debug!("The core wasn't told which chat is on screen: {err}");
        }
    }
}

/// How an incoming core event affects the unread counters.
#[derive(Debug, PartialEq, Eq)]
enum UnreadUpdate<'a> {
    None,
    /// A thread was read: zero it locally, no core round trip.
    ThreadRead { kind: &'a str, id: &'a str },
    /// Counts may have changed arbitrarily (mark-unread, delete, history sync, reconnect):
    /// schedule a coalesced full refresh.
    Refresh,
}

fn unread_update_for(val: &Value) -> UnreadUpdate<'_> {
    match val.get("type").and_then(Value::as_str).unwrap_or("") {
        "status" if val.pointer("/status/state").and_then(Value::as_str) == Some("ready") => {
            UnreadUpdate::Refresh
        }
        // The core sends only `read` (not `threads`) for a read made through the API.
        "read" => {
            let kind = val.get("threadKind").and_then(Value::as_str).unwrap_or("");
            let id = val.get("threadId").and_then(Value::as_str).unwrap_or("");
            if kind.is_empty() || id.is_empty() {
                UnreadUpdate::Refresh
            } else {
                UnreadUpdate::ThreadRead { kind, id }
            }
        }
        "threads" => UnreadUpdate::Refresh,
        _ => UnreadUpdate::None,
    }
}

/// Shows a notification for a message if the rules allow it. `is_oa`: it is from an Official
/// Account.
fn handle_message_event(
    core_mgr: &CoreManager,
    presence: &PresenceState,
    payload: &Value,
    is_oa: bool,
) {
    let Some(msg) = payload.get("message") else {
        return;
    };

    let thread_kind = msg
        .get("threadKind")
        .and_then(Value::as_str)
        .unwrap_or("user");
    let thread_id = msg.get("threadId").and_then(Value::as_str).unwrap_or("");
    let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
    let is_self = msg.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
    let recalled = msg
        .get("recalled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let server_notify = payload
        .get("notify")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let muted_only = payload
        .get("muted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mentions_me = msg
        .get("mentionsMe")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let focused = presence.is_window_focused();
    let active = presence.active();

    let rules = core_mgr.settings().notification_rules_cached();
    let decision = should_notify_message(
        &MessageNotifyInput {
            thread_kind,
            thread_id,
            text,
            is_self,
            recalled,
            server_notify,
            muted_only,
            mentions_me,
            is_official_account: is_oa,
            window_focused: focused,
            active_thread: active.as_ref(),
            now_minutes: local_minutes_since_midnight(),
        },
        &rules,
    );

    if !decision {
        return;
    }

    let (title, body) = if presence.conceals(&thread_key(thread_kind, thread_id)) {
        ("Zalỏ", "You have a new message".to_string())
    } else {
        message_notification(payload, msg, core_mgr.settings().hide_notification_previews())
    };
    show_desktop_notification(title, &body);

    if core_mgr.settings().notification_sound() {
        play_notification_chime();
    }
}

/// The title and text of the notification for `msg`, which came with the event `payload`.
fn message_notification<'a>(
    payload: &'a Value,
    msg: &'a Value,
    hide_preview: bool,
) -> (&'a str, String) {
    let name = |of: &'a Value, field: &str| {
        of.get(field).and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty())
    };
    let sender = name(msg, "fromName");
    let chat = name(payload, "threadName");
    let title = chat.or(sender).unwrap_or("New message");
    if hide_preview {
        return (title, "New message".to_string());
    }

    let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();
    let mut body = if !text.is_empty() {
        text.to_string()
    } else if let Some(kind) = msg.pointer("/attachment/kind").and_then(Value::as_str) {
        format!("[{kind}]")
    } else {
        "Sent a message".to_string()
    };
    if let Some(code) = message_otp_code(msg) {
        body = format!("OTP: {code} — {body}");
    }
    let in_group = msg.get("threadKind").and_then(Value::as_str) == Some("group");
    if let (true, Some(_), Some(sender)) = (in_group, chat, sender) {
        body = format!("{sender}: {body}");
    }
    (title, body)
}

/// Tells about a call that comes in, and wakes the window for one that can be answered in it.
fn handle_call_event(
    core_mgr: &Arc<CoreManager>,
    presence: &PresenceState,
    event_tx: &broadcast::Sender<BackendEvent>,
    payload: &Value,
) {
    let Some(call) = payload.get("call").and_then(IncomingCall::from_event) else {
        return;
    };
    if presence.call_rings(&call.call_id) {
        let _ = event_tx.send(BackendEvent::IncomingCallWake {
            call_id: call.call_id.clone(),
            caller_name: call.caller().to_string(),
            video: call.video,
        });
    }
    if core_mgr.settings().notification_rules_cached().notify_on_calls {
        let (title, body) = call_notification(&call);
        show_desktop_notification(&title, body);
    }
}

fn call_notification(call: &IncomingCall) -> (String, &'static str) {
    match (call.group, call.video) {
        (true, true) => (call.announcement(), "Video call · answer it in the Zalo app"),
        (true, false) => (call.announcement(), "Voice call · answer it in the Zalo app"),
        (false, true) => (call.caller().to_string(), "Incoming video call"),
        (false, false) => (call.caller().to_string(), "Incoming voice call"),
    }
}

/// Quiet period that lets a burst of `threads` events collapse into one refresh.
const UNREAD_REFRESH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Aborts a spawned task when dropped.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Recomputes unread counts from a full thread snapshot whenever `notify` fires, coalescing
/// bursts: notifications during the debounce are absorbed, ones during the fetch trigger exactly
/// one more pass (`Notify` keeps a permit, so none is lost). A snapshot that raced with a read or
/// a new message is discarded and refetched, so it can never resurrect a cleared thread or drop
/// that message.
async fn run_unread_refresher<F, Fut>(presence: Arc<PresenceState>, notify: Arc<Notify>, mut fetch: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Vec<(String, ChatFacts)>>>,
{
    loop {
        notify.notified().await;
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE).await;
        let _ = notify.notified().now_or_never();

        let epoch = presence.unread_epoch();
        let Some(chats) = fetch().await else {
            continue;
        };
        if presence.unread_epoch() != epoch {
            notify.notify_one();
            continue;
        }
        presence.set_chats(chats);
    }
}

/// Fetches `/api/threads` and extracts the facts about each chat.
async fn fetch_chats(core_mgr: Arc<CoreManager>) -> Option<Vec<(String, ChatFacts)>> {
    let (status, body) = core_mgr.api("GET", "/api/threads", None).await.ok()?;
    if status != 200 {
        return None;
    }
    parse_chats(&body)
}

/// Parses a `/api/threads` body into the facts by `"kind:id"`, deserializing only those four
/// fields (no intermediate `Value` tree; names, avatars and last messages are skipped).
fn parse_chats(body: &[u8]) -> Option<Vec<(String, ChatFacts)>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Thread {
        #[serde(default)]
        kind: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        unread: Option<u64>,
        #[serde(default)]
        is_official_account: bool,
    }

    let threads = serde_json::from_slice::<Vec<Thread>>(body).ok()?;
    Some(
        threads
            .into_iter()
            .map(|t| {
                let unread = t.unread.unwrap_or(0) as usize;
                let official = Some(t.is_official_account);
                (thread_key(&t.kind, &t.id), ChatFacts { unread, official })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::stand_in_core::{eventually, StandInCore};
    use crate::models::ConcealedList;
    use std::collections::HashSet;

    fn default_rules() -> NotificationRules {
        NotificationRules {
            notify_on_messages: true,
            notify_on_calls: true,
            quiet_hours_enabled: false,
            quiet_start: "22:00".to_string(),
            quiet_end: "07:00".to_string(),
            vip_thread_ids: HashSet::new(),
            keyword_alerts: Vec::new(),
            mention_alerts: false,
            hidden_chats: HashSet::new(),
            hide_official_accounts: false,
        }
    }

    fn chats(list: &[(&str, usize)]) -> Vec<(String, ChatFacts)> {
        list.iter()
            .map(|&(key, unread)| (key.to_string(), ChatFacts { unread, official: Some(false) }))
            .collect()
    }

    #[test]
    fn otp_positive_and_negative_vectors_match_zalom3ui() {
        let positive = [
            ("Mã xác thực OTP của bạn là: 482910 (hiệu lực 2 phút)", "482910"),
            ("Your verification code is 9912", "9912"),
            ("739201 là mã xác nhận giao dịch", "739201"),
            ("Mã OTP xác thực giao dịch chuyển khoản 5.000.000đ đến TK 0123456789 là 482910", "482910"),
            ("Mã OTP của bạn là 482 910", "482910"),
            ("Mã OTP: 482-910 (không chia sẻ)", "482910"),
            ("Your code is 123456", "123456"),
            ("code: 123456", "123456"),
            ("Your OTP: 5566. Do not share.", "5566"),
            ("mã: 123456", "123456"),
            ("Mã của bạn là 1234", "1234"),
            ("123456 is your verification code", "123456"),
            ("G-123456 is your Google verification code", "123456"),
            ("123 456 is your code", "123456"),
            ("Mã OTP giao dịch ngày 12/05/2024 là 482910", "482910"),
            ("Mã OTP xác thực giao dịch năm 2024 là 482910", "482910"),
            ("Mã xác thực OTP\n849201", "849201"),
            ("Mã OTP là 2024", "2024"),
        ];

        for (text, expected) in positive {
            assert_eq!(extract_otp_code(text).as_deref(), Some(expected), "failed on: {text}");
        }

        let negative = [
            "Hẹn gặp lúc 14:30 nhé",
            "Chiều nay 17:30 đi ăn nhé",
            "gọi 0901234567",
            "Mã OTP là 0901234567",
            "Chuyển cho mình 5.000.000 nhé",
            "Mã giao dịch 5.000.000đ",
            "Mã OTP 123456789",
            "Mã OTP giao dịch ngày 12/05/2024",
            "Mã OTP hết hạn năm 2025",
            "Sinh nhật mình 12/05/2024",
            "Tôi đi mà 1234 người đến",
            "Đây là mã 123456",
            "Số tài khoản 12345678 của mình",
            "OTP hotline 1900",
            "Mã OTP của bạn đã hết hạn. Gọi 1900 để được hỗ trợ",
            "Bạn đang yêu cầu cài đặt lại mã PIN tài khoản Giang với mã tài khoản 0378795621 tại The 1.",
            "zip code is 70000",
            "Mã OTP 5 000 000đ",
        ];

        for text in negative {
            assert_eq!(extract_otp_code(text), None, "unexpected OTP on: {text}");
        }
    }

    #[test]
    fn quiet_hours_handles_overnight_and_daytime_ranges() {
        // Overnight 22:00 - 07:00
        assert!(is_within_quiet_hours(23 * 60, "22:00", "07:00"));
        assert!(is_within_quiet_hours(2 * 60, "22:00", "07:00"));
        assert!(!is_within_quiet_hours(12 * 60, "22:00", "07:00"));
        assert!(!is_within_quiet_hours(7 * 60, "22:00", "07:00"));

        // Daytime 12:00 - 14:00
        assert!(is_within_quiet_hours(13 * 60, "12:00", "14:00"));
        assert!(!is_within_quiet_hours(11 * 60, "12:00", "14:00"));
    }

    #[test]
    fn notification_gating_respects_presence_quiet_vip_keywords_and_hidden() {
        let mut rules = default_rules();
        let active = ("user".to_string(), "100".to_string());

        let base = MessageNotifyInput {
            thread_kind: "user",
            thread_id: "100",
            text: "hello there",
            is_self: false,
            recalled: false,
            server_notify: true,
            muted_only: false,
            mentions_me: false,
            is_official_account: false,
            window_focused: false,
            active_thread: Some(&active),
            now_minutes: 23 * 60, // 23:00
        };

        // Unfocused window -> notify.
        assert!(should_notify_message(&base, &rules));

        // Focused on the same thread -> suppress.
        let mut focused_same = base.clone();
        focused_same.window_focused = true;
        assert!(!should_notify_message(&focused_same, &rules));

        // Focused on a different thread -> notify.
        let other = ("user".to_string(), "200".to_string());
        let mut focused_other = focused_same.clone();
        focused_other.active_thread = Some(&other);
        assert!(should_notify_message(&focused_other, &rules));

        // Quiet hours enabled -> suppress at 23:00.
        rules.quiet_hours_enabled = true;
        assert!(!should_notify_message(&base, &rules));

        // VIP bypasses quiet hours.
        rules.vip_thread_ids.insert("user:100".to_string());
        assert!(should_notify_message(&base, &rules));
        rules.vip_thread_ids.clear();

        // Keyword bypasses muted thread and quiet hours.
        rules.keyword_alerts.push("urgent".to_string());
        let mut muted_kw = base.clone();
        muted_kw.server_notify = false;
        muted_kw.muted_only = true;
        muted_kw.text = "URGENT deploy needed";
        assert!(should_notify_message(&muted_kw, &rules));

        // Hidden chat always suppressed even with keyword.
        rules.hidden_chats.insert("user:100".to_string());
        assert!(!should_notify_message(&muted_kw, &rules));
        rules.hidden_chats.clear();

        // So is an official account the user doesn't want to see.
        let mut official = muted_kw.clone();
        official.is_official_account = true;
        assert!(should_notify_message(&official, &rules));
        rules.hide_official_accounts = true;
        assert!(!should_notify_message(&official, &rules));

        // A mention gets through a mute if the user wants that, but not through quiet hours.
        let mut mention = base.clone();
        mention.server_notify = false;
        mention.muted_only = true;
        mention.mentions_me = true;
        mention.now_minutes = 12 * 60;
        assert!(!should_notify_message(&mention, &rules));
        rules.mention_alerts = true;
        assert!(should_notify_message(&mention, &rules));
        mention.now_minutes = 23 * 60;
        assert!(!should_notify_message(&mention, &rules));
        // Nor does it bring back what was read elsewhere or is replayed.
        mention.now_minutes = 12 * 60;
        mention.muted_only = false;
        assert!(!should_notify_message(&mention, &rules));
    }

    #[test]
    fn keywords_match_whole_words_whatever_their_case_and_accents() {
        let hit = |text: &str, keyword: &str| contains_word(&fold_for_search(text), keyword);
        assert!(hit("Họp GẤP lúc 9h", "gấp"));
        assert!(hit("Họp GẤP lúc 9h", " hop gap "));
        assert!(hit("(gấp)", "gấp"));
        assert!(hit("Đức ơi", "duc"));
        assert!(hit("bank of An", "an"));
        assert!(!hit("bank", "an"));
        assert!(!hit("an1", "an"));
        assert!(!hit("anything", ""));
        assert!(hit("ạ ăn", "an"));
    }

    #[test]
    fn synthesize_notification_chime_produces_bounded_click_free_waveform() {
        assert!(synthesize_notification_chime(0).is_empty());

        for rate in [44_100u32, 48_000u32] {
            let samples = synthesize_notification_chime(rate);
            let expected_len = ((rate as u64 * 220) / 1000) as usize;
            assert!(!samples.is_empty());
            assert_eq!(samples.len(), expected_len);

            let max_abs = samples
                .iter()
                .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
            assert!(
                samples.iter().all(|s| s.is_finite() && *s >= -0.3 && *s <= 0.3),
                "chime samples must stay bounded within [-0.3, 0.3]"
            );
            assert!(
                max_abs > 0.08 && max_abs <= 0.25,
                "expected soft audible peak ~0.18, got {max_abs}"
            );
            assert!(
                samples.first().copied().unwrap().abs() < 1e-4,
                "chime must start near zero without DC click"
            );
            assert!(
                samples.last().copied().unwrap().abs() < 1e-4,
                "chime must end near zero without DC click"
            );
            let mean: f32 = samples.iter().copied().sum::<f32>() / samples.len() as f32;
            assert!(mean.abs() < 1e-2, "chime should have near-zero DC offset, got {mean}");
        }
    }

    #[test]
    fn notification_chime_debounce_suppresses_bursts_within_1200ms() {
        let last = AtomicU64::new(0);
        assert!(should_play_chime_at(10_000, &last));
        assert!(!should_play_chime_at(10_000, &last));
        assert!(!should_play_chime_at(10_500, &last));
        assert!(!should_play_chime_at(11_199, &last));
        assert!(should_play_chime_at(11_200, &last));
        assert!(!should_play_chime_at(12_000, &last));
    }

    #[test]
    fn local_minutes_since_midnight_is_within_a_day() {
        assert!(local_minutes_since_midnight() < 1440);
        let off = SystemLocalClock.utc_offset_secs(SystemLocalClock.now_unix_secs());
        assert!(off.abs() <= 18 * 3600, "implausible OS UTC offset {off}");
    }

    /// 2026-12-15 00:00:00 UTC.
    const DAY: i64 = 1_797_292_800;
    const UTC7: i32 = 7 * 3600;

    fn at(utc_h: i64, utc_m: i64, offset: i32) -> FixedClock {
        FixedClock {
            unix_secs: DAY + utc_h * 3600 + utc_m * 60,
            utc_offset_secs: offset,
        }
    }

    #[test]
    fn minutes_since_midnight_applies_offset_and_wraps_days() {
        assert_eq!(minutes_since_midnight(DAY, 0), 0);
        assert_eq!(minutes_since_midnight(DAY + 15 * 3600 + 30 * 60, UTC7), 22 * 60 + 30);
        // UTC 20:00 + 7h = 03:00 the next local day.
        assert_eq!(minutes_since_midnight(DAY + 20 * 3600, UTC7), 3 * 60);
        // UTC 02:00 - 5h = 21:00 the previous local day.
        assert_eq!(minutes_since_midnight(DAY + 2 * 3600, -5 * 3600), 21 * 60);
        // Half-hour zone (UTC+5:30) and pre-epoch instants.
        assert_eq!(minutes_since_midnight(DAY, 5 * 3600 + 1800), 5 * 60 + 30);
        assert_eq!(minutes_since_midnight(-60, 0), 1439);
    }

    #[test]
    fn quiet_hours_use_local_time_with_midnight_wrap_in_utc_plus_7() {
        let mut rules = default_rules(); // 22:00 - 07:00
        rules.quiet_hours_enabled = true;
        let quiet = |utc_h, utc_m, off| quiet_hours_active(&rules, &at(utc_h, utc_m, off));

        // UTC+7 (Vietnam): local 21:59 loud, 22:00 quiet, 23:59/00:00 (wrap) quiet,
        // 06:59 quiet, 07:00 loud.
        assert!(!quiet(14, 59, UTC7));
        assert!(quiet(15, 0, UTC7));
        assert!(quiet(16, 59, UTC7));
        assert!(quiet(17, 0, UTC7));
        assert!(quiet(23, 59, UTC7));
        assert!(!quiet(0, 0, UTC7));
        assert!(!quiet(5, 0, UTC7));

        // Regression: these instants are judged by local, not UTC, time. UTC 15:30 is outside
        // 22-07 in UTC but 22:30 in Hanoi; UTC 02:00 is inside in UTC but 09:00 in Hanoi.
        assert!(quiet(15, 30, UTC7) && !quiet(15, 30, 0));
        assert!(!quiet(2, 0, UTC7) && quiet(2, 0, 0));

        // Negative offset (UTC-5): local 21:00 loud, 22:00 quiet, 06:59 quiet.
        assert!(!quiet(2, 0, -5 * 3600));
        assert!(quiet(3, 0, -5 * 3600));
        assert!(quiet(11, 59, -5 * 3600));
        assert!(!quiet(12, 0, -5 * 3600));

        rules.quiet_hours_enabled = false;
        assert!(!quiet_hours_active(&rules, &at(16, 0, UTC7)));
    }

    #[test]
    fn notification_gating_with_injected_clock_suppresses_local_night() {
        let mut rules = default_rules();
        rules.quiet_hours_enabled = true;
        let input = |now_minutes| MessageNotifyInput {
            thread_kind: "user",
            thread_id: "1",
            text: "hi",
            is_self: false,
            recalled: false,
            server_notify: true,
            muted_only: false,
            mentions_me: false,
            is_official_account: false,
            window_focused: false,
            active_thread: None,
            now_minutes,
        };
        let night = local_minutes_since_midnight_with(&at(16, 0, UTC7)); // 23:00 local
        let noon = local_minutes_since_midnight_with(&at(5, 0, UTC7)); // 12:00 local
        assert!(!should_notify_message(&input(night), &rules));
        assert!(should_notify_message(&input(noon), &rules));
    }

    fn incoming(id: &str, group: bool) -> Value {
        serde_json::json!({ "type": "call", "call": { "type": "incoming", "call": {
            "callId": id, "callerId": "7", "video": true, "group": group,
            "groupName": if group { Some("Family") } else { None }, "callerName": "Lan",
        } } })
    }

    #[test]
    fn presence_remembers_the_call_a_new_window_has_to_show() {
        let event = |kind: &str, id: &str| {
            serde_json::json!({ "type": "call", "call": { "type": kind, "callId": id, "callerId": "7" } })
        };
        let p = PresenceState::new();
        let now = || serde_json::from_str::<Value>(&p.call_event()).unwrap();
        let none = serde_json::json!({ "type": "call", "call": null });
        assert_eq!(now(), none);

        p.track_call(&incoming("c1", false));
        assert_eq!(now(), incoming("c1", false));
        p.track_call(&event("ended", "other"));
        assert_eq!(now(), incoming("c1", false));

        // Connected; one that rings meanwhile doesn't take its place, nor does its end.
        p.track_call(&event("connected", "c1"));
        p.track_call(&incoming("c2", false));
        p.track_call(&event("ended", "c2"));
        p.track_call(&event("peer", "c1"));
        assert_eq!(now(), event("connected", "c1"));
        p.track_call(&event("ended", "c1"));
        assert_eq!(now(), none);

        // Nothing a window could do about a group call.
        p.track_call(&incoming("c3", true));
        assert_eq!(now(), none);

        // A call that never said it ended doesn't ring forever.
        p.track_call(&incoming("c4", false));
        p.call.lock().unwrap().as_mut().unwrap().rings_until = Some(Instant::now());
        assert_eq!(now(), none);
    }

    /// A sink with settings of its own in a fresh folder, and what windows hear from it.
    fn sink(name: &str, settings: Value) -> (EventSink, broadcast::Receiver<BackendEvent>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("zalo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(crate::backend::settings_store::SettingsStore::open(&dir));
        store.save(settings).unwrap();
        let (event_tx, event_rx) = broadcast::channel(16);
        let sink = EventSink {
            core_mgr: Arc::new(CoreManager::new(dir.clone(), store)),
            presence: Arc::new(PresenceState::new()),
            event_tx,
            unread_refresh: Arc::new(Notify::new()),
        };
        (sink, event_rx, dir)
    }

    #[test]
    fn only_a_call_that_can_be_answered_wakes_the_window() {
        let (sink, mut event_rx, dir) = sink("call-wake", json!({ "notificationsEnabled": false }));
        let mut wakes = |event: Value| {
            sink.handle(&event.to_string());
            let mut woken = Vec::new();
            while let Ok(event) = event_rx.try_recv() {
                if let BackendEvent::IncomingCallWake { call_id, caller_name, video } = event {
                    woken.push((call_id, caller_name, video));
                }
            }
            woken
        };

        assert_eq!(wakes(incoming("g1", true)), []);
        assert_eq!(wakes(incoming("c1", false)), [("c1".to_string(), "Lan".to_string(), true)]);
        // In a call already: another one is announced, but the window isn't pulled up for it.
        let on = serde_json::json!({ "type": "call", "call": { "type": "connected", "callId": "c1" } });
        assert_eq!(wakes(on), []);
        assert_eq!(wakes(incoming("c2", false)), []);

        let group: IncomingCall = IncomingCall::from_event(&incoming("g1", true)["call"]).unwrap();
        assert_eq!(
            call_notification(&group),
            ("Lan is calling in Family".to_string(), "Video call · answer it in the Zalo app")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// For someone who hid no chat in Zalo.
    fn nothing_concealed() -> PresenceState {
        let presence = PresenceState::new();
        presence.set_concealed(ConcealedChats::Known(Default::default()));
        presence
    }

    #[test]
    fn a_hidden_chat_is_not_given_away_by_what_arrives_in_it() {
        let (sink, _event_rx, dir) = sink("concealed", json!({ "notificationSound": false }));
        let shown = |chat: &str| {
            let message = json!({
                "type": "message", "notify": true, "threadName": "Surprise party",
                "message": {
                    "id": chat, "threadId": chat, "threadKind": "group", "fromName": "Lan",
                    "text": "Your code is 482913", "otp": "482913", "ts": 1,
                },
            });
            sink.handle(&message.to_string());
            SHOWN_NOTIFICATIONS.take()
        };
        let notice = [("Zalỏ".to_string(), "You have a new message".to_string())];
        sink.presence.set_window_focused(false);

        // As long as it isn't known which chats are hidden, it may be any.
        assert_eq!(shown("g1"), notice);

        let list = ConcealedList { chats: ["group:g1".to_string()].into(), ..Default::default() };
        sink.presence.set_concealed(ConcealedChats::Known(list));
        assert_eq!(shown("g1"), notice);
        assert_eq!(shown("g2")[0].0, "Surprise party");

        sink.presence.set_concealed(ConcealedChats::Unavailable);
        assert_eq!(shown("g1")[0].0, "Surprise party");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn presence_tracks_unread_per_thread_and_clears_on_read() {
        let p = nothing_concealed();
        let rules = default_rules();
        p.increment_thread_unread("user", "1");
        p.increment_thread_unread("user", "1");
        p.increment_thread_unread("group", "1");
        assert_eq!(p.thread_unread("user", "1"), 2);
        assert_eq!(p.unread_count(&rules), 3);

        let epoch = p.unread_epoch();
        p.mark_thread_read("user", "1");
        assert_eq!(p.unread_epoch(), epoch + 1);
        assert_eq!(p.thread_unread("user", "1"), 0);
        assert_eq!(p.unread_count(&rules), 1);
        // Reading an already-read / unknown thread is a no-op on the counts.
        p.mark_thread_read("user", "1");
        p.mark_thread_read("user", "nope");
        assert_eq!(p.unread_count(&rules), 1);

        // A snapshot replaces everything.
        p.set_chats(chats(&[("user:7", 4), ("group:8", 0), ("group:9", 3)]));
        assert_eq!(p.unread_count(&rules), 7);
        assert_eq!(p.thread_unread("group", "1"), 0);
        p.mark_thread_read("group", "9");
        assert_eq!(p.unread_count(&rules), 4);
    }

    #[test]
    fn the_badge_leaves_out_chats_the_user_hides() {
        let p = nothing_concealed();
        let mut rules = default_rules();
        p.set_chats(chats(&[("user:1", 1), ("user:2", 2), ("group:3", 4)]));
        p.set_official("user", "2", true);
        assert_eq!(p.unread_count(&rules), 7);
        rules.hide_official_accounts = true;
        assert_eq!(p.unread_count(&rules), 5);
        rules.hidden_chats.insert("group:3".to_string());
        assert_eq!(p.unread_count(&rules), 1);
        // Hidden in Zalo.
        let list = ConcealedList { chats: ["user:1".to_string()].into(), ..Default::default() };
        p.set_concealed(ConcealedChats::Known(list));
        assert_eq!(p.unread_count(&rules), 0);
    }

    #[tokio::test]
    async fn every_new_message_out_of_sight_counts_as_unread() {
        let (sink, _event_rx, dir) = sink("unread", json!({ "notificationsEnabled": false }));
        let came = |notify: bool, muted: bool, msg: Value| {
            let mut message = json!({ "id": "m", "threadKind": "group", "threadId": "g", "text": "hi" });
            message.as_object_mut().unwrap().extend(msg.as_object().unwrap().clone());
            sink.handle(&json!({ "type": "message", "message": message, "notify": notify, "muted": muted }).to_string());
            sink.presence.thread_unread("group", "g")
        };
        assert_eq!(came(true, false, json!({})), 1);
        assert_eq!(came(false, true, json!({})), 2);
        assert_eq!(came(true, false, json!({ "isSelf": true })), 2);
        assert_eq!(came(true, false, json!({ "recalled": true })), 2);

        // Neither new nor muted: whether it is unread is for the core to say.
        assert!(sink.unread_refresh.notified().now_or_never().is_none());
        assert_eq!(came(false, false, json!({})), 2);
        assert!(sink.unread_refresh.notified().now_or_never().is_some());

        // Read right away while its chat is on screen, but not behind another window.
        sink.presence.set_active(Some("group".into()), Some("g".into()));
        assert_eq!(came(true, false, json!({})), 2);
        sink.presence.set_window_focused(false);
        assert_eq!(came(true, false, json!({})), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_group_notification_says_who_wrote() {
        let told = |kind: &str, chat: &str, message: Value, hide: bool| {
            let mut msg = json!({ "threadKind": kind, "fromName": "Lan" });
            msg.as_object_mut().unwrap().extend(message.as_object().unwrap().clone());
            let payload = json!({ "threadName": chat, "message": msg });
            let (title, body) = message_notification(&payload, &payload["message"], hide);
            (title.to_string(), body)
        };
        let is = |title: &str, body: &str| (title.to_string(), body.to_string());
        let hi = || json!({ "text": " Đi ăn không? " });
        assert_eq!(told("group", "Family", hi(), false), is("Family", "Lan: Đi ăn không?"));
        assert_eq!(told("group", "Family", hi(), true), is("Family", "New message"));
        assert_eq!(told("group", "", hi(), false), is("Lan", "Đi ăn không?"));
        assert_eq!(told("user", "Lan Trần", hi(), false), is("Lan Trần", "Đi ăn không?"));
        let photo = json!({ "text": "", "attachment": { "kind": "photo" } });
        assert_eq!(told("group", "Family", photo, false), is("Family", "Lan: [photo]"));
        let code = json!({ "text": "Your code is 123456" });
        assert_eq!(told("user", "Bank", code, false), is("Bank", "OTP: 123456 — Your code is 123456"));
    }

    /// The first event that `found` recognizes, from now on.
    async fn hear<T>(
        events: &mut broadcast::Receiver<BackendEvent>,
        what: &str,
        mut found: impl FnMut(BackendEvent) -> Option<T>,
    ) -> T {
        let search = async {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if let Some(found) = found(event) {
                            return found;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(err) => panic!("{what}: {err}"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), search).await.unwrap_or_else(|_| panic!("never heard: {what}"))
    }

    fn status(state: &str) -> Value {
        json!({ "type": "status", "status": { "state": state, "ownId": "me" } })
    }

    #[tokio::test]
    async fn a_remote_server_is_followed_through_a_lost_connection() {
        let server = StandInCore::start().await;
        server.reply("GET /api/threads", 200, json!([{ "kind": "user", "id": "1", "unread": 3 }]));
        let mut settings = server.settings();
        settings["notificationsEnabled"] = json!(false);
        let (sink, mut events, dir) = sink("remote-events", settings);
        let presence = Arc::clone(&sink.presence);
        let _loop = AbortOnDrop(
            spawn_event_loop(Arc::clone(&sink.core_mgr), Arc::clone(&presence), sink.event_tx.clone())
                .abort_handle(),
        );
        let session = |event: BackendEvent| match event {
            BackendEvent::ZaloRaw(raw) => {
                let event: Value = serde_json::from_str(&raw).unwrap();
                event.pointer("/status/state").and_then(Value::as_str).map(str::to_string)
            }
            _ => None,
        };

        eventually("connected", || server.listeners() == 1).await;
        server.event(status("ready"));
        assert_eq!(hear(&mut events, "the session", session).await, "ready");
        assert_eq!(presence.connection_state(), "ready");
        eventually("the badge", || presence.unread_count(&default_rules()) == 3).await;

        server.event(incoming("c1", false));
        let rings = |event| matches!(event, BackendEvent::IncomingCallWake { .. }).then_some(());
        hear(&mut events, "the call", rings).await;
        server.event(json!({ "type": "call", "call": { "type": "connected", "callId": "c1" } }));
        eventually("the call is on", || presence.call_is_on()).await;

        server.reply("GET /api/calls/current", 404, json!({ "error": "No active call" }));
        server.hang_up();
        assert_eq!(hear(&mut events, "the connection is gone", session).await, "disconnected");
        hear(&mut events, "caught up", |event| matches!(event, BackendEvent::Resync).then_some(())).await;
        assert!(!presence.call_is_on(), "it ended in the meantime");
        eventually("connected again", || server.listeners() == 1).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn another_server_is_another_session() {
        let (old, new) = (StandInCore::start().await, StandInCore::start().await);
        let (sink, _events, dir) = sink("other-server", old.settings());
        let presence = Arc::clone(&sink.presence);
        let _loop = AbortOnDrop(
            spawn_event_loop(Arc::clone(&sink.core_mgr), Arc::clone(&presence), sink.event_tx.clone())
                .abort_handle(),
        );
        eventually("connected", || old.listeners() == 1).await;
        old.event(status("ready"));
        old.event(json!({ "type": "call", "call": { "type": "connected", "callId": "c1" } }));
        eventually("the call is on", || presence.call_is_on()).await;

        sink.core_mgr.settings().save(new.settings()).unwrap();
        eventually("moved over", || (old.listeners(), new.listeners()) == (0, 1)).await;
        assert_eq!((presence.status_event(), presence.call_is_on()), (None, false));
        assert_eq!(presence.connection_state(), "starting");
        assert!(sink.core_mgr.current().is_none());

        presence.set_active(Some("user".into()), Some("1".into()));
        eventually("the new server is asked", || !new.sent("PUT /api/presence").is_empty()).await;
        assert!(old.sent("PUT /api/presence").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_core_is_reminded_of_the_chat_that_is_read() {
        let server = StandInCore::start().await;
        let (sink, _events, dir) = sink("viewing", server.settings());
        let refresh = Duration::from_millis(40);
        let reporter = report_viewing(Arc::clone(&sink.core_mgr), Arc::clone(&sink.presence), refresh);
        let _reporter = AbortOnDrop(tokio::spawn(reporter).abort_handle());
        let told = || server.sent("PUT /api/presence");

        tokio::time::sleep(refresh * 2).await;
        assert!(told().is_empty(), "a phone on the same core may be reading something");
        sink.presence.set_active(Some("group".into()), Some("9".into()));
        eventually("told more than once", || told().len() >= 3).await;
        assert!(told().iter().all(|chat| *chat == json!({ "kind": "group", "id": "9" })));

        sink.presence.set_window_focused(false);
        let nothing = json!({ "kind": null, "id": null });
        eventually("taken back", || told().last() == Some(&nothing)).await;
        let so_far = told().len();
        tokio::time::sleep(refresh * 3).await;
        assert_eq!(told().len(), so_far);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unread_update_classifies_core_events() {
        let read = serde_json::json!({"type": "read", "threadKind": "group", "threadId": "42"});
        assert_eq!(
            unread_update_for(&read),
            UnreadUpdate::ThreadRead { kind: "group", id: "42" }
        );
        let bare_read = serde_json::json!({"type": "read"});
        assert_eq!(unread_update_for(&bare_read), UnreadUpdate::Refresh);
        let threads = serde_json::json!({"type": "threads"});
        assert_eq!(unread_update_for(&threads), UnreadUpdate::Refresh);
        let ready = serde_json::json!({"type": "status", "status": {"state": "ready"}});
        assert_eq!(unread_update_for(&ready), UnreadUpdate::Refresh);
        let connecting = serde_json::json!({"type": "status", "status": {"state": "connecting"}});
        assert_eq!(unread_update_for(&connecting), UnreadUpdate::None);
        let msg = serde_json::json!({"type": "message"});
        assert_eq!(unread_update_for(&msg), UnreadUpdate::None);
    }

    #[test]
    fn parse_chats_reads_unread_counts_and_official_accounts() {
        let body = br#"[
            {"id":"1","kind":"user","name":"A","avatar":"","lastMessage":{"text":"x"},"unread":2,"pinned":false},
            {"id":"9","kind":"group","name":"G","avatar":"","unread":0,"pinned":true,"mutedUntil":-1},
            {"id":"5","kind":"user","name":"Shop","avatar":"","unread":1,"isOfficialAccount":true}
        ]"#;
        let mut expected = chats(&[("user:1", 2), ("group:9", 0), ("user:5", 1)]);
        expected[2].1.official = Some(true);
        assert_eq!(parse_chats(body).unwrap(), expected);
        assert!(parse_chats(b"{\"error\":1}").is_none());
    }

    /// Spawns the refresher with a fake fetch that counts calls and runs `during` mid-fetch.
    fn spawn_refresher(
        presence: &Arc<PresenceState>,
        notify: &Arc<Notify>,
        snapshot: Vec<(String, ChatFacts)>,
        during: impl Fn(usize) + Send + Sync + 'static,
    ) -> (tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls2 = Arc::clone(&calls);
        let during = Arc::new(during);
        let handle = tokio::spawn(run_unread_refresher(
            Arc::clone(presence),
            Arc::clone(notify),
            move || {
                let n = calls2.fetch_add(1, Ordering::SeqCst) + 1;
                let snapshot = snapshot.clone();
                let during = Arc::clone(&during);
                async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    during(n);
                    Some(snapshot)
                }
            },
        ));
        (handle, calls)
    }

    #[tokio::test]
    async fn unread_refresher_coalesces_bursts_and_keeps_late_notifications() {
        let presence = Arc::new(nothing_concealed());
        let notify = Arc::new(Notify::new());
        let n2 = Arc::clone(&notify);
        // A notification arriving mid-fetch (only on the first fetch) must cause one more pass.
        let (handle, calls) = spawn_refresher(
            &presence,
            &notify,
            chats(&[("user:1", 5)]),
            move |n| {
                if n == 1 {
                    n2.notify_one();
                }
            },
        );

        for _ in 0..20 {
            notify.notify_one();
        }
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE * 4).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "burst -> 1 fetch, mid-fetch notify -> 1 more");
        assert_eq!(presence.unread_count(&default_rules()), 5);

        // Idle: no further fetches.
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE * 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        handle.abort();
    }

    #[tokio::test]
    async fn unread_refresher_discards_snapshot_that_raced_a_local_read() {
        let presence = Arc::new(nothing_concealed());
        let rules = default_rules();
        presence.set_chats(chats(&[("user:1", 3)]));
        let notify = Arc::new(Notify::new());
        let p2 = Arc::clone(&presence);
        // First fetch races with a read of user:1 and returns its stale pre-read snapshot.
        let (handle, calls) = spawn_refresher(
            &presence,
            &notify,
            chats(&[("user:1", 3), ("user:2", 1)]),
            move |n| {
                if n == 1 {
                    p2.mark_thread_read("user", "1");
                }
            },
        );

        notify.notify_one();
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE + Duration::from_millis(100)).await;
        // Stale snapshot was not applied: the read stays cleared.
        assert_eq!(presence.thread_unread("user", "1"), 0);
        assert_eq!(presence.unread_count(&rules), 0);

        // ...and a refetch was scheduled and applied (fake core returns the same data).
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE * 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(presence.unread_count(&rules), 4);
        handle.abort();
    }
}
