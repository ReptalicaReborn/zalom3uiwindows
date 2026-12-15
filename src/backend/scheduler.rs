//! Background scheduler for delayed messages (`scheduled.json`) and desktop
//! reminders (`reminders.json`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use rand::RngCore;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use zalo_server::embedded::Body;

use crate::backend::core_manager::CoreManager;
use crate::backend::events::show_desktop_notification;
use crate::backend::settings_store::atomic_write_bytes;
use crate::backend::BackendEvent;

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

fn load_json_array(path: &Path) -> Vec<Value> {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) {
            return items;
        }
    }
    Vec::new()
}

fn save_json_array(path: &Path, items: &[Value]) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(items)
        .map_err(|e| format!("Failed to serialize {}: {e}", path.display()))?;
    atomic_write_bytes(path, &bytes)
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
    scheduled_path: PathBuf,
    reminders_path: PathBuf,
    scheduled: Mutex<Vec<Value>>,
    reminders: Mutex<Vec<Value>>,
    /// Wakes the scheduler loop whenever the set of items (and so the next due time) changes.
    notify: Notify,
}

impl SchedulerStore {
    pub fn open(root_dir: &Path) -> Self {
        let scheduled_path = root_dir.join("scheduled.json");
        let reminders_path = root_dir.join("reminders.json");
        let scheduled = load_json_array(&scheduled_path);
        let reminders = load_json_array(&reminders_path);
        Self {
            scheduled_path,
            reminders_path,
            scheduled: Mutex::new(scheduled),
            reminders: Mutex::new(reminders),
            notify: Notify::new(),
        }
    }

    pub fn reload_from_disk(&self) {
        if let Ok(mut guard) = self.scheduled.lock() {
            *guard = load_json_array(&self.scheduled_path);
        }
        if let Ok(mut guard) = self.reminders.lock() {
            *guard = load_json_array(&self.reminders_path);
        }
        self.notify.notify_one();
    }

    pub fn scheduled_list(&self) -> Value {
        let items = self
            .scheduled
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Value::Array(items)
    }

    pub fn scheduled_add(&self, mut item: Value) -> Result<Value, String> {
        let obj = item
            .as_object_mut()
            .ok_or_else(|| "Scheduled item must be a JSON object".to_string())?;
        let has_id = obj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_id {
            obj.insert("id".to_string(), Value::String(new_item_id("sched")));
        }
        if !obj.contains_key("createdAt") {
            obj.insert("createdAt".to_string(), json!(now_ms()));
        }

        let snapshot = {
            let mut guard = self
                .scheduled
                .lock()
                .map_err(|_| "Scheduled lock poisoned".to_string())?;
            guard.push(item.clone());
            guard.clone()
        };
        self.notify.notify_one();
        save_json_array(&self.scheduled_path, &snapshot)?;
        Ok(item)
    }

    pub fn scheduled_remove(&self, id: &str) -> Result<(), String> {
        let snapshot = {
            let mut guard = self
                .scheduled
                .lock()
                .map_err(|_| "Scheduled lock poisoned".to_string())?;
            guard.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
            guard.clone()
        };
        self.notify.notify_one();
        save_json_array(&self.scheduled_path, &snapshot)
    }

    pub fn reminders_list(&self) -> Value {
        let items = self
            .reminders
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Value::Array(items)
    }

    pub fn reminders_add(&self, mut item: Value) -> Result<Value, String> {
        let obj = item
            .as_object_mut()
            .ok_or_else(|| "Reminder item must be a JSON object".to_string())?;
        let has_id = obj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_id {
            obj.insert("id".to_string(), Value::String(new_item_id("rem")));
        }
        if !obj.contains_key("createdAt") {
            obj.insert("createdAt".to_string(), json!(now_ms()));
        }

        let snapshot = {
            let mut guard = self
                .reminders
                .lock()
                .map_err(|_| "Reminders lock poisoned".to_string())?;
            guard.push(item.clone());
            guard.clone()
        };
        self.notify.notify_one();
        save_json_array(&self.reminders_path, &snapshot)?;
        Ok(item)
    }

    pub fn reminders_remove(&self, id: &str) -> Result<(), String> {
        let snapshot = {
            let mut guard = self
                .reminders
                .lock()
                .map_err(|_| "Reminders lock poisoned".to_string())?;
            guard.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
            guard.clone()
        };
        self.notify.notify_one();
        save_json_array(&self.reminders_path, &snapshot)
    }

