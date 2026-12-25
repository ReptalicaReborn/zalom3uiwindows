//! Background scheduler for delayed messages (`scheduled.json`) and desktop
//! reminders (`reminders.json`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use rand::RngCore;
use serde_json::{json, Map, Value};
use tokio::sync::{broadcast, Notify};

use crate::backend::core_manager::CoreManager;
use crate::backend::events::PresenceState;
use crate::backend::settings_store::atomic_write_bytes;
use crate::backend::{notifications, BackendEvent};
use crate::models::ThreadRef;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_item_id(prefix: &str) -> String {
    let mut rand_bytes = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
    format!("{prefix}-{}-{}", now_ms(), hex::encode(rand_bytes))
}

fn save_json_array(path: &Path, items: &[Value]) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(items)
        .map_err(|e| format!("Failed to serialize {}: {e}", path.display()))?;
    atomic_write_bytes(path, &bytes)
}

/// The JSON objects in a file, each with an `id`.
struct ItemList {
    path: PathBuf,
    id_prefix: &'static str,
    /// Locked until the file is written, so that it never ends up with the older of two changes.
    items: Mutex<Vec<Value>>,
}

impl ItemList {
    fn open(path: PathBuf, id_prefix: &'static str) -> Self {
        let list = Self { path, id_prefix, items: Mutex::new(Vec::new()) };
        list.reload();
        list
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Value>> {
        self.items.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn reload(&self) {
        let mut items = self.lock();
        *items = fs::read(&self.path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Vec<Value>>(&raw).ok())
            .unwrap_or_default();
        for item in items.iter_mut().filter_map(Value::as_object_mut) {
            self.fill_in(item);
        }
    }

    /// Without an id, an item could never be taken off the list again.
    fn fill_in(&self, item: &mut Map<String, Value>) {
        if item.get("id").and_then(Value::as_str).is_none_or(|id| id.trim().is_empty()) {
            item.insert("id".to_string(), Value::String(new_item_id(self.id_prefix)));
        }
        item.entry("createdAt").or_insert_with(|| json!(now_ms()));
    }

    fn all(&self) -> Value {
        Value::Array(self.lock().clone())
    }

    fn contains(&self, id: &str) -> bool {
        self.lock().iter().any(|item| item_id(item) == id)
    }

    /// Puts `item` on the list, unless that can't be saved.
    fn add(&self, mut item: Value) -> Result<Value, String> {
        let object = item.as_object_mut().ok_or("The item must be a JSON object")?;
        self.fill_in(object);
        let mut items = self.lock();
        items.push(item.clone());
        if let Err(err) = save_json_array(&self.path, &items) {
            items.pop();
            return Err(err);
        }
        Ok(item)
    }

    /// Changes the list for as long as the program runs, and for longer if that can be saved.
    fn change(&self, change: impl FnOnce(&mut Vec<Value>)) -> Result<(), String> {
        let mut items = self.lock();
        change(&mut items);
        save_json_array(&self.path, &items)
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        self.change(|items| items.retain(|item| item_id(item) != id))
    }

    /// The items `done` doesn't hold for that are due by `current_ms`, the earliest first.
    fn due(&self, current_ms: i64, done: fn(&Value) -> bool) -> Vec<Value> {
        let is_due = |item: &&Value| !done(item) && extract_due_ms(item).is_some_and(|due| due <= current_ms);
        let mut due: Vec<_> = self.lock().iter().filter(is_due).cloned().collect();
        due.sort_by_key(extract_due_ms);
        due
    }

    fn next_due_after(&self, ms: i64, done: fn(&Value) -> bool) -> Option<i64> {
        self.lock().iter().filter(|item| !done(item)).filter_map(extract_due_ms).filter(|due| *due > ms).min()
    }
}

fn item_id(item: &Value) -> &str {
    item.get("id").and_then(Value::as_str).unwrap_or("")
}

fn is_set(item: &Value, flag: &str) -> bool {
    item.get(flag).and_then(Value::as_bool).unwrap_or(false)
}

/// A scheduled message that won't be tried again.
fn has_failed(message: &Value) -> bool {
    is_set(message, "failed")
}

fn has_fired(reminder: &Value) -> bool {
    is_set(reminder, "fired")
}

/// Extracts a due timestamp in epoch milliseconds from an item JSON object.
pub fn extract_due_ms(item: &Value) -> Option<i64> {
    for key in ["sendAt", "remindAt", "dueAt", "scheduledAt", "at", "timestamp"] {
        if let Some(v) = item.get(key) {
            if let Some(n) = v.as_i64() {
                return Some(n);
            }
            if let Some(f) = v.as_f64() {
                if f.is_finite() {
                    return Some(f as i64);
                }
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.trim().parse::<i64>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// Persisted store for scheduled messages and reminders.
pub struct SchedulerStore {
    scheduled: ItemList,
    reminders: ItemList,
    /// Wakes the scheduler loop whenever the set of items (and so the next due time) changes.
    notify: Notify,
}

impl SchedulerStore {
    pub fn open(root_dir: &Path) -> Self {
        Self {
            scheduled: ItemList::open(root_dir.join("scheduled.json"), "sched"),
            reminders: ItemList::open(root_dir.join("reminders.json"), "rem"),
            notify: Notify::new(),
        }
    }

    pub fn reload_from_disk(&self) {
        self.scheduled.reload();
        self.reminders.reload();
        self.notify.notify_one();
    }

    pub fn scheduled_list(&self) -> Value {
        self.scheduled.all()
    }

    pub fn scheduled_add(&self, item: Value) -> Result<Value, String> {
        let added = self.scheduled.add(item);
        self.notify.notify_one();
        added
    }

    pub fn scheduled_remove(&self, id: &str) -> Result<(), String> {
        let removed = self.scheduled.remove(id);
        self.notify.notify_one();
        removed
    }

    pub fn reminders_list(&self) -> Value {
        self.reminders.all()
    }

    pub fn reminders_add(&self, item: Value) -> Result<Value, String> {
        let added = self.reminders.add(item);
        self.notify.notify_one();
        added
    }

    pub fn reminders_remove(&self, id: &str) -> Result<(), String> {
        let removed = self.reminders.remove(id);
        self.notify.notify_one();
        removed
    }

    /// Earliest due timestamp (epoch ms) across scheduled messages and reminders that are still
    /// to be sent or fired.
    pub fn next_due_ms(&self) -> Option<i64> {
        self.next_due_after(i64::MIN)
    }

    /// The same, leaving out what was due by `ms`.
    fn next_due_after(&self, ms: i64) -> Option<i64> {
        let message = self.scheduled.next_due_after(ms, has_failed);
        let reminder = self.reminders.next_due_after(ms, has_fired);
        message.into_iter().chain(reminder).min()
    }

    /// Returns scheduled messages whose due timestamp is `<= current_ms`, the earliest first.
    pub fn due_scheduled(&self, current_ms: i64) -> Vec<Value> {
        self.scheduled.due(current_ms, has_failed)
    }

    /// Returns reminders whose due timestamp is `<= current_ms`.
    pub fn due_reminders(&self, current_ms: i64) -> Vec<Value> {
        self.reminders.due(current_ms, has_fired)
    }

    /// Notes that the scheduled message `id` was refused, and returns it if it won't be tried
    /// again. It stays on the list then, as nothing else has its text.
    fn scheduled_refused(&self, id: &str, reason: &str, for_good: bool) -> Option<Value> {
        let mut given_up = None;
        let saved = self.scheduled.change(|items| {
            let Some(item) = items.iter_mut().find(|item| item_id(item) == id) else {
                return;
            };
            let attempts = item.get("attempts").and_then(Value::as_u64).unwrap_or(0) + 1;
            item["attempts"] = json!(attempts);
            item["lastError"] = json!(reason);
            if for_good || attempts >= MAX_ATTEMPTS {
                item["failed"] = json!(true);
                given_up = Some(item.clone());
            }
        });
        if let Err(err) = saved {
            tracing::warn!("{err}");
        }
        given_up
    }
}

/// A scheduled message that is refused this often isn't tried again.
const MAX_ATTEMPTS: u64 = 3;

/// What came of the scheduled messages that were due.
#[derive(Debug, Default)]
pub struct Delivery {
    pub sent: usize,
    /// Won't be tried again; each has its `lastError`.
    pub given_up: Vec<Value>,
}

enum Attempt {
    Sent,
    /// There is no way to send anything just now.
    Offline,
    Refused { reason: String, for_good: bool },
}

/// Sends every due scheduled message once (used by the background loop and tests). They wait while
/// the user has scheduled messages turned off.
pub async fn process_scheduled_due(
    store: &SchedulerStore,
    core_mgr: &CoreManager,
    current_ms: i64,
) -> Delivery {
    let mut delivery = Delivery::default();
    if !core_mgr.settings().desktop_settings().scheduled_enabled {
        return delivery;
    }
    for item in store.due_scheduled(current_ms) {
        let id = item_id(&item);
        if !store.scheduled.contains(id) {
            // Cancelled while an earlier one was sent.
            continue;
        }
        match send_message(core_mgr, &item).await {
            Attempt::Sent => {
                if let Err(err) = store.scheduled_remove(id) {
                    tracing::warn!("{err}");
                }
                delivery.sent += 1;
            }
            Attempt::Refused { reason, for_good } => {
                delivery.given_up.extend(store.scheduled_refused(id, &reason, for_good));
            }
            Attempt::Offline => break,
        }
    }
    delivery
}

/// A text of a scheduled message or a reminder, if it has that.
fn field<'a>(item: &'a Value, name: &str) -> Option<&'a str> {
    item.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// The chat that a scheduled message is for.
fn chat_of(item: &Value) -> ThreadRef {
    let field = |name: &str| field(item, name).unwrap_or("");
    let kind = match (field("threadKind"), field("kind")) {
        ("", "") => "user",
        ("", kind) | (kind, _) => kind,
    };
    ThreadRef::new(kind, field("threadId"))
}

async fn send_message(core_mgr: &CoreManager, item: &Value) -> Attempt {
    let ThreadRef { kind, id } = chat_of(item);
    let text = item.get("text").and_then(Value::as_str).unwrap_or("").trim();
    if id.is_empty() || text.is_empty() {
        return Attempt::Refused { reason: "It has no chat or no text.".to_string(), for_good: true };
    }
    let path = format!("/api/threads/{kind}/{id}/messages");
    let mut message = json!({ "text": text });
    for more in ["mentions", "quoteId", "ttl"] {
        if let Some(more_of_it) = item.get(more) {
            message[more] = more_of_it.clone();
        }
    }
    match post_message(core_mgr, &path, &message).await {
        // What it replies to may be gone by now.
        Attempt::Refused { for_good: true, .. } if message.get("quoteId").is_some() => {
            message["quoteId"] = Value::Null;
            post_message(core_mgr, &path, &message).await
        }
        attempt => attempt,
    }
}

async fn post_message(core_mgr: &CoreManager, path: &str, message: &Value) -> Attempt {
    let (status, body) = match core_mgr.api("POST", path, Some(message.clone())).await {
        Ok((200..300, _)) => return Attempt::Sent,
        Ok(refused) => refused,
        Err(_) => return Attempt::Offline,
    };
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    let reason = match answer.get("error").and_then(Value::as_str) {
        Some(reason) => reason.to_string(),
        None => format!("HTTP {status}"),
    };
    // The core starts its errors this way when it couldn't reach Zalo.
    if matches!(status, 409 | 503) || reason.starts_with("HTTP error:") {
        return Attempt::Offline;
    }
    Attempt::Refused { reason, for_good: (400..500).contains(&status) }
}

/// Fires every due reminder at `current_ms` (desktop notification + toast) and removes it.
fn fire_due_reminders(
    store: &SchedulerStore,
    presence: &PresenceState,
    event_tx: &broadcast::Sender<BackendEvent>,
    current_ms: i64,
) {
    for rem in store.due_reminders(current_ms) {
        let (title, body, chat) = reminder_notice(&rem, presence);
        // Before the toast, which makes a window fetch the list again.
        let _ = store.reminders_remove(item_id(&rem));
        notifications::show(title, body, chat, event_tx);
        let _ = event_tx.send(BackendEvent::Toast(format!("Reminder: {title} — {body}")));
    }
}

/// Title and text of a reminder, and its chat. One of a chat that is hidden in Zalo doesn't tell
/// which.
fn reminder_notice<'a>(
    reminder: &'a Value,
    presence: &PresenceState,
) -> (&'a str, &'a str, Option<ThreadRef>) {
    let field = |name: &str| field(reminder, name);
    let chat = field("threadKey").and_then(ThreadRef::from_key);
    if chat.as_ref().is_some_and(|chat| presence.conceals(&chat.key())) {
        return ("Zalỏ Reminder", "You set this reminder in a hidden chat", None);
    }
    (
        field("title").or(field("threadName")).unwrap_or("Zalỏ Reminder"),
        field("text").or(field("body")).or(field("note")).unwrap_or("Scheduled reminder"),
        chat,
    )
}

/// Tells the user that a scheduled message won't be sent.
fn announce_given_up(
    message: &Value,
    presence: &PresenceState,
    event_tx: &broadcast::Sender<BackendEvent>,
) {
    let (title, chat) = given_up_notice(message, presence);
    let reason = field(message, "lastError").unwrap_or("").trim();
    notifications::show(&title, reason, chat, event_tx);
    let _ = event_tx.send(BackendEvent::Toast(format!("{title}: {reason}")));
}

/// What to say, and about which chat. A hidden one isn't told.
fn given_up_notice(message: &Value, presence: &PresenceState) -> (String, Option<ThreadRef>) {
    let chat = chat_of(message);
    let hidden = presence.conceals(&chat.key());
    let to = match field(message, "threadName").unwrap_or("").trim() {
        _ if hidden => " to a hidden chat".to_string(),
        "" => String::new(),
        name => format!(" to {name}"),
    };
    let known = !hidden && !chat.id.is_empty();
    (format!("Your scheduled message{to} wasn't sent"), known.then_some(chat))
}

/// Longest single sleep: bounds the damage of wall-clock jumps (suspend/resume, NTP steps).
const MAX_SLEEP_MS: i64 = 60_000;
/// First retry delay for items still due after a tick (transient failure such as 409 offline).
const RETRY_BASE_MS: u64 = 5_000;

/// What the scheduler loop should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Run a tick now.
    Now,
    /// Sleep for the given time, or until the store changes.
    Sleep(Duration),
    /// Nothing pending: park until the store changes (zero wakeups while idle).
    Park,
}

/// Pure wake-up planning. `after_tick` is true right after a tick ran; an item that is still due
/// then failed transiently, so it is retried after `retry` instead of spinning. `upcoming`, the
/// first one due later than `now`, doesn't wait for that.
fn plan_wait(
    next_due: Option<i64>,
    upcoming: Option<i64>,
    now: i64,
    after_tick: bool,
    retry: Duration,
) -> Wait {
    let until = |due: i64| Duration::from_millis((due - now).min(MAX_SLEEP_MS) as u64);
    match next_due {
        None => Wait::Park,
        Some(due) if due > now => Wait::Sleep(until(due)),
        Some(_) if after_tick => Wait::Sleep(upcoming.map_or(retry, |due| retry.min(until(due)))),
        Some(_) => Wait::Now,
    }
}

/// Next retry delay: doubles from 5 s up to the 60 s cap.
fn next_retry(prev: Duration) -> Duration {
    (prev * 2).min(Duration::from_millis(MAX_SLEEP_MS as u64))
}

/// Core of the scheduler loop, generic over the per-tick work so it can be tested without a core.
///
/// No wakeup is lost: every `SchedulerStore` mutation calls `Notify::notify_one`, which leaves a
/// permit when the loop is not waiting yet, so a change made between reading `next_due_ms()` and
/// awaiting `notified()` still wakes the loop immediately.
async fn run_scheduler_loop<F, Fut>(store: Arc<SchedulerStore>, mut tick: F)
where
    F: FnMut(i64) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    const FIRST_RETRY: Duration = Duration::from_millis(RETRY_BASE_MS);
    let mut after_tick = false;
    let mut retry = FIRST_RETRY;
    loop {
        let now = now_ms();
        let due = store.next_due_ms();
        match plan_wait(due, store.next_due_after(now), now, after_tick, retry) {
            Wait::Now => {
                tick(now_ms()).await;
                // Drop the permit left by the tick's own removals so it neither causes a spurious
                // wake nor resets the retry backoff. Safe: state is re-read right after this, and
                // any mutation from here on leaves a fresh permit.
                let _ = store.notify.notified().now_or_never();
                after_tick = true;
                continue;
            }
            Wait::Park => {
                store.notify.notified().await;
                retry = FIRST_RETRY;
            }
            Wait::Sleep(d) => {
                let backing_off = due.is_some_and(|due| due <= now);
                tokio::select! {
                    _ = tokio::time::sleep(d) => {
                        if !backing_off {
                            retry = FIRST_RETRY;
                        } else if d == retry {
                            retry = next_retry(retry);
                        }
                    }
                    _ = store.notify.notified() => retry = FIRST_RETRY,
                }
            }
        }
        after_tick = false;
    }
}

/// Spawns the event-driven background loop for scheduled messages and reminders.
///
/// The loop sleeps until the earliest due item (capped at 60s to tolerate wall-clock jumps), is
/// woken early by any `SchedulerStore` mutation (add/remove/reload), parks with zero wakeups when
/// idle, and retries items that stay due (offline) with 5s→60s exponential backoff.
pub fn spawn_scheduler_loop(
    core_mgr: Arc<CoreManager>,
    store: Arc<SchedulerStore>,
    presence: Arc<PresenceState>,
    event_tx: broadcast::Sender<BackendEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let tick_store = Arc::clone(&store);
        run_scheduler_loop(store, move |now| {
            let store = Arc::clone(&tick_store);
            let core_mgr = Arc::clone(&core_mgr);
            let presence = Arc::clone(&presence);
            let event_tx = event_tx.clone();
            async move {
                // First, as sending can take a while.
                if core_mgr.settings().desktop_settings().notes_reminders_enabled {
                    fire_due_reminders(&store, &presence, &event_tx, now);
                }
                let Delivery { sent, given_up } = process_scheduled_due(&store, &core_mgr, now).await;
                match sent {
                    0 => {}
                    1 => _ = event_tx.send(BackendEvent::Toast("Sent a scheduled message.".to_string())),
                    n => _ = event_tx.send(BackendEvent::Toast(format!("Sent {n} scheduled messages."))),
                }
                for message in &given_up {
                    announce_given_up(message, &presence, &event_tx);
                }
            }
        })
        .await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::settings_store::SettingsStore;
    use crate::backend::stand_in_core::StandInCore;
    use crate::models::{ConcealedChats, ConcealedList};

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scheduled_and_reminders_persist_and_detect_due_items() {
        let dir = temp_dir("zalo-sched-store");
        let store = SchedulerStore::open(&dir);

        let added = store
            .scheduled_add(json!({
                "threadKind": "user",
                "threadId": "42",
                "text": "Happy Birthday!",
                "sendAt": 1000
            }))
            .unwrap();
        let sched_id = added["id"].as_str().unwrap().to_string();
        assert!(!sched_id.is_empty());

        let future = store
            .scheduled_add(json!({
                "threadKind": "user",
                "threadId": "42",
                "text": "Tomorrow",
                "sendAt": 5000
            }))
            .unwrap();
        let future_id = future["id"].as_str().unwrap().to_string();

        let rem = store
            .reminders_add(json!({
                "title": "Follow up",
                "text": "Send invoice",
                "remindAt": 2000
            }))
            .unwrap();
        let rem_id = rem["id"].as_str().unwrap().to_string();

        // Reload from disk to verify atomic persistence.
        let reloaded = SchedulerStore::open(&dir);
        assert_eq!(reloaded.scheduled_list().as_array().unwrap().len(), 2);
        assert_eq!(reloaded.reminders_list().as_array().unwrap().len(), 1);

        let due_s = reloaded.due_scheduled(2500);
        assert_eq!(due_s.len(), 1);
        assert_eq!(due_s[0]["id"], sched_id);

        let due_r = reloaded.due_reminders(2500);
        assert_eq!(due_r.len(), 1);
        assert_eq!(due_r[0]["id"], rem_id);

        reloaded.scheduled_remove(&future_id).unwrap();
        reloaded.reminders_remove(&rem_id).unwrap();
        assert_eq!(reloaded.scheduled_list().as_array().unwrap().len(), 1);
        assert_eq!(reloaded.reminders_list().as_array().unwrap().len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reminder_does_not_give_a_hidden_chat_away() {
        let dir = temp_dir("zalo-sched-concealed");
        let store = SchedulerStore::open(&dir);
        let presence = PresenceState::new();
        let hidden = ConcealedList { chats: ["user:1".to_string()].into(), ..Default::default() };
        presence.set_concealed(ConcealedChats::Known(hidden));
        let (event_tx, mut event_rx) = broadcast::channel(8);
        for (chat, name) in [("user:1", "Lan"), ("user:2", "Minh")] {
            let reminder = json!({ "threadKey": chat, "threadName": name, "text": "the ring", "remindAt": 1 });
            store.reminders_add(reminder).unwrap();
        }
        fire_due_reminders(&store, &presence, &event_tx, 2);
        for id in ["1", "2"] {
            let message = json!({ "kind": "user", "threadId": id, "threadName": "Lan", "lastError": "Blocked" });
            announce_given_up(&message, &presence, &event_tx);
        }

        let open = Some(ThreadRef::new("user", "2"));
        let expected = [
            ("Zalỏ Reminder", "You set this reminder in a hidden chat", None),
            ("Minh", "the ring", open.clone()),
            ("Your scheduled message to a hidden chat wasn't sent", "Blocked", None),
            ("Your scheduled message to Lan wasn't sent", "Blocked", open),
        ];
        let expected = expected.map(|(title, body, chat)| (title.to_string(), body.to_string(), chat));
        assert_eq!(notifications::SHOWN.take(), expected);
        for (title, body, _) in &expected {
            let Ok(BackendEvent::Toast(text)) = event_rx.try_recv() else { panic!("no toast") };
            assert!(text.contains(title) && text.contains(body), "{text}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// A store and the core manager of a window that uses `server`, with scheduled messages on.
    async fn with_server(prefix: &str) -> (PathBuf, SchedulerStore, CoreManager, StandInCore) {
        let dir = temp_dir(prefix);
        let server = StandInCore::start().await;
        let settings = SettingsStore::open(&dir);
        settings.save(server.settings()).unwrap();
        settings.save(json!({ "scheduledEnabled": true })).unwrap();
        let core_mgr = CoreManager::new(dir.clone(), Arc::new(settings));
        (dir.clone(), SchedulerStore::open(&dir), core_mgr, server)
    }

    fn message(id: &str, chat: &str, at: i64) -> Value {
        json!({ "id": id, "kind": "group", "threadId": chat, "threadName": "Family", "text": id, "sendAt": at })
    }

    #[tokio::test]
    async fn scheduled_messages_go_out_in_order_through_the_server_in_use() {
        let (dir, store, core_mgr, server) = with_server("zalo-sched-send").await;
        let route = "POST /api/threads/group/9/messages";
        for (id, at) in [("second", 200), ("first", 100), ("later", 900)] {
            store.scheduled_add(message(id, "9", at)).unwrap();
        }
        let left = || -> Vec<String> {
            store.scheduled_list().as_array().unwrap().iter().map(|m| item_id(m).to_string()).collect()
        };

        // Off means off, whatever is on the list.
        core_mgr.settings().save(json!({ "scheduledEnabled": false })).unwrap();
        assert_eq!(process_scheduled_due(&store, &core_mgr, 500).await.sent, 0);
        assert!(server.calls(route).is_empty());
        core_mgr.settings().save(json!({ "scheduledEnabled": true })).unwrap();

        // They wait until they can be sent, however long that takes.
        for reply in [(409, "Not logged in"), (502, "HTTP error: error sending request")] {
            server.reply(route, reply.0, json!({ "error": reply.1 }));
            for _ in 0..5 {
                let Delivery { sent, given_up } = process_scheduled_due(&store, &core_mgr, 500).await;
                assert_eq!((sent, given_up.len()), (0, 0));
            }
        }
        assert_eq!((left().len(), server.calls(route).len()), (3, 10), "one attempt each time");

        server.reply(route, 201, json!({ "msgId": "1" }));
        assert_eq!(process_scheduled_due(&store, &core_mgr, 500).await.sent, 2);
        let sent = server.sent(route).split_off(10);
        assert_eq!(sent, [json!({ "text": "first" }), json!({ "text": "second" })]);
        assert_eq!(left(), ["later"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_scheduled_message_that_is_refused_is_kept_with_the_reason() {
        let (dir, store, core_mgr, server) = with_server("zalo-sched-refused").await;
        store.scheduled_add(message("blocked", "9", 100)).unwrap();
        store.scheduled_add(message("gone", "8", 200)).unwrap();
        server.fail("POST /api/threads/group/9/messages", "You can't write to this group");
        server.reply("POST /api/threads/group/8/messages", 404, json!({ "error": "No such chat" }));
        let mut given_up = Vec::new();
        for _ in 0..4 {
            let delivery = process_scheduled_due(&store, &core_mgr, 500).await;
            given_up.push(delivery.given_up.iter().map(|m| item_id(m).to_string()).collect::<Vec<_>>());
        }
        assert_eq!(given_up, [vec!["gone"], vec![], vec!["blocked"], vec![]]);
        assert_eq!(server.calls("POST /api/threads/group/9/messages").len(), 3);
        assert_eq!(store.next_due_ms(), None, "nothing left to try");

        let kept = SchedulerStore::open(&dir).scheduled_list();
        assert_eq!(kept[0]["lastError"], "You can't write to this group");
        assert_eq!((&kept[1]["lastError"], &kept[1]["text"]), (&json!("No such chat"), &json!("gone")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_scheduled_reply_is_sent_even_if_what_it_replies_to_is_gone() {
        let (dir, store, core_mgr, server) = with_server("zalo-sched-reply").await;
        let mentions = json!([{ "uid": "5", "pos": 0, "len": 3 }]);
        let mut reply = message("@An yes", "9", 100);
        for (what, value) in [("mentions", &mentions), ("quoteId", &json!("m3")), ("ttl", &json!(60_000))] {
            reply[what] = value.clone();
        }
        store.scheduled_add(reply).unwrap();
        let route = "POST /api/threads/group/9/messages";
        server.reply(route, 404, json!({ "error": "message not found" }));
        let Delivery { sent, given_up } = process_scheduled_due(&store, &core_mgr, 500).await;
        assert_eq!((sent, given_up.len()), (0, 1), "without the reply it was refused as well");
        let sent = server.sent(route);
        let whole = json!({ "text": "@An yes", "mentions": mentions, "quoteId": "m3", "ttl": 60_000 });
        assert_eq!(sent[0], whole);
        assert_eq!(sent[1], json!({ "text": "@An yes", "mentions": mentions, "quoteId": null, "ttl": 60_000 }));
        assert_eq!(sent.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_never_has_the_older_of_two_changes() {
        let dir = temp_dir("zalo-sched-race");
        let store = Arc::new(SchedulerStore::open(&dir));
        let threads: Vec<_> = (0..4)
            .map(|n| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    for i in 0..10 {
                        let id = format!("{n}-{i}");
                        store.scheduled_add(message(&id, "9", 100)).unwrap();
                        if i % 2 == 0 {
                            store.scheduled_remove(&id).unwrap();
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(store.scheduled_list().as_array().unwrap().len(), 20);
        assert_eq!(SchedulerStore::open(&dir).scheduled_list(), store.scheduled_list());

        // One that can't be saved isn't on the list either: the window says it wasn't scheduled.
        let blocked = temp_dir("zalo-sched-full");
        fs::create_dir_all(blocked.join("scheduled.json/in the way")).unwrap();
        let store = SchedulerStore::open(&blocked);
        assert!(store.scheduled_add(message("x", "9", 100)).is_err());
        assert_eq!(store.scheduled_list(), json!([]));

        fs::write(dir.join("reminders.json"), r#"[{ "title": "no id", "remindAt": 1 }]"#).unwrap();
        let store = SchedulerStore::open(&dir);
        store.reminders_remove(item_id(&store.due_reminders(5)[0])).unwrap();
        assert_eq!(store.reminders_list(), json!([]));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&blocked);
    }

    #[test]
    fn next_due_ms_reports_earliest_scheduled_or_unfired_reminder() {
        let dir = temp_dir("zalo-sched-next-due");
        let store = SchedulerStore::open(&dir);
        assert_eq!(store.next_due_ms(), None);

        store
            .scheduled_add(json!({ "threadId": "1", "text": "a", "sendAt": 9000 }))
            .unwrap();
        store
            .scheduled_add(json!({ "threadId": "1", "text": "b", "sendAt": 7000 }))
            .unwrap();
        assert_eq!(store.next_due_ms(), Some(7000));

        // Reminder-only store (fired reminders are ignored).
        let rem_dir = temp_dir("zalo-sched-next-due-rem");
        let rem_store = SchedulerStore::open(&rem_dir);
        rem_store
            .reminders_add(json!({ "title": "old", "remindAt": 100, "fired": true }))
            .unwrap();
        assert_eq!(rem_store.next_due_ms(), None);
        rem_store
            .reminders_add(json!({ "title": "r", "remindAt": 8000 }))
            .unwrap();
        assert_eq!(rem_store.next_due_ms(), Some(8000));

        // Earliest of both: a reminder before the earliest scheduled message wins.
        store
            .reminders_add(json!({ "title": "r1", "remindAt": 8000 }))
            .unwrap();
        assert_eq!(store.next_due_ms(), Some(7000));
        store
            .reminders_add(json!({ "title": "r2", "remindAt": 3000 }))
            .unwrap();
        assert_eq!(store.next_due_ms(), Some(3000));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&rem_dir);
    }

    #[test]
    fn plan_wait_parks_when_idle_sleeps_until_due_and_backs_off_after_failed_tick() {
        let retry = Duration::from_secs(5);
        let plan = |due: Option<i64>, upcoming, after_tick| plan_wait(due, upcoming, 1_000, after_tick, retry);
        assert_eq!(plan(None, None, false), Wait::Park);
        assert_eq!(plan(None, None, true), Wait::Park);
        assert_eq!(plan(Some(1_000), None, false), Wait::Now);
        assert_eq!(plan(Some(500), Some(1_250), false), Wait::Now);
        // Still due right after a tick -> transient failure -> retry delay, never a busy loop.
        assert_eq!(plan(Some(500), None, true), Wait::Sleep(retry));
        // Unless something else is due before that.
        assert_eq!(plan(Some(500), Some(9_000), true), Wait::Sleep(retry));
        assert_eq!(plan(Some(500), Some(1_250), true), Wait::Sleep(Duration::from_millis(250)));
        assert_eq!(plan(Some(1_250), Some(1_250), false), Wait::Sleep(Duration::from_millis(250)));
        // Far-future items are capped so wall-clock jumps are noticed within a minute.
        let far = Some(1_000 + 3_600_000);
        assert_eq!(plan(far, far, false), Wait::Sleep(Duration::from_secs(60)));

        let mut r = Duration::from_millis(RETRY_BASE_MS);
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(r.as_secs());
            r = next_retry(r);
        }
        assert_eq!(seen, [5, 10, 20, 40, 60, 60]);
    }

    /// Drives `run_scheduler_loop` with a tick that fires (and removes) due reminders and reports
    /// their ids, so wakeups can be observed without an `EmbeddedCore`.
    fn spawn_test_loop(
        store: &Arc<SchedulerStore>,
    ) -> (
        tokio::task::JoinHandle<()>,
        tokio::sync::mpsc::UnboundedReceiver<Vec<String>>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<String>>();
        let tick_store = Arc::clone(store);
        let handle = tokio::spawn(run_scheduler_loop(Arc::clone(store), move |now| {
            let store = Arc::clone(&tick_store);
            let tx = tx.clone();
            async move {
                let ids: Vec<String> = store
                    .due_reminders(now)
                    .iter()
                    .filter_map(|r| r["id"].as_str().map(str::to_string))
                    .collect();
                for id in &ids {
                    let _ = store.reminders_remove(id);
                }
                let _ = tx.send(ids);
            }
        }));
        (handle, rx)
    }

    #[tokio::test]
    async fn scheduler_loop_parks_when_idle_and_wakes_on_add_remove_and_earlier_item() {
        use tokio::time::{timeout, Instant};

        let dir = temp_dir("zalo-sched-loop");
        let store = Arc::new(SchedulerStore::open(&dir));
        let (handle, mut rx) = spawn_test_loop(&store);

        // Idle: parked, no ticks at all.
        assert!(timeout(Duration::from_millis(200), rx.recv()).await.is_err());

        // Adding an already-due item wakes the parked loop immediately.
        store
            .reminders_add(json!({ "id": "r-now", "remindAt": now_ms() }))
            .unwrap();
        let ids = timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ids, ["r-now"]);

        // A future item fires at its due time, not before.
        let t0 = Instant::now();
        store
            .reminders_add(json!({ "id": "r-soon", "remindAt": now_ms() + 300 }))
            .unwrap();
        let ids = timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ids, ["r-soon"]);
        assert!(t0.elapsed() >= Duration::from_millis(250), "fired early: {:?}", t0.elapsed());

        // An item removed before it is due never fires (the loop re-plans on remove).
        store
            .reminders_add(json!({ "id": "r-gone", "remindAt": now_ms() + 150 }))
            .unwrap();
        store.reminders_remove("r-gone").unwrap();
        assert!(timeout(Duration::from_millis(400), rx.recv()).await.is_err());

        // While sleeping toward a far item, adding an earlier one wakes the loop early.
        store
            .reminders_add(json!({ "id": "r-late", "remindAt": now_ms() + 30_000 }))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let t1 = Instant::now();
        store
            .reminders_add(json!({ "id": "r-early", "remindAt": now_ms() + 100 }))
            .unwrap();
        let ids = timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ids, ["r-early"]);
        assert!(t1.elapsed() < Duration::from_secs(2));
        assert!(store.next_due_ms().is_some());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_reminder_is_on_time_while_a_message_cannot_be_sent() {
        use tokio::time::{timeout, Instant};

        let dir = temp_dir("zalo-sched-stuck");
        let store = Arc::new(SchedulerStore::open(&dir));
        let started = Instant::now();
        store.reminders_add(json!({ "id": "r", "remindAt": now_ms() + 700 })).unwrap();
        // The ticks here don't do anything about messages, as if there was no connection.
        store.scheduled_add(message("stuck", "9", now_ms() + 100)).unwrap();
        let (handle, mut rx) = spawn_test_loop(&store);
        for expected in [vec![], vec!["r".to_string()]] {
            assert_eq!(timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap(), expected);
        }
        assert!(started.elapsed() >= Duration::from_millis(650), "too early: {:?}", started.elapsed());
        // From here on there is only the retry to wait for.
        assert!(timeout(Duration::from_millis(500), rx.recv()).await.is_err());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scheduler_loop_wakes_on_reload_from_disk() {
        use tokio::time::timeout;

        let dir = temp_dir("zalo-sched-reload");
        let store = Arc::new(SchedulerStore::open(&dir));
        let (handle, mut rx) = spawn_test_loop(&store);
        assert!(timeout(Duration::from_millis(100), rx.recv()).await.is_err());

        // A restored backup rewrites reminders.json out-of-band, then reloads.
        let restored = json!([{ "id": "r-restored", "remindAt": now_ms() - 1 }]);
        fs::write(dir.join("reminders.json"), restored.to_string()).unwrap();
        store.reload_from_disk();
        let ids = timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ids, ["r-restored"]);

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
