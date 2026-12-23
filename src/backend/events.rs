//! Resident background event loop reading `EmbeddedCore::events()`.
//!
//! Broadcasts raw JSON events via `tokio::sync::broadcast::Sender<BackendEvent>`,
//! maintains active presence and unread counts, enforces notification rules
//! (quiet hours, VIPs, keyword alerts, hidden chats, official accounts),
//! extracts OTP codes, fires native desktop notifications via `notify-rust`,
//! and emits wake events on incoming calls.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use serde_json::Value;
use futures_util::FutureExt;
use tokio::sync::{broadcast, Notify};
use zalo_server::embedded::{Body, EventPoll};

use crate::backend::core_manager::CoreManager;
use crate::backend::settings_store::NotificationRules;
use crate::backend::BackendEvent;

/// Extracts a 4–8 digit verification / OTP code from message text using the exact
/// `zalo-server` heuristics (Vietnamese & English banking/auth patterns).
pub fn extract_otp_code(text: &str) -> Option<String> {
    zalo_server::store::extract_otp_code(text)
}

/// Tracks which conversation the user is actively viewing, window focus,
/// unread count, and core connection status.
#[derive(Debug)]
pub struct PresenceState {
    active: RwLock<Option<(String, String)>>,
    unread_count: AtomicUsize,
    /// Per-thread unread counts keyed `"kind:id"`; `unread_count` is kept equal to their sum
    /// (unless overridden by the legacy [`PresenceState::set_unread_count`]).
    thread_unread: Mutex<HashMap<String, usize>>,
    /// Bumped by every local read, so a full refresh that raced with one can be discarded.
    read_epoch: AtomicU64,
    connection_state: RwLock<String>,
    window_focused: AtomicBool,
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
            unread_count: AtomicUsize::new(0),
            thread_unread: Mutex::new(HashMap::new()),
            read_epoch: AtomicU64::new(0),
            connection_state: RwLock::new("starting".to_string()),
            window_focused: AtomicBool::new(true),
        }
    }

    pub fn set_active(&self, kind: Option<String>, id: Option<String>) {
        if let Ok(mut guard) = self.active.write() {
            *guard = match (kind, id) {
                (Some(k), Some(i)) if !k.is_empty() && !i.is_empty() => Some((k, i)),
                _ => None,
            };
        }
    }

    pub fn active(&self) -> Option<(String, String)> {
        self.active.read().ok().and_then(|g| g.clone())
    }

    pub fn set_window_focused(&self, focused: bool) {
        self.window_focused.store(focused, Ordering::Relaxed);
    }

    pub fn is_window_focused(&self) -> bool {
        self.window_focused.load(Ordering::Relaxed)
    }

    pub fn set_unread_count(&self, count: usize) {
        self.unread_count.store(count, Ordering::Relaxed);
    }

    pub fn increment_unread(&self) -> usize {
        self.unread_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn unread_count(&self) -> usize {
        self.unread_count.load(Ordering::Relaxed)
    }

    /// Replaces all per-thread unread counts (from a full `/api/threads` snapshot) and the total.
    pub fn set_thread_unreads(&self, counts: impl IntoIterator<Item = (String, usize)>) -> usize {
        let Ok(mut map) = self.thread_unread.lock() else {
            return self.unread_count();
        };
        map.clear();
        map.extend(counts.into_iter().filter(|(_, n)| *n > 0));
        let total = map.values().sum();
        self.unread_count.store(total, Ordering::Relaxed);
        total
    }

    /// Counts one new unread message in `kind:id`; returns the new total.
    pub fn increment_thread_unread(&self, kind: &str, id: &str) -> usize {
        // The total is updated under the map lock so it can't interleave with a snapshot.
        let Ok(mut map) = self.thread_unread.lock() else {
            return self.increment_unread();
        };
        *map.entry(thread_key(kind, id)).or_insert(0) += 1;
        self.increment_unread()
    }

    /// Clears `kind:id`'s unread count after a read; returns the new total. O(1), no core request.
    pub fn mark_thread_read(&self, kind: &str, id: &str) -> usize {
        self.read_epoch.fetch_add(1, Ordering::SeqCst);
        let Ok(mut map) = self.thread_unread.lock() else {
            return self.unread_count();
        };
        let removed = map.remove(&thread_key(kind, id)).unwrap_or(0);
        let total = self.unread_count().saturating_sub(removed);
        self.unread_count.store(total, Ordering::Relaxed);
        total
    }

    /// Unread count for one thread as currently tracked.
    pub fn thread_unread(&self, kind: &str, id: &str) -> usize {
        self.thread_unread
            .lock()
            .ok()
            .and_then(|map| map.get(&thread_key(kind, id)).copied())
            .unwrap_or(0)
    }

    fn read_epoch(&self) -> u64 {
        self.read_epoch.load(Ordering::SeqCst)
    }

    pub fn set_connection_state(&self, state: &str) {
        if let Ok(mut guard) = self.connection_state.write() {
            *guard = state.to_string();
        }
    }

    pub fn connection_state(&self) -> String {
        self.connection_state
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "unknown".to_string())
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

/// The OS timezone's current UTC offset (incl. DST) via `GetTimeZoneInformation`.
#[cfg(windows)]
pub(crate) fn os_utc_offset_secs(_unix_secs: i64) -> i32 {
    /// Win32 `SYSTEMTIME` (8 x WORD).
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct SystemTimeWin {
        _fields: [u16; 8],
    }

    /// Win32 `TIME_ZONE_INFORMATION`.
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        _standard_name: [u16; 32],
        _standard_date: SystemTimeWin,
        standard_bias: i32,
        _daylight_name: [u16; 32],
        _daylight_date: SystemTimeWin,
        daylight_bias: i32,
    }

    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
    }

    let mut tzi = TimeZoneInformation {
        bias: 0,
        _standard_name: [0; 32],
        _standard_date: SystemTimeWin::default(),
        standard_bias: 0,
        _daylight_name: [0; 32],
        _daylight_date: SystemTimeWin::default(),
        daylight_bias: 0,
    };
    // SAFETY: `GetTimeZoneInformation` only writes a TIME_ZONE_INFORMATION into the pointer we
    // pass, which matches the `#[repr(C)]` layout above (172 bytes).
    let id = unsafe { GetTimeZoneInformation(&mut tzi) };
    // Win32 bias is "UTC = local + bias" in minutes, i.e. the negated offset.
    let bias_min = match id {
        TIME_ZONE_ID_INVALID => return 0,
        TIME_ZONE_ID_DAYLIGHT => tzi.bias + tzi.daylight_bias,
        TIME_ZONE_ID_STANDARD => tzi.bias + tzi.standard_bias,
        _ => tzi.bias,
    };
    -bias_min.clamp(-18 * 60, 18 * 60) * 60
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

    let composite_key = format!("{}:{}", input.thread_kind, input.thread_id);
    if rules.hidden_chats.contains(input.thread_id) || rules.hidden_chats.contains(&composite_key) {
        return false;
    }

    if rules.hide_official_accounts && input.is_official_account {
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
    let lower_text = input.text.to_lowercase();
    let keyword_hit = rules
        .keyword_alerts
        .iter()
        .any(|kw| !kw.is_empty() && lower_text.contains(&kw.to_lowercase()));
    if keyword_hit && (input.server_notify || input.muted_only) {
        return true;
    }

    // If the server said not to notify (e.g., muted or historical replay), respect it.
    if !input.server_notify {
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
pub fn show_desktop_notification(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    // Spawn blocking so a slow or absent DBus daemon never stalls the Tokio event loop.
    let _ = tokio::task::spawn_blocking(move || {
        let _ = notify_rust::Notification::new()
            .appname("Zalỏ")
            .summary(&title)
            .body(&body)
            .show();
    });
}

/// Spawns the resident Tokio task that consumes `EmbeddedCore::events()`, broadcasts
/// events to subscribers, maintains presence/unread counts, fires native notifications,
/// and emits wake events on incoming calls.
pub fn spawn_event_loop(
    core_mgr: Arc<CoreManager>,
    presence: Arc<PresenceState>,
    event_tx: broadcast::Sender<BackendEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let unread_refresh = Arc::new(Notify::new());
        let refresher = {
            let core_mgr = Arc::clone(&core_mgr);
            tokio::spawn(run_unread_refresher(
                Arc::clone(&presence),
                Arc::clone(&unread_refresh),
                move || fetch_thread_unreads(Arc::clone(&core_mgr)),
            ))
        };
        // Stops the refresher when this loop ends or its JoinHandle is aborted.
        let _refresher_guard = AbortOnDrop(refresher.abort_handle());

        let mut gen_rx = core_mgr.subscribe_generation();
        loop {
            let Some(core) = core_mgr.current() else {
                if gen_rx.changed().await.is_err() {
                    break;
                }
                continue;
            };

            let events = core.events();
            loop {
                tokio::select! {
                    poll = events.next(Duration::from_secs(30)) => {
                        match poll {
                            EventPoll::Event(raw) => {
                                handle_event_json(&core_mgr, &presence, &event_tx, &unread_refresh, &raw);
                            }
                            EventPoll::Timeout => continue,
                            EventPoll::Closed => break,
                        }
                    }
                    changed = gen_rx.changed() => {
                        events.close();
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                }
            }
        }
    })
}

fn handle_event_json(
    core_mgr: &Arc<CoreManager>,
    presence: &Arc<PresenceState>,
    event_tx: &broadcast::Sender<BackendEvent>,
    unread_refresh: &Notify,
    raw: &str,
) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };

    // Broadcast raw JSON frame to native Iced UI subscribers.
    let _ = event_tx.send(BackendEvent::ZaloRaw(raw.to_string()));

    match unread_update_for(&val) {
        UnreadUpdate::None => {}
        UnreadUpdate::ThreadRead { kind, id } => {
            presence.mark_thread_read(kind, id);
        }
        UnreadUpdate::Refresh => unread_refresh.notify_one(),
    }

    let event_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    match event_type {
        "status" => {
            if let Some(state) = val.pointer("/status/state").and_then(Value::as_str) {
                presence.set_connection_state(state);
            }
        }
        "message" => {
            handle_message_event(core_mgr, presence, &val);
        }
        "messages" => {
            if let Some(items) = val
                .get("events")
                .or_else(|| val.get("messages"))
                .and_then(Value::as_array)
            {
                for item in items {
                    handle_message_event(core_mgr, presence, item);
                }
            }
        }
        "call" => {
            handle_call_event(core_mgr, event_tx, &val);
        }
        _ => {}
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

fn handle_message_event(
    core_mgr: &Arc<CoreManager>,
    presence: &Arc<PresenceState>,
    payload: &Value,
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
    let is_oa = msg
        .get("isOfficialAccount")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let focused = presence.is_window_focused();
    let active = presence.active();

    if !is_self && !recalled && server_notify {
        let viewing_this = focused
            && active
                .as_ref()
                .is_some_and(|(k, id)| k == thread_kind && id == thread_id);
        if !viewing_this {
            presence.increment_thread_unread(thread_kind, thread_id);
        }
    }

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

    let thread_name = payload
        .get("threadName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| msg.get("fromName").and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or("New message");

    let hide_previews = core_mgr.settings().hide_notification_previews();
    let body = if hide_previews {
        "New message".to_string()
    } else {
        let otp = message_otp_code(msg);
        let preview = if !text.trim().is_empty() {
            text.trim().to_string()
        } else if let Some(kind) = msg.pointer("/attachment/kind").and_then(Value::as_str) {
            format!("[{kind}]")
        } else {
            "Sent a message".to_string()
        };
        match otp {
            Some(code) => format!("OTP: {code} — {preview}"),
            None => preview,
        }
    };

    show_desktop_notification(thread_name, &body);

    if core_mgr.settings().notification_sound() {
        play_notification_chime();
    }
}

fn handle_call_event(
    core_mgr: &Arc<CoreManager>,
    event_tx: &broadcast::Sender<BackendEvent>,
    payload: &Value,
) {
    let Some(call) = payload.get("call") else {
        return;
    };
    let call_type = call.get("type").and_then(Value::as_str).unwrap_or("");
    if call_type == "incoming" {
        let call_id = call
            .pointer("/call/callId")
            .or_else(|| call.get("callId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let caller = call
            .pointer("/call/callerName")
            .or_else(|| call.get("callerName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Incoming call")
            .to_string();
        let is_video = call
            .pointer("/call/video")
            .or_else(|| call.get("video"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let _ = event_tx.send(BackendEvent::IncomingCallWake {
            call_id,
            caller_name: caller.clone(),
            video: is_video,
        });

        let rules = core_mgr.settings().notification_rules_cached();
        if rules.notify_on_calls {
            let kind_label = if is_video {
                "Incoming video call"
            } else {
                "Incoming voice call"
            };
            show_desktop_notification(&caller, kind_label);
        }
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
/// one more pass (`Notify` keeps a permit, so none is lost). A snapshot that raced with a local
/// read is discarded and refetched, so it can never resurrect a cleared thread.
async fn run_unread_refresher<F, Fut>(presence: Arc<PresenceState>, notify: Arc<Notify>, mut fetch: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Vec<(String, usize)>>>,
{
    loop {
        notify.notified().await;
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE).await;
        let _ = notify.notified().now_or_never();

        let epoch = presence.read_epoch();
        let Some(counts) = fetch().await else {
            continue;
        };
        if presence.read_epoch() != epoch {
            notify.notify_one();
            continue;
        }
        presence.set_thread_unreads(counts);
    }
}

/// Fetches `/api/threads` and extracts per-thread unread counts.
async fn fetch_thread_unreads(core_mgr: Arc<CoreManager>) -> Option<Vec<(String, usize)>> {
    let res = core_mgr
        .request("GET", "/api/threads", None, Body::new())
        .await
        .ok()?;
    if res.status != 200 {
        return None;
    }
    parse_thread_unreads(&res.body)
}

/// Parses a `/api/threads` body into `("kind:id", unread)` pairs, deserializing only those three
/// fields (no intermediate `Value` tree; names, avatars and last messages are skipped).
fn parse_thread_unreads(body: &[u8]) -> Option<Vec<(String, usize)>> {
    #[derive(serde::Deserialize)]
    struct ThreadUnreadOnly {
        #[serde(default)]
        kind: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        unread: Option<u64>,
    }

    let threads = serde_json::from_slice::<Vec<ThreadUnreadOnly>>(body).ok()?;
    Some(
        threads
            .into_iter()
            .map(|t| (thread_key(&t.kind, &t.id), t.unread.unwrap_or(0) as usize))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
            hidden_chats: HashSet::new(),
            hide_official_accounts: false,
        }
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

    #[test]
    fn presence_tracks_unread_per_thread_and_clears_on_read() {
        let p = PresenceState::new();
        assert_eq!(p.increment_thread_unread("user", "1"), 1);
        assert_eq!(p.increment_thread_unread("user", "1"), 2);
        assert_eq!(p.increment_thread_unread("group", "1"), 3);
        assert_eq!(p.thread_unread("user", "1"), 2);

        let epoch = p.read_epoch();
        assert_eq!(p.mark_thread_read("user", "1"), 1);
        assert_eq!(p.read_epoch(), epoch + 1);
        assert_eq!(p.thread_unread("user", "1"), 0);
        assert_eq!(p.unread_count(), 1);
        // Reading an already-read / unknown thread is a no-op on the counts.
        assert_eq!(p.mark_thread_read("user", "1"), 1);
        assert_eq!(p.mark_thread_read("user", "nope"), 1);

        // A snapshot replaces everything; zero entries are not stored.
        let total = p.set_thread_unreads([
            ("user:7".to_string(), 4),
            ("group:8".to_string(), 0),
            ("group:9".to_string(), 3),
        ]);
        assert_eq!(total, 7);
        assert_eq!(p.unread_count(), 7);
        assert_eq!(p.thread_unread("group", "1"), 0);
        assert_eq!(p.mark_thread_read("group", "9"), 4);

        // The legacy total override never underflows a later read.
        p.set_unread_count(1);
        assert_eq!(p.mark_thread_read("user", "7"), 0);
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
    fn parse_thread_unreads_reads_only_kind_id_unread() {
        let body = br#"[
            {"id":"1","kind":"user","name":"A","avatar":"","lastMessage":{"text":"x"},"unread":2,"pinned":false},
            {"id":"9","kind":"group","name":"G","avatar":"","unread":0,"pinned":true,"mutedUntil":-1}
        ]"#;
        assert_eq!(
            parse_thread_unreads(body).unwrap(),
            vec![("user:1".to_string(), 2), ("group:9".to_string(), 0)]
        );
        assert!(parse_thread_unreads(b"{\"error\":1}").is_none());
    }

    /// Spawns the refresher with a fake fetch that counts calls and runs `during` mid-fetch.
    fn spawn_refresher(
        presence: &Arc<PresenceState>,
        notify: &Arc<Notify>,
        snapshot: Vec<(String, usize)>,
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
        let presence = Arc::new(PresenceState::new());
        let notify = Arc::new(Notify::new());
        let n2 = Arc::clone(&notify);
        // A notification arriving mid-fetch (only on the first fetch) must cause one more pass.
        let (handle, calls) = spawn_refresher(
            &presence,
            &notify,
            vec![("user:1".to_string(), 5)],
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
        assert_eq!(presence.unread_count(), 5);

        // Idle: no further fetches.
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE * 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        handle.abort();
    }

    #[tokio::test]
    async fn unread_refresher_discards_snapshot_that_raced_a_local_read() {
        let presence = Arc::new(PresenceState::new());
        presence.set_thread_unreads([("user:1".to_string(), 3)]);
        let notify = Arc::new(Notify::new());
        let p2 = Arc::clone(&presence);
        // First fetch races with a read of user:1 and returns its stale pre-read snapshot.
        let (handle, calls) = spawn_refresher(
            &presence,
            &notify,
            vec![("user:1".to_string(), 3), ("user:2".to_string(), 1)],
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
        assert_eq!(presence.unread_count(), 0);

        // ...and a refetch was scheduled and applied (fake core returns the same data).
        tokio::time::sleep(UNREAD_REFRESH_DEBOUNCE * 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(presence.unread_count(), 4);
        handle.abort();
    }
}