    /// Earliest due timestamp (epoch ms) across scheduled messages and unfired reminders.
    pub fn next_due_ms(&self) -> Option<i64> {
        let sched_min = self
            .scheduled
            .lock()
            .ok()
            .and_then(|g| g.iter().filter_map(extract_due_ms).min());
        let rem_min = self.reminders.lock().ok().and_then(|g| {
            g.iter()
                .filter(|item| !item.get("fired").and_then(Value::as_bool).unwrap_or(false))
                .filter_map(extract_due_ms)
                .min()
        });
        match (sched_min, rem_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Returns scheduled messages whose due timestamp is `<= current_ms`.
    pub fn due_scheduled(&self, current_ms: i64) -> Vec<Value> {
        self.scheduled
            .lock()
            .map(|g| {
                g.iter()
                    .filter(|item| extract_due_ms(item).is_some_and(|due| due <= current_ms))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns reminders whose due timestamp is `<= current_ms`.
    pub fn due_reminders(&self, current_ms: i64) -> Vec<Value> {
        self.reminders
            .lock()
            .map(|g| {
                g.iter()
                    .filter(|item| {
                        let already_fired =
                            item.get("fired").and_then(Value::as_bool).unwrap_or(false);
                        !already_fired && extract_due_ms(item).is_some_and(|due| due <= current_ms)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Sends every due scheduled message once (used by the background loop and tests).
pub async fn process_scheduled_due(
    store: &SchedulerStore,
    core_mgr: &CoreManager,
    current_ms: i64,
) -> usize {
    let due = store.due_scheduled(current_ms);
    let mut sent_count = 0usize;

    for item in due {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let kind = item
            .get("threadKind")
            .or_else(|| item.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("user");
        let thread_id = item
            .get("threadId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        if thread_id.is_empty() || text.is_empty() {
            let _ = store.scheduled_remove(&id);
            continue;
        }

        let path = format!("/api/threads/{kind}/{thread_id}/messages");
        let payload = json!({ "text": text }).to_string();
        match core_mgr
            .request(
                "POST",
                &path,
                Some("application/json"),
                Body::from(payload.into_bytes()),
            )
            .await
        {
            Ok(res) if res.status == 200 || res.status == 201 => {
                let _ = store.scheduled_remove(&id);
                sent_count += 1;
            }
            Ok(res) if res.status == 400 || res.status == 404 => {
                // Permanent client error: drop invalid scheduled message.
                let _ = store.scheduled_remove(&id);
            }
            _ => {
                // Transient (e.g. 409 logged out / offline): keep for retry on next tick.
            }
        }
    }

    sent_count
}

/// Fires every due reminder at `current_ms` (desktop notification + toast) and removes it.
fn fire_due_reminders(
    store: &SchedulerStore,
    event_tx: &broadcast::Sender<BackendEvent>,
    current_ms: i64,
) {
    for rem in store.due_reminders(current_ms) {
        let id = rem
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = rem
            .get("title")
            .or_else(|| rem.get("threadName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Zalỏ Reminder");
        let body = rem
            .get("text")
            .or_else(|| rem.get("body"))
            .or_else(|| rem.get("note"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Scheduled reminder");

        show_desktop_notification(title, body);
        let _ = event_tx.send(BackendEvent::Toast(format!("Reminder: {title} — {body}")));
        let _ = store.reminders_remove(&id);
    }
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
/// then failed transiently, so it is retried after `retry` instead of spinning.
fn plan_wait(next_due: Option<i64>, now: i64, after_tick: bool, retry: Duration) -> Wait {
    match next_due {
        None => Wait::Park,
        Some(d) if d <= now => {
            if after_tick {
                Wait::Sleep(retry)
            } else {
                Wait::Now
            }
        }
        Some(d) => Wait::Sleep(Duration::from_millis((d - now).min(MAX_SLEEP_MS) as u64)),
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
    let mut after_tick = false;
    let mut retry = Duration::from_millis(RETRY_BASE_MS);
    loop {
        match plan_wait(store.next_due_ms(), now_ms(), after_tick, retry) {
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
                retry = Duration::from_millis(RETRY_BASE_MS);
            }
            Wait::Sleep(d) => {
                let backing_off = after_tick && store.next_due_ms().is_some_and(|due| due <= now_ms());
                tokio::select! {
                    _ = tokio::time::sleep(d) => {
                        if backing_off {
                            retry = next_retry(retry);
                        }
                    }
                    _ = store.notify.notified() => {
                        retry = Duration::from_millis(RETRY_BASE_MS);
                    }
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
    event_tx: broadcast::Sender<BackendEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let tick_store = Arc::clone(&store);
        run_scheduler_loop(store, move |now| {
            let store = Arc::clone(&tick_store);
            let core_mgr = Arc::clone(&core_mgr);
            let event_tx = event_tx.clone();
            async move {
                let sent = process_scheduled_due(&store, &core_mgr, now).await;
                if sent > 0 {
                    let _ = event_tx.send(BackendEvent::Toast(format!(
                        "Sent {sent} scheduled message(s)"
                    )));
                }
                fire_due_reminders(&store, &event_tx, now);
            }
        })
        .await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::settings_store::SettingsStore;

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

    #[tokio::test]
    async fn due_scheduled_retries_when_logged_out_409() {
        let dir = temp_dir("zalo-sched-retry");
        let settings = Arc::new(SettingsStore::open(&dir));
        let core_mgr = CoreManager::new(dir.clone(), settings);
        core_mgr.start().unwrap();

        let store = SchedulerStore::open(&dir);
        store
            .scheduled_add(json!({
                "threadKind": "user",
                "threadId": "100",
                "text": "Queued while offline",
                "sendAt": 100
            }))
            .unwrap();

        // Core is logged out -> POST returns 409 -> item stays queued for retry!
        let sent = process_scheduled_due(&store, &core_mgr, 500).await;
        assert_eq!(sent, 0);
        assert_eq!(store.scheduled_list().as_array().unwrap().len(), 1);

        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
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
        assert_eq!(plan_wait(None, 1_000, false, retry), Wait::Park);
        assert_eq!(plan_wait(None, 1_000, true, retry), Wait::Park);
        assert_eq!(plan_wait(Some(1_000), 1_000, false, retry), Wait::Now);
        assert_eq!(plan_wait(Some(500), 1_000, false, retry), Wait::Now);
        // Still due right after a tick -> transient failure -> retry delay, never a busy loop.
        assert_eq!(plan_wait(Some(500), 1_000, true, retry), Wait::Sleep(retry));
        assert_eq!(
            plan_wait(Some(1_250), 1_000, false, retry),
            Wait::Sleep(Duration::from_millis(250))
        );
        // Far-future items are capped so wall-clock jumps are noticed within a minute.
        assert_eq!(
            plan_wait(Some(1_000 + 3_600_000), 1_000, false, retry),
            Wait::Sleep(Duration::from_secs(60))
        );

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
