//! Drives [`ZaloApp::update`] against a stand-in core, to check what a click sends and what the app
//! makes of the answer. There is no window involved.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use tokio::sync::mpsc;

use super::runtime::{Effect, Task};
use super::*;
use crate::backend::daemon_client::tests::spawn_test_ipc;
use crate::backend::daemon_ipc::DaemonIpcHandle;
use crate::backend::notifications;
use crate::backend::settings_store::SettingsStore;
use crate::backend::stand_in_core::{eventually, Call, StandInCore};
use crate::backend::tray::TrayCommand;
use crate::models::ConcealedList;

struct Rig {
    app: ZaloApp,
    core: StandInCore,
    dir: PathBuf,
    /// What came of the tasks that [`Self::start`] started.
    done: mpsc::UnboundedReceiver<Message>,
    started: mpsc::UnboundedSender<Message>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Rig {
    /// The app, signed in as `me`, attached to a stand-in core.
    async fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zalo-flow-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = StandInCore::start().await;
        SettingsStore::open(&dir).save(core.settings()).unwrap();
        let mut app = ZaloApp::from_backend(DesktopBackend::with_root_dir(dir.clone()));
        app.status = SessionStatus {
            state: "ready".to_string(),
            own_id: Some("me".to_string()),
            ..Default::default()
        };
        // The backend says at first that a remote server doesn't tell which chats are hidden.
        let concealed = app.backend.presence.watch_concealed();
        eventually("it looked for them", || *concealed.borrow() != ConcealedChats::Unknown).await;
        app.concealed = ConcealedChats::Known(Default::default());
        app.backend.presence.set_concealed(app.concealed.clone());
        let (started, done) = mpsc::unbounded_channel();
        Self { app, core, dir, done, started }
    }

    /// From now on there is a background process between the window and the core, as there is unless
    /// it can't be started.
    async fn attach_to_daemon(&mut self) -> DaemonIpcHandle {
        let (daemon, _) = spawn_test_ipc(&self.dir).await;
        let backend = DesktopBackend::with_daemon(self.dir.clone(), daemon.lock.clone());
        let status = std::mem::take(&mut self.app.status);
        self.app = ZaloApp::from_backend(backend);
        self.app.status = status;
        self.app.concealed = ConcealedChats::Known(Default::default());
        eventually("the window attached", || daemon.state.attached_gui_pid().is_some()).await;
        daemon
    }

    /// Dispatches `msg` and starts what it asks for. As in the app, that runs side by side.
    fn start(&mut self, msg: Message) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut queue = VecDeque::from([self.app.update(msg)]);
        while let Some(task) = queue.pop_front() {
            match task {
                Task::None => {}
                Task::Done(msg) => queue.push_back(self.app.update(msg)),
                Task::Future(future) => {
                    let started = self.started.clone();
                    tokio::spawn(async move { started.send(future.await) });
                }
                Task::Effect(effect) => effects.push(effect),
                Task::Batch(tasks) => queue.extend(tasks),
            }
        }
        effects
    }

    /// Dispatches the next thing that comes of what was started, and says whether that was it.
    async fn go_on(&mut self, until: impl Fn(&Message) -> bool) -> (bool, Vec<Effect>) {
        let msg = tokio::time::timeout(Duration::from_secs(20), self.done.recv());
        let msg = msg.await.expect("nothing happened any more").unwrap();
        (until(&msg), self.start(msg))
    }

    /// Goes on until the app quits.
    async fn until_it_quits(&mut self) {
        while self.go_on(|_| true).await.1 != [Effect::Quit] {}
    }

    /// Dispatches `msg` and everything that follows from it, until nothing is left to do.
    async fn send(&mut self, msg: Message) -> Vec<Effect> {
        let task = self.app.update(msg);
        self.finish(task).await
    }

    async fn finish(&mut self, task: Task<Message>) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut queue = VecDeque::from([task]);
        while let Some(task) = queue.pop_front() {
            match task {
                Task::None => {}
                Task::Done(msg) => queue.push_back(self.app.update(msg)),
                Task::Future(future) => {
                    let msg = tokio::time::timeout(Duration::from_secs(20), future)
                        .await
                        .expect("a task never finished");
                    queue.push_back(self.app.update(msg));
                }
                // The message box is part of the window, and reports what is typed in it.
                Task::Effect(Effect::TypeInComposer { over, text }) => {
                    let mut typed = self.app.composer_text.clone();
                    typed.replace_range(over.unwrap_or(typed.len()..typed.len()), &text);
                    queue.push_back(self.app.update(Message::ComposerTextChanged(typed)));
                }
                Task::Effect(effect) => effects.push(effect),
                Task::Batch(tasks) => queue.extend(tasks),
            }
        }
        effects
    }

    /// The account has these chats, and the app has loaded them.
    async fn chats(&mut self, threads: Value) {
        self.core.reply("GET /api/threads", 200, threads);
        let task = self.app.fetch_threads_task();
        self.finish(task).await;
    }

    /// A backend event, as the core's `/ws` sends it.
    async fn event(&mut self, event: Value) {
        self.send(Message::Backend(BackendEvent::ZaloRaw(event.to_string()))).await;
    }

    /// Draws the picture at `url`, and loads it if that asks for it. Returns whether it's there.
    async fn draw(&mut self, url: &str) -> bool {
        self.app.image_or_load(url, pictures::MAX_SIDE);
        for (url, side) in self.app.pictures.take_wanted() {
            if let Some(task) = self.app.queue_picture_fetch(&url, side) {
                self.finish(task).await;
            }
        }
        self.app.image(url).is_some()
    }

    fn toast(&self) -> &str {
        self.app.toast.as_ref().map(|(text, _)| text.as_str()).unwrap_or("")
    }
}

fn user(id: &str) -> ThreadRef {
    ThreadRef::new("user", id)
}

fn group(id: &str) -> ThreadRef {
    ThreadRef::new("group", id)
}

fn escape() -> Message {
    Message::KeyPressed { key: "escape".to_string(), modifiers: Modifiers::default() }
}

fn message(id: &str, chat: &ThreadRef, ts: i64, text: &str) -> Value {
    json!({ "id": id, "threadId": chat.id, "threadKind": chat.kind, "fromId": "x", "ts": ts, "text": text })
}

fn messages(chat: &ThreadRef, ids: std::ops::Range<i64>) -> Value {
    json!({ "messages": ids.map(|n| message(&format!("m{n}"), chat, n * 1000, "hi")).collect::<Vec<_>>() })
}

fn label(id: i64, text: &str, threads: Value) -> Value {
    json!({
        "id": id, "text": text, "textKey": format!("LABEL_{id}"), "color": "#FF0000", "emoji": "💼",
        "offset": 2, "createTime": 1_700_000_000_000i64, "threads": threads,
    })
}

#[tokio::test]
async fn labelling_a_chat_keeps_the_rest_of_the_label_list() {
    let mut rig = Rig::new().await;
    let work = label(7, "Work", json!([{ "kind": "user", "id": "111" }]));
    let family = label(8, "Family", json!([{ "kind": "group", "id": "222" }]));
    rig.core.reply("GET /api/labels", 200, json!({ "version": 3, "labels": [work, family] }));
    let task = rig.app.fetch_labels_task();
    rig.finish(task).await;
    assert_eq!(rig.app.labels.len(), 2);

    // Another device labels a chat; this window doesn't know yet.
    let work_now = label(7, "Work", json!([{ "kind": "user", "id": "111" }, { "kind": "user", "id": "333" }]));
    rig.core.reply("GET /api/labels", 200, json!({ "version": 4, "labels": [work_now, family] }));
    let saved = label(
        7,
        "Work",
        json!([{ "kind": "user", "id": "111" }, { "kind": "user", "id": "333" }, { "kind": "group", "id": "444" }]),
    );
    rig.core.reply("PUT /api/labels", 200, json!({ "version": 5, "labels": [saved, family] }));

    rig.send(Message::ToggleThreadLabel { label_id: 7, thread: group("444") }).await;
    assert_eq!(rig.core.sent("PUT /api/labels"), [json!({ "version": 4, "labels": [saved, family] })]);
    assert!(rig.app.labels[0].has_thread("group", "444"));
    assert!(rig.app.labels[0].has_thread("user", "333"));

    // A save that fails must not leave the chip looking as if it had worked.
    rig.core.reply("GET /api/labels", 200, json!({ "version": 5, "labels": [saved, family] }));
    rig.core.fail("PUT /api/labels", "Zalo is unreachable");
    rig.send(Message::ToggleThreadLabel { label_id: 8, thread: group("444") }).await;
    assert!(!rig.app.labels[1].has_thread("group", "444"));
    assert!(rig.toast().contains("Zalo is unreachable"), "{}", rig.toast());
}

#[tokio::test]
async fn a_label_filter_ends_with_its_label() {
    let mut rig = Rig::new().await;
    rig.core.reply("GET /api/labels", 200, json!({ "version": 1, "labels": [label(7, "Work", json!([]))] }));
    rig.send(Message::SetLabelsEnabled(true)).await;
    rig.send(Message::SelectLabelFilter(Some(7))).await;
    assert_eq!(rig.app.active_label_id, Some(7));

    // Deleted on the phone.
    rig.core.reply("GET /api/labels", 200, json!({ "version": 2, "labels": [] }));
    rig.event(json!({ "type": "labels" })).await;
    assert_eq!(rig.app.active_label_id, None);

    rig.core.reply("GET /api/labels", 200, json!({ "version": 3, "labels": [label(9, "Home", json!([]))] }));
    rig.event(json!({ "type": "labels" })).await;
    rig.send(Message::SelectLabelFilter(Some(9))).await;
    rig.send(Message::SetLabelsEnabled(false)).await;
    assert_eq!(rig.app.active_label_id, None);
}

#[tokio::test]
async fn global_search_shows_the_hits_for_what_is_typed_now() {
    let mut rig = Rig::new().await;
    let hit = |text: &str| {
        json!({ "results": [{
            "threadId": "111", "threadKind": "user", "threadName": "Đức", "threadAvatar": "",
            "message": { "id": "m1", "threadId": "111", "threadKind": "user", "ts": 5, "text": text },
        }] })
    };
    rig.core.reply("GET /api/search", 200, hit("ăn trưa"));
    let slow = rig.app.update(Message::GlobalSearchChanged("trua".to_string()));
    rig.core.reply("GET /api/search", 200, hit("ăn tối"));
    rig.send(Message::GlobalSearchChanged("an toi".to_string())).await;
    assert_eq!(rig.app.search_hits.len(), 1);

    // The first request is answered last.
    rig.core.reply("GET /api/search", 200, hit("ăn trưa"));
    rig.finish(slow).await;
    assert_eq!(rig.app.search_hits[0].message.text, "ăn tối");
}

#[tokio::test]
async fn history_sync_reports_progress_and_the_reason_it_failed() {
    let mut rig = Rig::new().await;
    let status = |state: &str, progress: u8, log: Value| {
        json!({ "state": state, "progress": progress, "error": null, "detail": "", "expectedMessages": null,
            "counts": null, "log": log })
    };
    rig.core.reply("GET /api/history-sync/status", 200, status("idle", 0, json!([])));
    rig.send(Message::ToggleListMenu).await;
    rig.send(Message::OpenHistorySyncModal).await;
    assert!(!rig.app.history_sync.is_running() && !rig.app.list_menu_open);

    rig.core.reply("POST /api/history-sync/start", 202, status("waiting_for_phone", 5, json!([])));
    rig.send(Message::StartHistorySync).await;
    assert!(rig.app.history_sync.is_running());

    rig.core.reply("GET /api/history-sync/status", 200, status("downloading", 30, json!(["Asked the phone"])));
    rig.event(json!({ "type": "history_sync", "state": "downloading", "progress": 30, "detail": "12 MB" })).await;
    assert_eq!((rig.app.history_sync.progress, rig.app.history_sync.log.len()), (30, 1));

    rig.app.no_more_history_threads.insert("user:111".to_string());
    rig.event(json!({ "type": "history_sync", "state": "importing", "progress": 80,
        "counts": { "imported": 4, "conversations": 2 } }))
        .await;
    assert!(rig.app.no_more_history_threads.is_empty(), "older messages can be loaded again");

    let failed = json!({ "state": "failed", "progress": 80, "error": "The phone went offline.", "log": ["…"] });
    rig.core.reply("GET /api/history-sync/status", 200, failed);
    rig.event(json!({ "type": "history_sync", "state": "failed", "progress": 80, "error": "The phone went offline." }))
        .await;
    assert_eq!(rig.app.history_sync.summary(), "The phone went offline.");
    assert!(!rig.app.history_sync.is_running(), "it can be started again");

    rig.core.fail("POST /api/history-sync/start", "Log in first");
    rig.send(Message::StartHistorySync).await;
    assert!(rig.toast().contains("Log in first"), "{}", rig.toast());
}

#[tokio::test]
async fn a_history_sync_on_screen_ends_even_if_its_last_event_got_lost() {
    let mut rig = Rig::new().await;
    let status = |state: &str, log: Value| json!({ "state": state, "progress": 50, "log": log });
    rig.core.reply("GET /api/history-sync/status", 200, status("downloading", json!(["Asked the phone"])));
    rig.send(Message::OpenHistorySyncModal).await;
    assert_eq!(rig.app.tick_interval(), Some(Duration::from_secs(3)));

    rig.core.reply("GET /api/history-sync/status", 200, status("done", json!(["Asked the phone", "Done"])));
    let loaded = rig.core.calls("GET /api/threads").len();
    rig.send(Message::Tick).await;
    assert_eq!((rig.app.history_sync.title(), rig.app.history_sync.log.len()), ("Sync complete", 2));
    assert_eq!(rig.core.calls("GET /api/threads").len(), loaded + 1);

    let asked = rig.core.calls("GET /api/history-sync/status").len();
    rig.app.history_sync_checked_ms = 0;
    rig.send(Message::Tick).await;
    rig.app.history_sync.state = "downloading".to_string();
    rig.app.active_modal = None;
    rig.send(Message::Tick).await;
    assert_eq!(rig.core.calls("GET /api/history-sync/status").len(), asked, "nothing to wait for or to show");
}

#[tokio::test]
async fn a_session_that_ends_takes_its_chats_along() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Đức" }])).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.app.friends = serde_json::from_value(json!([{ "id": "111", "name": "Đức" }])).unwrap();
    rig.send(Message::OpenMuteModal(user("111"))).await;

    rig.event(json!({ "type": "status", "status": { "state": "disconnected", "ownId": "me" } })).await;
    assert_eq!(rig.app.threads.len(), 1, "a lost connection is not a lost account");

    rig.event(json!({ "type": "status", "status": { "state": "logged_out", "ownId": "me" } })).await;
    assert!(rig.app.threads.is_empty() && rig.app.friends.is_empty());
    assert_eq!((&rig.app.active_thread, rig.app.active_modal.is_none()), (&None, true));

    rig.core.reply("GET /api/threads", 200, json!([{ "id": "222", "kind": "group", "name": "Team" }]));
    rig.event(json!({ "type": "status", "status": { "state": "ready", "ownId": "other" } })).await;
    assert_eq!(rig.app.threads[0].id, "222");
}

/// The account has these chats, of which the ones in `hidden` are hidden in Zalo behind 7193.
async fn with_hidden_chats(chats: Value, hidden: &[&str]) -> Rig {
    let mut rig = Rig::new().await;
    rig.conceal(hidden).await;
    rig.chats(chats).await;
    rig
}

impl Rig {
    /// The backend found out that these chats are hidden in Zalo.
    async fn conceal(&mut self, chats: &[&str]) {
        self.app.backend.presence.set_concealed(ConcealedChats::Known(ConcealedList {
            pin_md5: zalo_proto::md5_hex(b"7193"),
            chats: chats.iter().map(|chat| chat.to_string()).collect(),
        }));
        self.send(Message::ConcealedChatsChanged).await;
    }

    fn listed(&self) -> Vec<&str> {
        self.app.threads.iter().map(|chat| chat.id.as_str()).collect()
    }

    fn asks_for_the_pin(&self) -> bool {
        matches!(self.app.active_modal, Some(ActiveModal::HiddenChatPin(_)))
    }

    async fn enter_pin(&mut self, pin: &str) {
        self.send(Message::HiddenPinInputChanged(pin.to_string())).await;
        self.send(Message::SubmitHiddenChatPin).await;
    }
}

fn lan_and_minh() -> Value {
    let chat = |id: &str, name: &str, unread: i32| {
        json!({ "id": id, "kind": "user", "name": name, "unread": unread,
                "lastMessage": message("m1", &user(id), 1000, "the ring") })
    };
    json!([chat("111", "Lan", 2), chat("222", "Minh", 1)])
}

#[tokio::test]
async fn a_chat_hidden_in_zalo_stays_out_of_sight() {
    let mut rig = with_hidden_chats(lan_and_minh(), &["user:111"]).await;
    assert_eq!(rig.listed(), ["222"]);
    assert_eq!(rig.app.title(), "(1) Zalỏ");
    assert!(rig.app.out_of_sight("user:111") && !rig.app.out_of_sight("user:222"));

    // It isn't found by its name or by what was written in it, and what it has waiting stays that way.
    let hit = |id: &str| json!({
        "threadId": id, "threadKind": "user", "threadName": id, "message": message("m1", &user(id), 1000, "the ring"),
    });
    rig.core.reply("GET /api/search", 200, json!({ "results": [hit("111"), hit("222")] }));
    rig.send(Message::ToggleGlobalSearch).await;
    rig.send(Message::GlobalSearchChanged("ring".to_string())).await;
    assert_eq!(rig.app.search_hits.iter().map(|hit| hit.thread_id.as_str()).collect::<Vec<_>>(), ["222"]);
    rig.send(Message::MarkAllRead).await;
    assert_eq!(rig.core.calls("POST /api/threads/user/222/read").len(), 1);
    assert_eq!(rig.core.calls("POST /api/threads/user/111/read").len(), 0);

    // Neither are the things that are kept about it.
    rig.app.reminder_items = serde_json::from_value(json!([
        { "id": "r1", "threadKey": "user:111", "text": "", "remindAt": 1 },
        { "id": "r2", "threadKey": "user:222", "text": "", "remindAt": 1 },
    ]))
    .unwrap();
    rig.app.scheduled_items = serde_json::from_value(json!([
        { "id": "s1", "kind": "user", "threadId": "111", "text": "", "sendAt": 1 },
        { "id": "s2", "kind": "user", "threadId": "222", "text": "", "sendAt": 1 },
    ]))
    .unwrap();
    let kept = |app: &ZaloApp| {
        let reminders = app.reminders_in_sight().into_iter().map(|item| item.id.clone());
        let scheduled = app.scheduled_in_sight().into_iter().map(|item| item.id.clone());
        reminders.chain(scheduled).collect::<Vec<_>>()
    };
    assert_eq!(kept(&rig.app), ["r2", "s2"]);
    rig.send(Message::SelectThread(user("111"))).await;
    rig.enter_pin("7193").await;
    assert_eq!(kept(&rig.app), ["r1", "r2", "s1", "s2"]);
}

#[tokio::test]
async fn a_hidden_chat_opens_with_its_pin_only() {
    let mut rig = with_hidden_chats(lan_and_minh(), &["user:111"]).await;
    // As from the list of friends, where its name is still found.
    let open = Message::OpenUserThread { user_id: "111".to_string(), name: "Lan".to_string() };
    rig.send(open.clone()).await;
    assert!(rig.asks_for_the_pin() && rig.app.active_thread.is_none());
    for wrong in ["", "1234", "user:111"] {
        rig.enter_pin(wrong).await;
        assert!(rig.asks_for_the_pin() && rig.app.active_thread.is_none(), "{wrong}");
        assert!(rig.app.hidden_pin_error.is_some() && rig.app.hidden_pin_input.is_empty());
    }
    assert_eq!(rig.core.calls("GET /api/threads/user/111/messages").len(), 0);
    rig.enter_pin(" 7193").await;
    assert_eq!(rig.app.active_thread, Some(user("111")));
    assert!(!rig.asks_for_the_pin());
    assert_eq!(rig.core.calls("GET /api/threads/user/111/messages").len(), 1);
    // Open, it is still nothing for the list.
    assert_eq!(rig.listed(), ["222"]);

    // Once it was left, the PIN is needed again.
    for leave in [Message::CloseActiveThread, Message::SelectThread(user("222"))] {
        rig.send(leave).await;
        rig.send(open.clone()).await;
        assert!(rig.asks_for_the_pin());
        assert_ne!(rig.app.active_thread, Some(user("111")));
        rig.enter_pin("7193").await;
        assert_eq!(rig.app.active_thread, Some(user("111")));
    }
}

#[tokio::test]
async fn the_pin_in_the_search_lists_the_hidden_chats() {
    let mut rig = with_hidden_chats(lan_and_minh(), &["user:111"]).await;
    rig.send(Message::ToggleGlobalSearch).await;
    rig.send(Message::GlobalSearchChanged("719".to_string())).await;
    assert!(!rig.app.hidden_chats_listed());
    let searches = rig.core.calls("GET /api/search").len();
    rig.send(Message::GlobalSearchChanged("7193".to_string())).await;
    assert!(rig.app.hidden_chats_listed());
    assert_eq!(rig.core.calls("GET /api/search").len(), searches);
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(rig.app.active_thread, Some(user("111")));

    // Closing the search, whichever way, takes the PIN back.
    for close in [Message::ToggleGlobalSearch, escape()] {
        rig.send(close).await;
        rig.send(Message::CloseActiveThread).await;
        rig.send(Message::ToggleGlobalSearch).await;
        assert!(rig.app.search_open && !rig.app.hidden_chats_listed());
        rig.send(Message::SelectThread(user("111"))).await;
        assert!(rig.asks_for_the_pin() && rig.app.active_thread.is_none());
        rig.send(Message::CloseModal).await;
        rig.send(Message::GlobalSearchChanged("7193".to_string())).await;
    }
}

#[tokio::test]
async fn a_chat_that_is_hidden_on_the_phone_disappears_here() {
    let mut rig = with_hidden_chats(lan_and_minh(), &[]).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.core.reply("GET /api/search", 200, json!({ "results": [{
        "threadId": "111", "threadKind": "user", "message": message("m1", &user("111"), 1000, "the ring"),
    }] }));
    rig.send(Message::ToggleGlobalSearch).await;
    rig.send(Message::GlobalSearchChanged("ring".to_string())).await;
    assert_eq!(rig.app.search_hits.len(), 1);

    rig.conceal(&["user:111"]).await;
    assert_eq!((rig.app.active_thread.as_ref(), rig.app.search_hits.len()), (None, 0));
    assert_eq!(rig.listed(), ["222"]);
    assert!(rig.toast().contains("hid this chat"), "{}", rig.toast());

    // Open with the PIN, it is left alone when another one is hidden.
    rig.send(Message::SelectThread(user("111"))).await;
    rig.enter_pin("7193").await;
    rig.conceal(&["user:111", "user:222"]).await;
    assert_eq!(rig.app.active_thread, Some(user("111")));
    assert!(rig.listed().is_empty());

    // No longer hidden: back in its place.
    rig.conceal(&[]).await;
    assert_eq!(rig.listed(), ["111", "222"]);
}

#[tokio::test]
async fn no_chat_is_shown_before_it_is_known_which_are_hidden() {
    let mut rig = Rig::new().await;
    rig.app.concealed = ConcealedChats::Unknown;
    rig.chats(lan_and_minh()).await;
    assert!(rig.listed().is_empty());
    rig.send(Message::SelectThread(user("222"))).await;
    assert!(rig.app.active_thread.is_none() && !rig.asks_for_the_pin());
    assert!(rig.toast().contains("Try again"), "{}", rig.toast());

    // Zalo doesn't tell: they all show up, along with a notice until it was read.
    rig.app.backend.presence.set_concealed(ConcealedChats::Unavailable);
    rig.send(Message::ConcealedChatsChanged).await;
    assert_eq!(rig.listed(), ["111", "222"]);
    rig.send(Message::DismissHiddenChatsNotice).await;
    assert!(rig.app.settings.hidden_chats_notice_read);
    // The next time that happens, it is news again.
    rig.conceal(&["user:111"]).await;
    assert_eq!(rig.listed(), ["222"]);
    assert!(!rig.app.settings.hidden_chats_notice_read);
}

#[tokio::test]
async fn a_click_on_a_notification_opens_its_chat() {
    let mut rig = with_hidden_chats(lan_and_minh(), &["user:222"]).await;
    let click = |chat| Message::Backend(BackendEvent::NotificationClicked { chat });
    // A window that just opened may not have looked yet which chats are hidden.
    rig.app.concealed = ConcealedChats::Unknown;
    rig.app.settings_open = true;
    rig.app.hidden_to_tray = true;
    let effects = rig.send(click(Some(user("111")))).await;
    assert!(effects.iter().any(|effect| matches!(effect, Effect::ShowWindow)));
    assert_eq!(rig.app.active_thread, Some(user("111")));
    assert!(!rig.app.settings_open && !rig.app.hidden_to_tray);

    // Hidden after its notification was shown.
    rig.send(click(Some(user("222")))).await;
    assert!(rig.asks_for_the_pin());
    rig.enter_pin("7193").await;
    assert_eq!(rig.app.active_thread, Some(user("222")));

    // That of a hidden chat doesn't say which one it is.
    rig.app.settings_open = true;
    rig.send(click(None)).await;
    assert!(rig.app.settings_open);
}

#[tokio::test]
async fn an_older_background_service_does_not_know_of_hidden_chats() {
    let mut rig = Rig::new().await;
    rig.app.concealed = ConcealedChats::Unknown;
    rig.app.backend.presence.set_concealed(ConcealedChats::Unknown);
    let mut boot = bootstrap(&rig, json!({ "state": "ready", "ownId": "me" }));
    boot.concealed_chats = None;
    rig.send(Message::DaemonBootstrapLoaded(Ok(*boot))).await;
    assert_eq!((rig.app.concealed.clone(), rig.listed()), (ConcealedChats::Unavailable, vec!["111"]));

    // What this version's service pushed is newer than what it answered.
    let mut rig = with_hidden_chats(lan_and_minh(), &["user:111"]).await;
    let boot = bootstrap(&rig, json!({ "state": "ready", "ownId": "me" }));
    rig.send(Message::DaemonBootstrapLoaded(Ok(*boot))).await;
    assert!(!rig.listed().contains(&"111"), "{:?}", rig.listed());
    assert!(rig.app.concealed.conceals("user:111"));
}

#[tokio::test]
async fn unmuting_sends_null() {
    let mut rig = Rig::new().await;
    rig.send(Message::MuteThread { tref: user("111"), duration: None }).await;
    rig.send(Message::MuteThread { tref: user("111"), duration: Some("8am") }).await;
    assert_eq!(
        rig.core.sent("PUT /api/threads/user/111/mute"),
        [json!({ "duration": null }), json!({ "duration": "8am" })]
    );
}

#[tokio::test]
async fn a_voice_message_belongs_to_the_chat_it_was_started_in() {
    let mut rig = Rig::new().await;
    rig.app.active_thread = Some(user("111"));
    rig.app.recording_voice_for = Some(user("111"));
    rig.send(Message::Tick).await;
    assert!(rig.app.recording_voice_for.is_some());
    rig.send(Message::SelectThread(user("222"))).await;
    assert_eq!(rig.app.recording_voice_for, None);

    let wav = rig.dir.join("voice-1.wav");
    std::fs::write(&wav, b"RIFF").unwrap();
    rig.core.fail("POST /api/threads/user/111/voice", "Zalo is unreachable");
    let task = rig.app.send_voice_message(user("111"), wav.clone(), 1500);
    rig.finish(task).await;
    assert!(wav.exists(), "the recording is the only copy left");
    assert!(rig.toast().contains("voice-1.wav"), "{}", rig.toast());

    rig.core.reply("POST /api/threads/user/111/voice", 201, json!({}));
    let task = rig.app.send_voice_message(user("111"), wav.clone(), 1500);
    rig.finish(task).await;
    assert!(!wav.exists());
    assert_eq!(rig.core.calls("POST /api/threads/user/111/voice").last().unwrap().query, "duration=1500");
}

#[tokio::test]
async fn forwarding_names_the_chats_and_keeps_the_order_of_the_messages() {
    let mut rig = Rig::new().await;
    let chat = user("111");
    rig.core.reply("GET /api/threads/user/111/messages", 200, messages(&chat, 1..4));
    rig.send(Message::SelectThread(chat)).await;

    rig.app.active_modal = Some(ActiveModal::Forward { msg_ids: vec!["m3".into(), "m1".into()] });
    rig.app.forward_targets = (0..23).map(|n| format!("group:{n}")).collect();
    rig.send(Message::ConfirmForward).await;
    let forwards = || -> Vec<Call> {
        rig.core.all_calls().into_iter().filter(|c| c.route.ends_with("/forward")).collect()
    };
    let routes: Vec<_> = forwards().into_iter().map(|c| c.route).collect();
    let route = |id: &str| format!("POST /api/threads/user/111/messages/{id}/forward");
    assert_eq!(routes, [route("m1"), route("m1"), route("m3"), route("m3")]);
    let to = |call: &Call| call.body["to"].as_array().unwrap().clone();
    let first: Vec<Value> = forwards()[..2].iter().flat_map(to).collect();
    assert_eq!((first.len(), &first[0]["kind"]), (23, &json!("group")));
    assert!(forwards().iter().all(|c| to(c).len() <= 20), "the core refuses more at once");
    assert_eq!(rig.toast(), "Messages forwarded.");

    rig.core.fail("POST /api/threads/user/111/messages/m3/forward", "Can't be forwarded");
    rig.app.active_modal = Some(ActiveModal::Forward { msg_ids: vec!["m3".into(), "m1".into()] });
    rig.app.forward_targets = ["group:1".to_string()].into();
    rig.send(Message::ConfirmForward).await;
    assert_eq!(rig.toast(), "1 of 2 not forwarded: HTTP 502: Can't be forwarded");
}

#[tokio::test]
async fn a_group_note_is_pinned_or_given_back() {
    let mut rig = Rig::new().await;
    rig.app.active_thread = Some(group("9"));
    rig.app.group_note_input = "Lunch at noon".to_string();
    rig.core.fail("POST /api/groups/9/notes", "Only admins can do this");
    rig.send(Message::CreateGroupNote("9".to_string())).await;
    assert_eq!(rig.app.group_note_input, "Lunch at noon");
    assert!(rig.toast().contains("Only admins"), "{}", rig.toast());

    rig.core.reply("POST /api/groups/9/notes", 201, json!({ "id": "1" }));
    rig.send(Message::CreateGroupNote("9".to_string())).await;
    assert_eq!(rig.app.group_note_input, "");
    assert_eq!(rig.core.sent("POST /api/groups/9/notes")[1], json!({ "title": "Lunch at noon", "pin": true }));
}

#[tokio::test]
async fn changing_one_preference_leaves_the_others_alone() {
    let mut rig = Rig::new().await;
    let stored = json!({ "keepRecalled": true, "readReceipts": false, "sendTyping": true });
    rig.core.reply("GET /api/prefs", 200, stored.clone());
    rig.core.reply("PUT /api/prefs", 200, stored);
    // Nothing is loaded yet, so the other two switches show defaults.
    rig.send(Message::SetKeepRecalled(true)).await;
    assert_eq!(rig.core.sent("PUT /api/prefs"), [json!({ "keepRecalled": true })]);
    assert!(!rig.app.core_prefs.read_receipts);

    rig.core.fail("PUT /api/prefs", "Zalo is unreachable");
    rig.send(Message::SetReadReceipts(true)).await;
    assert!(!rig.app.core_prefs.read_receipts, "the switch shows what is in force");
    assert!(rig.toast().contains("Zalo is unreachable"), "{}", rig.toast());
}

#[tokio::test]
async fn text_that_cannot_be_sent_is_never_lost() {
    let mut rig = Rig::new().await;
    rig.core.fail("POST /api/threads/group/9/messages", "Zalo is unreachable");
    rig.send(Message::SelectThread(group("9"))).await;
    rig.send(Message::ComposerTextChanged("hi @".to_string())).await;
    rig.send(Message::InsertMention { uid: "5".into(), name: "An".into(), over: 3..4 }).await;
    rig.send(Message::SendMessage).await;
    assert_eq!(rig.app.composer_text, "hi @An");
    assert_eq!(rig.app.settings.draft_mentions["group:9"], [("5".to_string(), "An".to_string())]);
    assert!(rig.app.messages_by_thread["group:9"].is_empty());

    // Something else was typed before the failure came back.
    let sending = rig.app.update(Message::SendMessage);
    assert_eq!(rig.app.composer_text, "");
    rig.send(Message::ComposerTextChanged("and then".to_string())).await;
    rig.finish(sending).await;
    assert_eq!(rig.app.composer_text, "and then\nhi @An");

    // Another chat was opened before it came back.
    let sending = rig.app.update(Message::SendMessage);
    rig.send(Message::SelectThread(user("111"))).await;
    rig.finish(sending).await;
    assert_eq!(rig.app.composer_text, "");
    rig.send(Message::SelectThread(group("9"))).await;
    assert_eq!(rig.app.composer_text, "and then\nhi @An");
}

#[tokio::test]
async fn a_draft_keeps_its_mentions_while_other_chats_are_open() {
    let mut rig = Rig::new().await;
    let route = "POST /api/threads/group/9/messages";
    rig.core.reply(route, 201, json!({ "msgId": "m1" }));
    rig.send(Message::SelectThread(group("9"))).await;
    rig.send(Message::ComposerTextChanged("hi @".to_string())).await;
    rig.send(Message::InsertMention { uid: "5".into(), name: "An".into(), over: 3..4 }).await;
    rig.send(Message::SelectThread(user("111"))).await;
    // The window may be closed in between, too.
    let kept = SettingsStore::open(&rig.dir).desktop_settings();
    assert_eq!(kept.draft_mentions["group:9"], [("5".to_string(), "An".to_string())]);
    rig.send(Message::SelectThread(group("9"))).await;
    rig.send(Message::SendMessage).await;
    assert_eq!(rig.core.sent(route)[0]["mentions"], json!([{ "uid": "5", "pos": 3, "len": 3 }]));
    assert!(rig.app.settings.draft_mentions.is_empty());

    // Another text has nothing to do with them.
    rig.send(Message::ComposerTextChanged("@".to_string())).await;
    rig.send(Message::InsertMention { uid: "5".into(), name: "An".into(), over: 0..1 }).await;
    rig.send(Message::ComposerTextChanged(String::new())).await;
    rig.send(Message::ComposerTextChanged("@An".to_string())).await;
    rig.send(Message::SendMessage).await;
    assert_eq!(rig.core.sent(route)[1], json!({ "text": "@An" }));
}

#[tokio::test]
async fn a_message_can_be_replied_to_while_it_is_being_sent() {
    let mut rig = Rig::new().await;
    let route = "POST /api/threads/user/111/messages";
    rig.core.reply(route, 201, json!({ "msgId": "m7" }));
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("See you at 7".to_string())).await;
    let sending = rig.app.update(Message::SendMessage);
    let shown = rig.app.messages_by_thread["user:111"][0].clone();
    rig.send(Message::ToggleMessageActions(shown.id.clone())).await;
    rig.finish(sending).await;
    assert_eq!(rig.app.expanded_msg_id.as_deref(), Some("m7"), "its menu stays open");

    // This time Zalo says so before the answer is in.
    rig.send(Message::ComposerTextChanged("Or at 8".to_string())).await;
    let sending = rig.app.update(Message::SendMessage);
    let shown = rig.app.messages_by_thread["user:111"].last().unwrap().clone();
    rig.send(Message::StartReply(shown)).await;
    let mut echo = message("m8", &user("111"), now_ms(), "Or at 8");
    echo["isSelf"] = json!(true);
    rig.event(json!({ "type": "message", "message": echo })).await;
    rig.finish(sending).await;
    rig.send(Message::ComposerTextChanged("Let's say 9".to_string())).await;
    rig.send(Message::SendMessage).await;
    assert_eq!(rig.core.sent(route)[2], json!({ "text": "Let's say 9", "quoteId": "m8" }));

    // One that wasn't sent can't be replied to.
    rig.core.fail(route, "Zalo is unreachable");
    rig.send(Message::ComposerTextChanged("Hello?".to_string())).await;
    let sending = rig.app.update(Message::SendMessage);
    let shown = rig.app.messages_by_thread["user:111"].last().unwrap().clone();
    rig.send(Message::StartReply(shown)).await;
    rig.finish(sending).await;
    assert!(rig.app.reply_to.is_none());
    assert_eq!(rig.app.composer_text, "Hello?");
}

#[tokio::test]
async fn a_deleted_chat_does_not_stay_for_its_draft() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Đức" }])).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("Never mind".to_string())).await;
    rig.core.fail("DELETE /api/threads/user/111", "Zalo is unreachable");
    rig.send(Message::DeleteThread(user("111"))).await;
    assert_eq!(rig.app.settings.drafts["user:111"], "Never mind");
    rig.core.reply("DELETE /api/threads/user/111", 204, json!(null));
    rig.send(Message::DeleteThread(user("111"))).await;
    assert!(rig.app.settings.drafts.is_empty());
}

#[tokio::test]
async fn what_is_sent_disappears_for_as_long_as_the_chat_says_so() {
    let mut rig = Rig::new().await;
    let (texts, links, cards) = (
        "POST /api/threads/user/111/messages",
        "POST /api/threads/user/111/link",
        "POST /api/threads/user/111/card",
    );
    for route in [texts, links, cards] {
        rig.core.reply(route, 201, json!({}));
    }
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::SetMessageTimer { tref: user("111"), timer: Some(86_400_000) }).await;
    assert_eq!(rig.toast(), "New messages you send here disappear after 1 day.");
    // Closing the window ends its process.
    rig.app.settings = (*SettingsStore::open(&rig.dir).desktop_settings()).clone();
    for text in ["hi", "https://example.com/"] {
        rig.send(Message::ComposerTextChanged(text.to_string())).await;
        rig.send(Message::SendMessage).await;
    }
    rig.send(Message::SendContactCard { tref: user("111"), user_id: "5".to_string() }).await;
    for route in [texts, links, cards] {
        assert_eq!(rig.core.sent(route)[0]["ttl"], 86_400_000, "{route}");
    }
    rig.send(Message::SetMessageTimer { tref: user("111"), timer: None }).await;
    rig.send(Message::ComposerTextChanged("to stay".to_string())).await;
    rig.send(Message::SendMessage).await;
    assert_eq!(rig.core.sent(texts)[1], json!({ "text": "to stay" }));
}

#[tokio::test]
async fn a_picked_emoji_is_part_of_the_draft() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("ok ".to_string())).await;
    rig.send(Message::InsertEmoji("👍".to_string())).await;
    rig.send(Message::SelectThread(user("222"))).await;
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(rig.app.composer_text, "ok 👍");
    rig.send(Message::ApplyQuickReply { text: "On my way".to_string(), over: 0..7 }).await;
    assert_eq!(rig.app.settings.drafts["user:111"], "On my way");
}

#[tokio::test]
async fn enter_picks_the_suggestion_that_stands_out_and_otherwise_sends() {
    let mut rig = Rig::new().await;
    let sent = "POST /api/threads/group/9/messages";
    rig.core.reply(sent, 201, message("m1", &group("9"), 1000, "Hi @Đức Anh"));
    rig.send(Message::SelectThread(group("9"))).await;
    let suggest = |rig: &mut Rig, text: &str, on_enter: bool| {
        let pick = Message::InsertMention { uid: "5".into(), name: "Đức Anh".into(), over: 3..text.len() };
        *rig.app.suggested.get_mut() = Some((text.to_string(), on_enter.then_some(pick)));
    };
    rig.send(Message::ComposerTextChanged("Hi @Đứ".to_string())).await;
    suggest(&mut rig, "Hi @Đứ", true);
    rig.send(Message::ComposerSubmit).await;
    assert_eq!(rig.app.composer_text, "Hi @Đức Anh ");
    assert!(rig.core.calls(sent).is_empty());
    // None to pick, or they are for what was there before.
    for (n, for_text) in ["Hi @Đức Anh ", "Hi @Đứ"].into_iter().enumerate() {
        rig.send(Message::ComposerTextChanged("Hi @Đức Anh ".to_string())).await;
        suggest(&mut rig, for_text, n == 1);
        rig.send(Message::ComposerSubmit).await;
        assert_eq!((rig.core.calls(sent).len(), rig.app.composer_text.as_str()), (n + 1, ""), "{for_text}");
    }

    // Escape closes them first, and only for this text.
    rig.app.composer_panel = ComposerPanel::Emoji;
    rig.send(Message::ComposerTextChanged("@".to_string())).await;
    suggest(&mut rig, "@", false);
    rig.send(escape()).await;
    assert_eq!(rig.app.suggestions_closed_for.as_deref(), Some("@"));
    assert_eq!(rig.app.composer_panel, ComposerPanel::Emoji);
}

#[tokio::test]
async fn placeholders_in_a_quick_reply_are_filled_in() {
    let mut rig = Rig::new().await;
    rig.app.status.own_name = Some("Lan".to_string());
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Đức" }])).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("/dc".to_string())).await;
    let text = "Chào {name}, {Me} đây. {date} {time} {code}".to_string();
    rig.send(Message::ApplyQuickReply { text, over: 0..3 }).await;
    let filled = rig.app.composer_text.strip_prefix("Chào Đức, Lan đây. ").unwrap();
    let when = filled.strip_suffix(" {code}").unwrap();
    assert!(when.contains('/') && when.contains(':') && !when.contains('{'), "{filled}");
}

#[tokio::test]
async fn a_member_can_be_mentioned_in_the_middle_of_a_text() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(group("9"))).await;
    rig.send(Message::ComposerTextChanged("Hi @Đức A, see you".to_string())).await;
    rig.send(Message::InsertMention { uid: "5".into(), name: "Đức Anh".into(), over: 3.."Hi @Đức A".len() }).await;
    assert_eq!(rig.app.composer_text, "Hi @Đức Anh , see you");
    rig.send(Message::SendMessage).await;
    let sent = &rig.core.sent("POST /api/threads/group/9/messages")[0];
    assert_eq!(sent["mentions"], json!([{ "uid": "5", "pos": 3, "len": 8 }]));
}

#[tokio::test]
async fn scheduled_text_does_not_stay_behind_as_a_draft() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("Happy birthday!".to_string())).await;
    rig.app.schedule_delay_mins = "60".to_string();
    rig.send(Message::ConfirmScheduleSend).await;
    assert_eq!(rig.app.scheduled_items.len(), 1);
    assert_eq!(rig.toast(), "Scheduled to send in 60 min.");
    rig.send(Message::SelectThread(user("222"))).await;
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(rig.app.composer_text, "", "it would be sent twice");

}

#[tokio::test]
async fn a_scheduled_message_goes_out_with_everything_it_was_written_with() {
    let mut rig = Rig::new().await;
    let file = rig.dir.join("scheduled.json");
    let chat = group("9");
    rig.send(Message::SelectThread(chat.clone())).await;
    rig.send(Message::SetMessageTimer { tref: chat.clone(), timer: Some(3_600_000) }).await;
    let reply: ChatMessage = serde_json::from_value(message("m3", &chat, 3000, "When?")).unwrap();
    let write = |rig: &mut Rig| {
        drop(rig.app.update(Message::ComposerTextChanged("Now @An ".to_string())));
        drop(rig.app.update(Message::InsertMention { uid: "5".into(), name: "An".into(), over: 4..8 }));
        drop(rig.app.update(Message::StartReply(reply.clone())));
    };
    write(&mut rig);
    rig.send(Message::ConfirmScheduleSend).await;
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved[0]["mentions"], json!([{ "uid": "5", "pos": 4, "len": 3 }]));
    assert_eq!((&saved[0]["quoteId"], &saved[0]["ttl"]), (&json!("m3"), &json!(3_600_000)));
    assert!(rig.app.reply_to.is_none() && rig.app.settings.draft_mentions.is_empty());

    // It all comes back if it can't be saved.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    write(&mut rig);
    rig.send(Message::ConfirmScheduleSend).await;
    assert!(rig.toast().starts_with("Couldn't schedule the message"), "{}", rig.toast());
    assert_eq!(rig.app.composer_text, "Now @An");
    assert_eq!(rig.app.reply_to.as_ref().map(|m| m.id.as_str()), Some("m3"));
    assert_eq!(rig.app.settings.draft_mentions["group:9"], [("5".to_string(), "An".to_string())]);
}

#[tokio::test]
async fn a_file_goes_to_the_chat_it_was_picked_for_and_nowhere_from_a_locked_app() {
    let mut rig = Rig::new().await;
    let file = rig.dir.join("report.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    rig.core.reply("POST /api/threads/user/111/attachments", 201, json!({}));
    rig.send(Message::SelectThread(user("222"))).await;
    rig.send(Message::UploadFiles { tref: user("111"), paths: vec![file.clone()] }).await;
    assert_eq!(rig.core.calls("POST /api/threads/user/111/attachments")[0].query, "name=report.pdf");
    assert_eq!(rig.toast(), "Sent report.pdf");
    assert!(file.exists());

    rig.app.app_locked = true;
    rig.send(Message::FilesDropped(vec![file.clone()])).await;
    assert!(rig.core.calls("POST /api/threads/user/222/attachments").is_empty());
    rig.app.app_locked = false;
    rig.send(Message::FilesDropped(vec![file])).await;
    assert_eq!(rig.core.calls("POST /api/threads/user/222/attachments").len(), 1);
}

#[tokio::test]
async fn several_files_are_sent_one_after_another() {
    let mut rig = Rig::new().await;
    let chat = user("111");
    let route = "POST /api/threads/user/111/attachments";
    rig.core.reply(route, 201, json!({}));
    let dir = rig.dir.clone();
    let file = |name: &str, size: u64| {
        let path = dir.join(name);
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
        path
    };
    let sent = |rig: &Rig| rig.core.calls(route).into_iter().map(|c| c.query).collect::<Vec<_>>();

    let holding = rig.core.hold(route);
    let paths = vec![file("b.pdf", 5), file("a.txt", 5), file("notes", 5)];
    rig.start(Message::UploadFiles { tref: chat.clone(), paths });
    eventually("the first one was sent", || !sent(&rig).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(sent(&rig), ["name=b.pdf"], "the next one overtook it");
    drop(holding);
    rig.go_on(|_| true).await;
    // Zalo refuses names without an extension.
    assert_eq!(sent(&rig), ["name=b.pdf", "name=a.txt", "name=notes.bin"]);
    assert_eq!(rig.toast(), "Sent 3 files");

    // One that can't be sent doesn't keep the others back.
    let film = file("film.mkv", 100 * 1024 * 1024 + 1);
    let paths = vec![dir.clone(), file("c.txt", 5), film.clone()];
    rig.send(Message::UploadFiles { tref: chat.clone(), paths }).await;
    assert_eq!(sent(&rig)[3..], ["name=c.txt"]);
    let folder = dir.file_name().unwrap().to_str().unwrap();
    assert_eq!(rig.toast(), format!("Sent 1 of 3 files. Couldn't send {folder}: folders can't be sent."));
    rig.send(Message::UploadFiles { tref: chat, paths: vec![film] }).await;
    assert_eq!(rig.toast(), "Couldn't send film.mkv: files can be at most 100 MB.");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_file_can_be_sent_whatever_it_is_called() {
    use std::os::unix::ffi::OsStrExt as _;
    let mut rig = Rig::new().await;
    let _daemon = rig.attach_to_daemon().await;
    let route = "POST /api/threads/user/111/attachments";
    rig.core.reply(route, 201, json!({}));
    let path = rig.dir.join(std::ffi::OsStr::from_bytes(b"b\xe1o c\xe1o.doc"));
    std::fs::write(&path, b"hi").unwrap();
    rig.send(Message::UploadFiles { tref: user("111"), paths: vec![path] }).await;
    assert_eq!(rig.toast(), "Sent b\u{fffd}o c\u{fffd}o.doc");
    assert_eq!(rig.core.calls(route).len(), 1);
}

#[tokio::test]
async fn the_progress_shown_is_that_of_an_upload_that_is_still_running() {
    let mut rig = Rig::new().await;
    let progress = |id: &str, done: bool| {
        json!({
            "type": "upload_progress", "threadKind": "user", "threadId": "111",
            "uploadId": id, "sent": 1, "total": 2, "done": done,
        })
    };
    let shown = |rig: &Rig| rig.app.upload_progress_by_thread.get("user:111").map(|up| up.upload_id.clone());
    rig.event(progress("a", false)).await;
    rig.event(progress("b", false)).await;
    rig.event(progress("a", true)).await;
    assert_eq!(shown(&rig).as_deref(), Some("b"));
    rig.event(progress("b", true)).await;
    assert_eq!(shown(&rig), None);

    // The end of it may be among the events that got lost.
    rig.event(progress("c", false)).await;
    rig.send(Message::Backend(BackendEvent::Resync)).await;
    assert_eq!(shown(&rig), None);
}

#[tokio::test]
async fn a_changed_message_is_changed_where_it_is_shown() {
    let mut rig = Rig::new().await;
    let chat = user("111");
    rig.core.reply("GET /api/threads/user/111/messages", 200, messages(&chat, 100..103));
    let last = message("m102", &chat, 102_000, "hi");
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Đức", "lastMessage": last }])).await;
    rig.send(Message::SelectThread(chat.clone())).await;

    let mut recalled = message("m102", &chat, 102_000, "");
    recalled["recalled"] = json!(true);
    // An old message, not loaded, got a reaction in the same batch.
    let old = message("m1", &chat, 1_000, "hi");
    rig.event(json!({ "type": "messages_updated", "messages": [recalled, old] })).await;
    let shown = &rig.app.messages_by_thread["user:111"];
    assert_eq!(shown.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m100", "m101", "m102"]);
    assert!(shown[2].recalled);
    assert!(rig.app.threads[0].last_message.as_ref().unwrap().recalled, "the chat list still showed the text");
}

#[tokio::test]
async fn messages_missed_while_offline_are_not_skipped_over() {
    let mut rig = Rig::new().await;
    let chat = user("111");
    let page = "GET /api/threads/user/111/messages";
    rig.core.reply(page, 200, messages(&chat, 1..11));
    rig.send(Message::SelectThread(chat.clone())).await;
    assert!(rig.app.no_more_history_threads.contains("user:111"), "that was all of it");

    // 200 more arrive while the connection is down; only the newest page is fetched after it.
    rig.core.reply(page, 200, messages(&chat, 161..211));
    rig.send(Message::SelectThread(chat.clone())).await;
    let loaded = &rig.app.messages_by_thread["user:111"];
    assert_eq!((loaded.len(), loaded[0].id.as_str()), (50, "m161"));
    assert!(!rig.app.no_more_history_threads.contains("user:111"), "scrolling up loads the rest");

    // A page that reaches into what is loaded keeps it all.
    rig.core.reply(page, 200, messages(&chat, 170..220));
    rig.send(Message::SelectThread(chat)).await;
    assert_eq!(rig.app.messages_by_thread["user:111"].len(), 59);
}

#[tokio::test]
async fn a_deleted_chat_stays_empty_when_they_write_again() {
    let mut rig = Rig::new().await;
    let chat = user("111");
    rig.core.reply("GET /api/threads/user/111/messages", 200, messages(&chat, 1..4));
    rig.send(Message::SelectThread(chat.clone())).await;
    rig.send(Message::DeleteThread(chat.clone())).await;
    assert_eq!(rig.app.active_thread, None);
    eventually("notifications are on again", || {
        rig.core.sent("PUT /api/presence").last() == Some(&json!({ "kind": null, "id": null }))
    })
    .await;

    rig.event(json!({ "type": "message", "message": message("m9", &chat, 9_000, "hello again") })).await;
    assert_eq!(rig.app.messages_by_thread["user:111"].len(), 1);
}

#[tokio::test]
async fn a_nickname_typed_for_one_chat_is_not_offered_in_another() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::AliasInputChanged("Boss".to_string())).await;
    rig.app.group_note_input = "Lunch".to_string();
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(rig.app.alias_input.as_deref(), Some("Boss"));
    rig.send(Message::SelectThread(user("222"))).await;
    assert_eq!((rig.app.alias_input.as_deref(), rig.app.group_note_input.as_str()), (None, ""));
}

#[tokio::test]
async fn a_nickname_goes_only_when_that_is_asked_for() {
    let mut rig = Rig::new().await;
    let alias = "/api/friends/111/alias";
    rig.send(Message::SelectThread(user("111"))).await;
    for nothing in ["", "  "] {
        rig.send(Message::AliasInputChanged(nothing.to_string())).await;
        rig.send(Message::SaveFriendAlias("111".to_string())).await;
    }
    rig.send(Message::AliasInputChanged(" Boss ".to_string())).await;
    rig.core.fail(&format!("PUT {alias}"), "Zalo is unreachable");
    rig.send(Message::SaveFriendAlias("111".to_string())).await;
    assert_eq!(rig.app.alias_input.as_deref(), Some(" Boss "), "it's still there to be saved");

    rig.core.reply(&format!("PUT {alias}"), 204, json!(null));
    rig.send(Message::SaveFriendAlias("111".to_string())).await;
    assert_eq!(rig.core.sent(&format!("PUT {alias}")), [json!({ "alias": "Boss" }), json!({ "alias": "Boss" })]);
    assert_eq!(rig.app.alias_input, None, "the field follows the name again");
    assert!(rig.core.calls(&format!("DELETE {alias}")).is_empty());
    rig.send(Message::ResetFriendAlias("111".to_string())).await;
    assert_eq!(rig.core.calls(&format!("DELETE {alias}")).len(), 1);
}

#[tokio::test]
async fn what_cannot_be_undone_is_done_after_a_yes() {
    let mut rig = Rig::new().await;
    let (chat, route) = (user("111"), "DELETE /api/threads/user/111");
    let question = || Message::Ask(Question::delete_chat(chat.clone()));
    rig.send(question()).await;
    assert!(matches!(rig.app.active_modal, Some(ActiveModal::Question(_))));
    rig.send(Message::CloseModal).await;
    rig.send(Message::SayYes).await;
    assert!(rig.core.calls(route).is_empty(), "the question was gone");

    rig.send(question()).await;
    rig.send(Message::SayYes).await;
    rig.send(Message::SayYes).await;
    assert_eq!((rig.app.active_modal.clone(), rig.core.calls(route).len()), (None, 1));
}

#[tokio::test]
async fn a_group_that_could_not_be_left_stays_open() {
    let mut rig = Rig::new().await;
    let (team, route) = (group("222"), "POST /api/groups/222/leave");
    rig.send(Message::SelectThread(team.clone())).await;
    rig.core.fail(route, "Zalo is unreachable");
    let leave = Message::LeaveGroup { group_id: "222".to_string(), silent: true };
    rig.send(leave.clone()).await;
    assert_eq!(rig.app.active_thread, Some(team));
    assert!(rig.toast().contains("Zalo is unreachable"), "{}", rig.toast());

    rig.core.reply(route, 204, json!(null));
    rig.send(leave.clone()).await;
    assert_eq!((rig.app.active_thread.as_ref(), rig.toast()), (None, "Left group."));

    // Left from the background, it doesn't close another chat.
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(leave).await;
    assert_eq!(rig.app.active_thread, Some(user("111")));
}

#[tokio::test]
async fn whoever_was_blocked_can_be_unblocked() {
    let mut rig = Rig::new().await;
    let block = |block| Message::BlockUser { user_id: "111".to_string(), block };
    rig.core.fail("POST /api/users/111/block", "Zalo is unreachable");
    rig.send(block(true)).await;
    assert!(rig.app.settings.blocked_users.is_empty());
    rig.core.reply("POST /api/users/111/block", 204, json!(null));
    rig.send(block(true)).await;
    assert!(rig.app.settings.blocked_users.contains("111"));

    // The window may have been closed in between.
    let saved = rig.app.backend.settings.desktop_settings();
    assert!(saved.blocked_users.contains("111"));
    rig.send(block(false)).await;
    assert_eq!(rig.core.calls("DELETE /api/users/111/block").len(), 1);
    assert!(rig.app.settings.blocked_users.is_empty());
}

#[tokio::test]
async fn an_answered_friend_request_is_gone_at_once() {
    let mut rig = Rig::new().await;
    let requests = |ids: &[&str]| {
        json!(ids.iter().map(|id| json!({ "id": id, "name": id, "avatar": "" })).collect::<Vec<_>>())
    };
    rig.core.reply("GET /api/friend-requests", 200, requests(&["1", "2", "3"]));
    rig.core.reply("GET /api/friend-requests/sent", 200, requests(&["4", "5"]));
    rig.send(Message::OpenContacts(ContactsTab::Received)).await;
    let shown = |rig: &Rig| {
        let ids = |list: &[FriendRequest]| list.iter().map(|r| r.id.clone()).collect::<Vec<_>>().join(" ");
        (ids(&rig.app.friend_requests), ids(&rig.app.sent_requests))
    };
    assert_eq!(shown(&rig), ("1 2 3".to_string(), "4 5".to_string()));

    rig.core.reply("GET /api/friends", 200, json!([{ "id": "1", "name": "An", "avatar": "" }]));
    rig.send(Message::AcceptFriendRequest("1".to_string())).await;
    assert_eq!(rig.app.friends.len(), 1, "a friend now");
    rig.send(Message::RejectFriendRequest("2".to_string())).await;
    rig.send(Message::CancelSentFriendRequest("4".to_string())).await;
    rig.core.fail("POST /api/friend-requests/3/reject", "Zalo is unreachable");
    rig.send(Message::RejectFriendRequest("3".to_string())).await;
    assert_eq!(shown(&rig), ("3".to_string(), "5".to_string()));

    // What is known stays when it can't be loaded again.
    rig.core.fail("GET /api/friend-requests", "Zalo is unreachable");
    rig.core.reply("GET /api/friend-requests/sent", 200, requests(&["6"]));
    rig.send(Message::OpenContacts(ContactsTab::Received)).await;
    assert_eq!(shown(&rig), ("3".to_string(), "6".to_string()));

    rig.core.reply("GET /api/friends", 200, json!([]));
    rig.send(Message::RemoveFriend("1".to_string())).await;
    assert!(rig.app.friends.is_empty());
}

#[tokio::test]
async fn somebody_found_by_phone_is_asked_once() {
    let mut rig = Rig::new().await;
    let found = json!({ "id": "9", "name": "Chi", "avatar": "", "isFriend": false, "requested": false });
    rig.core.reply("GET /api/users/find", 200, found);
    rig.send(Message::PhoneQueryChanged("0901234567".to_string())).await;
    rig.send(Message::FindUserByPhone).await;
    rig.core.fail("POST /api/friend-requests", "Zalo is unreachable");
    rig.send(Message::SendFriendRequest("9".to_string())).await;
    assert!(!rig.app.found_user.as_ref().unwrap().requested);
    rig.core.reply("POST /api/friend-requests", 204, json!(null));
    rig.send(Message::SendFriendRequest("9".to_string())).await;
    assert!(rig.app.found_user.as_ref().unwrap().requested);
}

#[tokio::test]
async fn a_logout_that_did_not_work_leaves_everything_as_it_was() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Đức" }])).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.app.settings_open = true;
    rig.core.fail("POST /api/logout", "The server can't be reached");
    rig.send(Message::Logout).await;
    assert_eq!((rig.app.threads.len(), rig.app.settings_open), (1, true));
    assert!(rig.toast().starts_with("Couldn't log out: "), "{}", rig.toast());

    // The same goes for the rest of what can be done with the session.
    rig.core.fail("POST /api/listener/pause", "The server is busy");
    rig.send(Message::PauseListener).await;
    assert_eq!(rig.app.status.state, "ready");
    assert!(rig.toast().contains("The server is busy"), "{}", rig.toast());

    rig.core.reply("POST /api/logout", 200, json!({ "state": "logged_out" }));
    rig.send(Message::Logout).await;
    assert_eq!((rig.app.threads.len(), rig.app.settings_open), (0, false));
    assert!(!rig.app.status.is_logged_in());
}

/// A poll that takes several votes and new options, as the core sends it.
fn poll(id: i64, my_votes: &[i64]) -> Value {
    let option = |n: i64| json!({ "id": n, "text": format!("Option {n}"), "votes": 1, "voted": my_votes.contains(&n) });
    json!({
        "pollId": id, "question": "Lunch?", "allowMultiple": true, "totalVotes": 3, "myVotes": my_votes,
        "options": [option(1), option(2), option(3)],
    })
}

#[tokio::test]
async fn a_quick_second_vote_does_not_undo_the_first() {
    let mut rig = Rig::new().await;
    rig.core.reply("GET /api/polls/5", 200, poll(5, &[]));
    rig.send(Message::ShowPoll(5)).await;

    rig.core.reply("POST /api/polls/5/vote", 200, poll(5, &[1]));
    let first = rig.app.update(Message::VotePollOption { poll_id: 5, option_id: 1 });
    rig.send(Message::VotePollOption { poll_id: 5, option_id: 2 }).await;
    // Somebody else voted, and the core hasn't seen our votes yet.
    rig.send(Message::FetchPoll(5)).await;
    assert_eq!(rig.app.polls[&5].my_votes, [1, 2]);
    assert!(rig.app.polls[&5].options[1].voted);

    rig.finish(first).await;
    assert_eq!(
        rig.core.sent("POST /api/polls/5/vote"),
        [json!({ "optionIds": [1] }), json!({ "optionIds": [1, 2] })]
    );
}

#[tokio::test]
async fn a_poll_that_refuses_a_change_says_why() {
    let mut rig = Rig::new().await;
    rig.core.reply("GET /api/polls/5", 200, poll(5, &[3]));
    rig.send(Message::ShowPoll(5)).await;

    rig.core.fail("POST /api/polls/5/vote", "This poll has ended");
    rig.send(Message::VotePollOption { poll_id: 5, option_id: 1 }).await;
    assert!(rig.toast().contains("This poll has ended"), "{}", rig.toast());
    assert_eq!(rig.app.polls[&5].my_votes, [3], "what counts is shown again");

    rig.core.fail("POST /api/polls/5/options", "Only its creator can do this");
    rig.send(Message::PollNewOptionChanged { poll_id: 5, text: "Pizza".to_string() }).await;
    rig.send(Message::AddPollOption(5)).await;
    assert!(rig.toast().contains("Only its creator can do this"), "{}", rig.toast());
    assert_eq!(rig.app.poll_new_option[&5], "Pizza");
}

#[tokio::test]
async fn a_poll_that_could_not_be_created_is_still_in_the_form() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(group("222"))).await;
    rig.send(Message::OpenCreatePollModal).await;
    rig.send(Message::PollQuestionChanged("Lunch?".to_string())).await;
    for (index, text) in ["Pizza", "Rice"].into_iter().enumerate() {
        rig.send(Message::PollOptionInputChanged { index, text: text.to_string() }).await;
    }
    rig.send(Message::SetPollAnonymous(true)).await;

    rig.core.fail("POST /api/groups/222/polls", "Zalo is unreachable");
    rig.send(Message::SubmitCreatePoll).await;
    assert!(rig.toast().contains("Zalo is unreachable"), "{}", rig.toast());
    assert!(matches!(rig.app.active_modal, Some(ActiveModal::CreatePoll)));

    rig.core.reply("POST /api/groups/222/polls", 200, json!({}));
    rig.send(Message::SubmitCreatePoll).await;
    assert!(rig.app.active_modal.is_none());
    let sent = rig.core.sent("POST /api/groups/222/polls");
    assert_eq!(sent[0], sent[1]);
    assert_eq!(sent[1]["options"], json!(["Pizza", "Rice"]));

    // The next one starts out empty, and not anonymous either.
    rig.send(Message::OpenCreatePollModal).await;
    assert!(rig.app.poll_question_input.is_empty() && !rig.app.poll_anonymous);
}

#[tokio::test]
async fn a_double_click_reacts_where_that_is_turned_on() {
    let mut rig = Rig::new().await;
    rig.core.reply("GET /api/threads/user/111/messages", 200, messages(&user("111"), 1..3));
    rig.send(Message::SelectThread(user("111"))).await;
    let click = |clicks| Message::MessageClicked { msg_id: "m1".to_string(), clicks };
    let reactions = "PUT /api/threads/user/111/messages/m1/reaction";

    rig.send(click(1)).await;
    assert_eq!(rig.app.expanded_msg_id.as_deref(), Some("m1"), "its menu");
    rig.app.expanded_msg_id = None;

    rig.send(Message::SetDoubleClickReact(true)).await;
    let first = rig.app.update(click(1));
    rig.send(click(2)).await;
    rig.finish(first).await;
    assert_eq!(rig.core.sent(reactions), [json!({ "reaction": "heart" })]);
    assert_eq!(rig.app.expanded_msg_id, None);

    rig.send(click(1)).await;
    assert_eq!(rig.app.expanded_msg_id.as_deref(), Some("m1"), "a single click still opens it");
    assert_eq!(rig.core.sent(reactions).len(), 1);
}

#[tokio::test]
async fn starred_and_recent_stickers_are_kept() {
    let mut rig = Rig::new().await;
    let sticker = |id: i64| -> StickerInfo { serde_json::from_value(json!({ "id": id, "catId": 9, "type": 7 })).unwrap() };
    let send = |id| Message::SendSticker { tref: user("111"), sticker: sticker(id) };
    let ids = |stickers: &[StickerInfo]| stickers.iter().map(|s| s.id).collect::<Vec<_>>();
    rig.send(send(1)).await;
    assert!(rig.app.settings.recent_stickers.is_empty(), "not asked for");

    rig.send(Message::SetStickerExtrasEnabled(true)).await;
    for id in [1, 2, 1] {
        rig.send(send(id)).await;
    }
    for id in [3, 4, 3] {
        rig.send(Message::ToggleFavoriteSticker(sticker(id))).await;
    }
    let saved = SettingsStore::open(&rig.dir).desktop_settings();
    assert_eq!(ids(&saved.recent_stickers), [1, 2]);
    assert_eq!(ids(&saved.favorite_stickers), [4]);
}

#[tokio::test]
async fn pictures_the_user_picked_are_read_from_the_disk_and_no_others() {
    let mut rig = Rig::new().await;
    let picture = |name: &str| {
        let path = rig.dir.join(name);
        image::RgbaImage::new(4, 4).save(&path).unwrap();
        path
    };
    let [mine, wallpaper, private] = ["mine.png", "wall.png", "private.png"].map(picture);
    let load = |path: &PathBuf| Message::LoadMedia(path.to_string_lossy().into_owned());
    let shown = |rig: &Rig, path: &PathBuf| rig.app.image(&path.to_string_lossy()).is_some();

    rig.send(Message::MyStickersPicked(vec![mine.clone(), mine.clone()])).await;
    assert_eq!(rig.app.settings.my_sticker_paths.len(), 1);
    rig.send(Message::WallpaperPicked { thread_key: None, path: Some(wallpaper.clone()) }).await;
    for path in [&mine, &wallpaper, &private] {
        rig.send(load(path)).await;
    }
    assert!(shown(&rig, &mine) && shown(&rig, &wallpaper));
    assert!(!shown(&rig, &private), "a message could name any file");
}

#[tokio::test]
async fn a_link_cannot_start_a_program() {
    let mut rig = Rig::new().await;
    for link in ["file:///no/such/program", r"\\no-such-host\share\run.exe", r"C:\no\such\run.exe", "no-such-app:run", ""] {
        rig.app.toast = None;
        rig.send(Message::OpenExternalUrl(link.to_string())).await;
        assert_eq!(rig.toast(), "This link can't be opened.", "{link}");
    }
}

#[tokio::test]
async fn copied_text_is_put_on_the_clipboard_by_the_window() {
    let mut rig = Rig::new().await;
    let effects = rig.send(Message::CopyText("1234".to_string())).await;
    assert_eq!(effects, [Effect::CopyText("1234".to_string())]);
}

#[tokio::test]
async fn a_chat_with_somebody_new_stays_open_while_others_write() {
    let mut rig = Rig::new().await;
    let known = json!({ "id": "111", "kind": "user", "name": "Lan", "lastMessage": message("m1", &user("111"), 1000, "hi") });
    let names = |rig: &Rig| rig.app.threads.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    rig.chats(json!([known])).await;

    rig.send(Message::OpenUserThread { user_id: "333".to_string(), name: "Minh".to_string() }).await;
    rig.chats(json!([known])).await;
    assert_eq!(rig.app.active_thread, Some(user("333")));
    assert_eq!(names(&rig), ["Minh", "Lan"]);

    // Nothing was written there, so it is gone once it is left.
    rig.send(Message::SelectThread(user("111"))).await;
    rig.chats(json!([known])).await;
    assert_eq!(names(&rig), ["Lan"]);

    // A group in common may not be in the list either.
    let family = ThreadSummary { id: "222".into(), kind: "group".into(), name: "Family".into(), ..Default::default() };
    rig.send(Message::OpenChat(family)).await;
    assert_eq!(rig.app.active_thread, Some(group("222")));
    assert_eq!(names(&rig), ["Family", "Lan"]);
}

#[tokio::test]
async fn a_first_message_that_cannot_be_sent_does_not_close_the_chat() {
    let mut rig = Rig::new().await;
    rig.core.fail("POST /api/threads/user/333/messages", "Zalo is unreachable");
    rig.send(Message::OpenUserThread { user_id: "333".to_string(), name: "Minh".to_string() }).await;
    rig.app.composer_text = "hi".to_string();
    let sending = rig.app.update(Message::SendMessage);
    rig.chats(json!([])).await;
    assert_eq!(rig.app.threads.len(), 1, "the core doesn't know of it yet");

    rig.finish(sending).await;
    assert_eq!((rig.app.threads.len(), rig.app.composer_text.as_str()), (1, "hi"));
    assert!(rig.app.threads[0].last_message.is_none() && rig.toast().contains("Zalo is unreachable"));
}

#[tokio::test]
async fn a_failed_refresh_keeps_what_is_known_of_a_group() {
    let mut rig = Rig::new().await;
    let info = json!({ "members": [{ "id": "me", "name": "Me" }, { "id": "111", "name": "Lan" }], "ownRole": "owner" });
    rig.core.reply("GET /api/threads/group/222/info", 200, info);
    rig.core.reply("GET /api/groups/222/link", 200, json!({ "enabled": true, "link": "https://zalo.me/g/abc" }));
    let note = json!({ "id": "n1", "kind": "note", "title": "Rules", "pinned": true });
    rig.core.reply("GET /api/groups/222/board", 200, json!({ "items": [note] }));
    let task = rig.app.fetch_thread_info_task(group("222"));
    rig.finish(task).await;

    for part in ["threads/group/222/info", "groups/222/link", "groups/222/board"] {
        rig.core.fail(&format!("GET /api/{part}"), "Zalo is unreachable");
    }
    let task = rig.app.fetch_thread_info_task(group("222"));
    rig.finish(task).await;
    let known = &rig.app.thread_info["group:222"];
    assert_eq!((known.members.len(), known.board_notes.len()), (2, 1));
    assert!(known.own_role.is_some() && known.group_link.is_some());

    // An empty board is news.
    rig.core.reply("GET /api/groups/222/board", 200, json!({ "items": [] }));
    let task = rig.app.fetch_thread_info_task(group("222"));
    rig.finish(task).await;
    assert!(rig.app.thread_info["group:222"].board_notes.is_empty());
}

#[tokio::test]
async fn pictures_that_were_held_back_load_when_clicked_and_videos_are_not_leafed_through() {
    let mut rig = Rig::new().await;
    rig.send(Message::SetDataSaver(true)).await;
    let media = |n: i64, kind: &str, href: &str| {
        let mut msg = message(&format!("m{n}"), &user("111"), n * 1000, "");
        msg["attachment"] = json!({ "kind": kind, "href": href });
        msg
    };
    let [first, last] = ["https://photo.invalid/1.jpg", "https://photo.invalid/4.jpg"];
    let list = [
        media(1, "photo", first),
        media(2, "gif", "https://video.invalid/2.mp4"),
        media(3, "video", "https://video.invalid/3.mp4"),
        media(4, "photo", last),
    ];
    rig.core.reply("GET /api/threads/user/111/messages", 200, json!({ "messages": list }));
    rig.send(Message::SelectThread(user("111"))).await;
    assert!(rig.app.image_inflight.is_empty() && rig.app.image_failed.is_empty());

    drop(rig.app.update(Message::LoadMedia(first.to_string())));
    assert!(rig.app.image_inflight.contains(first));

    drop(rig.app.update(Message::OpenLightbox { url: first.to_string(), title: "Photo".to_string() }));
    assert_eq!(rig.app.lightbox_gallery.iter().map(|(url, _)| url.as_str()).collect::<Vec<_>>(), [first, last]);
}

#[tokio::test]
async fn only_strangers_nobody_answered_are_message_requests() {
    let mut rig = Rig::new().await;
    rig.app.settings.message_requests_enabled = true;
    let chat = |id: &str, more: Value| {
        let mut chat = json!({
            "id": id, "kind": "user", "name": id, "lastMessage": message(id, &user(id), 1, "hi"),
        });
        chat.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        chat
    };
    let mut answered = message("m", &user("answered"), 1, "ok");
    answered["isSelf"] = json!(true);
    let chats = json!([
        chat("stranger", json!({})),
        chat("friend", json!({})),
        chat("me", json!({})),
        chat("pinned", json!({ "pinned": true })),
        chat("answered", json!({ "lastMessage": answered })),
        chat("shop", json!({ "isOfficialAccount": true })),
    ]);
    let requests = |app: &ZaloApp| {
        let friends = app.friends.iter().map(|f| f.id.as_str()).collect();
        let is_request = |t: &&ThreadSummary| thread_list::is_request_thread(app, t, &t.key(), &friends);
        app.threads.iter().filter(is_request).map(|t| t.id.clone()).collect::<Vec<_>>()
    };
    rig.chats(chats.clone()).await;
    // Everyone could be a friend until the app knows who is.
    assert!(requests(&rig.app).is_empty());
    rig.app.friends = vec![Person { id: "friend".to_string(), ..Default::default() }];
    assert_eq!(requests(&rig.app), ["stranger"]);

    // They write back.
    let mut chats = chats;
    chats[4]["lastMessage"] = message("m2", &user("answered"), 2, "thanks");
    rig.chats(chats.clone()).await;
    assert_eq!(requests(&rig.app), ["stranger"]);

    // Opening the chat shows that the user wrote there, before all this.
    let mut old = message("m0", &user("stranger"), 0, "hello?");
    old["isSelf"] = json!(true);
    rig.core.reply("GET /api/threads/user/stranger/messages", 200, json!({ "messages": [old] }));
    rig.send(Message::SelectThread(user("stranger"))).await;
    assert!(requests(&rig.app).is_empty());
}

#[tokio::test]
async fn opening_a_chat_shows_its_messages() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user" }, { "id": "222", "kind": "group" }])).await;
    for (window_width, info_stays) in [(800.0, false), (1400.0, true)] {
        rig.app.window_width = window_width;
        rig.send(Message::SelectThread(user("111"))).await;
        rig.send(Message::ToggleChatInfo).await;
        rig.app.composer_panel = ComposerPanel::Attachments;
        assert!(rig.app.chat_info_open);

        rig.send(Message::SelectThread(group("222"))).await;
        assert_eq!(rig.app.chat_info_open, info_stays, "{window_width}");
        assert_eq!(rig.app.composer_panel, ComposerPanel::None);
        rig.app.chat_info_open = false;
    }
}

#[tokio::test]
async fn an_opened_chat_gets_what_is_typed() {
    let mut rig = Rig::new().await;
    let focus = Effect::FocusInput(chat::COMPOSER_INPUT_ID.into());
    assert!(rig.send(Message::SelectThread(user("111"))).await.contains(&focus));
    rig.send(Message::ToggleInChatSearch).await;
    assert!(rig.send(escape()).await.contains(&focus));
    // Not when there is something in front of it, such as the lock screen.
    rig.app.app_locked = true;
    assert!(!rig.send(Message::SelectThread(user("222"))).await.contains(&focus));
    rig.app.app_locked = false;
    rig.app.settings_open = true;
    assert!(!rig.send(Message::SelectThread(user("111"))).await.contains(&focus));
}

#[tokio::test]
async fn escape_closes_one_thing_at_a_time() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user" }])).await;
    for (window_width, chat_stays) in [(500.0, false), (1400.0, true)] {
        rig.app.window_width = window_width;
        rig.send(Message::SelectThread(user("111"))).await;
        let quoted = serde_json::from_value(message("m1", &user("111"), 1000, "hi")).unwrap();
        rig.send(Message::StartReply(quoted)).await;
        rig.app.chat_info_open = true;
        rig.app.composer_panel = ComposerPanel::Emoji;
        rig.app.recording_voice_for = Some(user("111"));

        let left = |rig: &Rig| {
            let panel = rig.app.composer_panel != ComposerPanel::None;
            (panel, rig.app.reply_to.is_some(), rig.app.chat_info_open, rig.app.active_thread.is_some())
        };
        assert_eq!(left(&rig), (true, true, true, true));
        rig.send(escape()).await;
        assert_eq!(left(&rig), (false, true, true, true));
        rig.send(escape()).await;
        assert_eq!(left(&rig), (false, false, true, true));
        // The info pane is over the chat only if there's no room for it next to it.
        rig.send(escape()).await;
        assert_eq!(left(&rig), (false, false, chat_stays, true));
        // A recording would be lost with the chat.
        rig.send(escape()).await;
        assert_eq!(left(&rig), (false, false, chat_stays, true));
        rig.app.recording_voice_for = None;
        rig.send(escape()).await;
        assert_eq!(left(&rig), (false, false, chat_stays, chat_stays));
    }
}

#[tokio::test]
async fn one_menu_is_open_at_a_time() {
    let mut rig = Rig::new().await;
    let open = |rig: &Rig| {
        (rig.app.expanded_msg_id.is_some(), rig.app.thread_menu_open.is_some(), rig.app.list_menu_open)
    };
    rig.send(Message::ToggleMessageActions("m1".to_string())).await;
    assert_eq!(open(&rig), (true, false, false));
    rig.send(Message::ToggleThreadMenu("user:111".to_string())).await;
    assert_eq!(open(&rig), (false, true, false));
    rig.send(Message::ToggleListMenu).await;
    assert_eq!(open(&rig), (false, false, true));
    rig.send(Message::ToggleMessageActions("m1".to_string())).await;
    assert_eq!(open(&rig), (true, false, false));
    rig.send(Message::ToggleMessageActions("m1".to_string())).await;
    assert_eq!(open(&rig), (false, false, false));
}

#[tokio::test]
async fn what_is_sent_comes_into_view() {
    let mut rig = Rig::new().await;
    let file = rig.dir.join("report.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    rig.send(Message::SelectThread(user("111"))).await;
    let sticker = StickerInfo { id: 1, ..Default::default() };
    let to = |chat: &str| {
        [
            Message::SendSticker { tref: user(chat), sticker: sticker.clone() },
            Message::SendContactCard { tref: user(chat), user_id: "5".to_string() },
            Message::UploadFiles { tref: user(chat), paths: vec![file.clone()] },
            Message::PollCreated { tref: user(chat), res: Ok(()) },
        ]
    };
    let scroll_up = |rig: &mut Rig| (rig.app.chat_scrolled_up, rig.app.chat_unread_below) = (true, 2);
    for send in to("111").into_iter().chain([Message::SendMessage]) {
        scroll_up(&mut rig);
        rig.app.composer_text = "hi".to_string();
        let label = format!("{send:?}");
        rig.send(send).await;
        assert_eq!((rig.app.chat_scrolled_up, rig.app.chat_unread_below), (false, 0), "{label}");
    }
    for send in to("222") {
        scroll_up(&mut rig);
        rig.send(send).await;
        assert!(rig.app.chat_scrolled_up, "it went to another chat");
    }
}

#[tokio::test]
async fn a_chat_that_did_not_load_does_not_look_empty() {
    let mut rig = Rig::new().await;
    let page = "GET /api/threads/user/111/messages";
    let shows = |rig: &Rig| {
        (rig.app.messages_by_thread.contains_key("user:111"), rig.app.chats_not_loaded.contains("user:111"))
    };
    rig.core.fail(page, "Zalo is unreachable");
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(shows(&rig), (false, true));

    rig.core.reply(page, 200, json!({ "messages": [] }));
    let task = rig.app.update(Message::SelectThread(user("111")));
    assert_eq!(shows(&rig), (false, false), "it's loading");
    rig.finish(task).await;
    assert_eq!(shows(&rig), (true, false));

    // What is there stays if it can't be loaded again.
    rig.core.fail(page, "Zalo is unreachable");
    rig.send(Message::SelectThread(user("111"))).await;
    assert_eq!(shows(&rig), (true, false));
}

#[tokio::test]
async fn the_user_counts_as_a_member_of_the_group() {
    let mut rig = Rig::new().await;
    let members = json!({ "members": [{ "id": "1", "name": "Lan" }, { "id": "2", "name": "Minh" }] });
    rig.core.reply("GET /api/threads/group/222/info", 200, members);
    let task = rig.app.fetch_thread_info_task(group("222"));
    rig.finish(task).await;
    assert_eq!(rig.app.thread_info["group:222"].member_count(), Some(3));
    assert_eq!(ThreadInfoState::default().member_count(), None);
}

#[test]
fn the_banner_counts_what_is_pinned_and_not_the_whole_board() {
    let entry = |title: &str, pinned| BoardNoteItem { title: title.to_string(), pinned, ..Default::default() };
    let board = |board_notes| ThreadInfoState { board_notes, ..Default::default() };
    let banner = |info: &ThreadInfoState| info.board_banner().map(|(note, count)| (note.title.clone(), count));
    assert_eq!(banner(&board(vec![])), None);
    let some = board(vec![entry("poll", false), entry("rules", true), entry("note", false), entry("link", true)]);
    assert_eq!(banner(&some), Some(("rules".to_string(), "2 pinned".to_string())));
    let none = board(vec![entry("newest", false), entry("older", false)]);
    assert_eq!(banner(&none), Some(("newest".to_string(), "2 on the group board".to_string())));
}

/// Opens a chat with one photo in it, which can be had from these links.
async fn open_chat_with_photo(rig: &mut Rig, preview: &str, href: &str) {
    let mut photo = message("m1", &user("111"), 1000, "");
    photo["attachment"] = json!({ "kind": "photo", "href": href, "thumb": preview });
    rig.core.reply("GET /api/threads/user/111/messages", 200, json!({ "messages": [photo] }));
    rig.send(Message::SelectThread(user("111"))).await;
}

#[tokio::test]
async fn a_photo_is_shown_from_whichever_of_its_links_works() {
    let mut rig = Rig::new().await;
    let preview = rig.core.serve("preview", 404, b"");
    let href = rig.core.serve("photo", 200, &crate::image_file::samples::jpeg_as_jpeg_xl());
    open_chat_with_photo(&mut rig, &preview, &href).await;
    assert_eq!(rig.app.image_size(&preview), Some((16, 8)));
    assert!(rig.app.image_failed.is_empty() && rig.app.image_inflight.is_empty());

    // It's saved from the preview if there is nothing better.
    rig.core.serve("preview", 200, &crate::image_file::samples::jpeg());
    let gone = rig.core.serve("gone", 404, b"");
    open_chat_with_photo(&mut rig, &preview, &gone).await;
    assert_eq!(rig.app.fetch_photo_file(gone).await.unwrap(), crate::image_file::samples::jpeg());
}

#[tokio::test]
async fn a_photo_that_does_not_load_is_tried_again_while_it_is_on_screen() {
    let mut rig = Rig::new().await;
    let photo = rig.core.serve("photo", 404, b"");
    open_chat_with_photo(&mut rig, &photo, &photo).await;
    let tries = |rig: &Rig| rig.core.calls("GET /files/photo").len();
    assert_eq!((tries(&rig), rig.app.missing_image(&photo)), (1, pictures::Missing::Loading));

    // Zalo has processed it by now, or the network is back.
    rig.core.serve("photo", 200, &crate::image_file::samples::jpeg());
    assert!(rig.draw(&photo).await);
    assert!(rig.app.image_failed.is_empty());

    let gone = rig.core.serve("gone", 404, b"");
    open_chat_with_photo(&mut rig, &gone, &gone).await;
    for _ in 0..10 {
        assert!(!rig.draw(&gone).await);
    }
    assert_eq!(rig.core.calls("GET /files/gone").len(), 6);
    assert_eq!(rig.app.missing_image(&gone), pictures::Missing::Failed);
    rig.core.serve("gone", 200, &crate::image_file::samples::jpeg());
    rig.send(Message::LoadMedia(gone.clone())).await;
    assert!(rig.draw(&gone).await);
}

#[tokio::test]
async fn a_download_that_is_no_picture_is_not_kept() {
    let mut rig = Rig::new().await;
    // Public Wi-Fi that wants a sign-in first answers for every server.
    let photo = rig.core.serve("photo", 200, b"<html>Sign in</html>");
    open_chat_with_photo(&mut rig, &photo, &photo).await;
    rig.core.serve("photo", 200, &crate::image_file::samples::jpeg());
    assert!(rig.draw(&photo).await);
}

#[tokio::test]
async fn photos_load_once_data_saver_is_turned_off() {
    let mut rig = Rig::new().await;
    rig.send(Message::SetDataSaver(true)).await;
    let photo = rig.core.serve("photo", 200, &crate::image_file::samples::jpeg());
    open_chat_with_photo(&mut rig, &photo, &photo).await;
    assert_eq!(rig.app.missing_image(&photo), pictures::Missing::HeldBack);
    rig.send(Message::SetDataSaver(false)).await;
    assert!(rig.app.image(&photo).is_some());
}

#[tokio::test]
async fn people_in_a_group_have_the_pictures_known_from_elsewhere() {
    let mut rig = Rig::new().await;
    let [friend, contact] = ["friend", "contact"].map(|name| {
        rig.core.serve(name, 200, &crate::image_file::samples::jpeg())
    });
    rig.core.reply("GET /api/friends", 200, json!([{ "id": "111", "name": "Lan", "avatar": friend }]));
    let task = rig.app.fetch_friends_task();
    rig.finish(task).await;
    let chat = json!({ "id": "222", "kind": "user", "name": "Minh", "avatar": contact });
    rig.app.set_threads(vec![serde_json::from_value(chat).unwrap()]);
    for (id, url) in [("111", &friend), ("222", &contact)] {
        assert!(rig.app.person_image(id).is_none());
        rig.draw(url).await;
        assert!(rig.app.person_image(id).is_some(), "{id}");
    }
    assert!(rig.app.person_image("333").is_none());
    rig.app.settings.hide_avatars = true;
    assert!(rig.app.person_image("111").is_none());
}

/// A `call` event of the core, about a call with Lan (`111`). `more` is added to it or replaces some.
fn call_event(kind: &str, id: &str, more: Value) -> Value {
    let mut call = json!({ "callId": id, "callerId": "111", "callerName": "Lan", "video": false });
    if kind != "incoming" {
        call["state"] = json!(kind);
        call["type"] = json!(kind);
    }
    call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    if kind == "incoming" {
        call = json!({ "type": "incoming", "call": call });
    }
    json!({ "type": "call", "call": call })
}

impl Rig {
    /// The call on screen: its id and state.
    fn call(&self) -> Option<(&str, &str)> {
        self.app.active_call.as_ref().map(|c| (c.call_id.as_str(), c.state.as_str()))
    }

    /// Calls Lan, up to where the core has started to.
    async fn call_lan(&mut self, video: bool) {
        let call = json!({
            "callId": "out", "callerId": "111", "callerName": "Lan", "video": video, "state": "calling", "outgoing": true,
        });
        self.core.reply("POST /api/calls/start", 200, call);
        self.send(Message::StartCall { user_id: "111".to_string(), video }).await;
        assert_eq!(self.call(), Some(("out", "calling")));
    }

    fn in_a_call(&self) -> bool {
        self.app.backend.call_media.is_active()
    }
}

#[tokio::test]
async fn a_second_call_does_not_replace_the_first() {
    let mut rig = Rig::new().await;
    rig.call_lan(false).await;
    rig.event(call_event("incoming", "in", json!({ "callerId": "222", "callerName": "Minh" }))).await;
    assert_eq!(rig.call(), Some(("out", "calling")));
    assert_eq!(rig.toast(), "Minh is calling.");

    // It ends, which is not the end of ours.
    rig.event(call_event("ended", "in", json!({ "act": "timeout" }))).await;
    assert_eq!(rig.call(), Some(("out", "calling")));
}

#[tokio::test]
async fn a_group_call_is_only_announced() {
    let mut rig = Rig::new().await;
    rig.event(call_event("incoming", "in", json!({ "group": true, "groupName": "Family" }))).await;
    assert_eq!(rig.call(), None);
    assert_eq!(rig.toast(), "Lan is calling in Family. Answer it in the Zalo app.");
}

#[tokio::test]
async fn hanging_up_before_a_call_is_placed_is_final() {
    let mut rig = Rig::new().await;
    let call = json!({ "callId": "out", "callerId": "111", "state": "calling", "outgoing": true });
    rig.core.reply("POST /api/calls/start", 200, call);
    let placing = rig.app.update(Message::StartCall { user_id: "111".to_string(), video: false });
    rig.send(Message::HangUpCall).await;
    rig.finish(placing).await;
    assert_eq!(rig.call(), None);
    assert_eq!(rig.core.calls("POST /api/calls/hangup").len(), 1);
}

#[tokio::test]
async fn a_call_that_did_not_work_out_says_why() {
    let mut rig = Rig::new().await;
    for (act, reason) in [("declined", "They declined the call."), ("busy", "They're in another call."), ("no_answer", "No answer.")] {
        rig.call_lan(false).await;
        rig.event(call_event("ended", "out", json!({ "act": act }))).await;
        assert_eq!((rig.call(), rig.toast()), (None, reason));
    }

    // The core ends it before it answers the request with the reason.
    rig.app.toast = None;
    rig.core.fail("POST /api/calls/start", "You can't call this person");
    let placing = rig.app.update(Message::StartCall { user_id: "111".to_string(), video: false });
    rig.event(call_event("outgoing", "out", json!({ "outgoing": true }))).await;
    rig.event(call_event("ended", "out", json!({ "act": "failed" }))).await;
    assert_eq!(rig.toast(), "");
    rig.finish(placing).await;
    assert!(rig.toast().contains("You can't call this person"), "{}", rig.toast());
    assert_eq!(rig.call(), None);

    // A call that couldn't be answered is over as well. The core doesn't say so on its own.
    rig.event(call_event("incoming", "in", json!({}))).await;
    rig.core.fail("POST /api/calls/in/answer", "The caller hung up");
    rig.send(Message::AnswerCall { call_id: "in".to_string(), video: false }).await;
    assert!(rig.toast().contains("The caller hung up"), "{}", rig.toast());
    assert_eq!(rig.call(), None);
}

#[tokio::test]
async fn the_other_side_sees_us_in_a_video_call_from_the_start() {
    let mut rig = Rig::new().await;
    rig.call_lan(true).await;
    let camera = "POST /api/calls/camera";
    assert!(rig.core.calls(camera).is_empty(), "the core has no use for it yet");
    rig.event(call_event("connected", "out", json!({ "video": true, "outgoing": true }))).await;
    assert_eq!(rig.core.sent(camera), [json!({ "on": true })]);
    assert!(rig.in_a_call() && rig.app.active_call.as_ref().unwrap().peer_camera_on);

    rig.event(json!({ "type": "call", "call": { "type": "peer", "callId": "out", "cameraOn": false, "muted": true } })).await;
    let call = rig.app.active_call.as_ref().unwrap();
    assert!(!call.peer_camera_on && call.peer_muted);

    rig.send(Message::Backend(BackendEvent::CallCameraFailed("it is in use".to_string()))).await;
    assert_eq!(rig.core.sent(camera), [json!({ "on": true }), json!({ "on": false })]);
    assert!(rig.toast().contains("it is in use") && !rig.app.call_camera_on);

    rig.event(json!({ "type": "call", "call": null })).await;
    assert_eq!(rig.call(), None);
    assert!(!rig.in_a_call());
}

#[tokio::test]
async fn a_video_call_answered_without_video_does_not_show_us() {
    let mut rig = Rig::new().await;
    rig.event(call_event("incoming", "in", json!({ "video": true }))).await;
    let answered = json!({ "callId": "in", "callerId": "111", "callerName": "Lan", "video": true, "state": "connected" });
    rig.core.reply("GET /api/calls/current", 200, answered);
    rig.send(Message::AnswerCall { call_id: "in".to_string(), video: false }).await;
    assert_eq!(rig.core.sent("POST /api/calls/in/answer"), [json!({ "video": false })]);
    assert_eq!(rig.call(), Some(("in", "connected")), "though its event was missed");

    rig.send(Message::SelectInputDevice(Some("Another microphone".to_string()))).await;
    assert!(rig.in_a_call() && !rig.app.backend.call_media.is_camera_on());
    assert!(rig.core.calls("POST /api/calls/camera").is_empty());
    rig.send(Message::HangUpCall).await;
}

#[tokio::test]
async fn the_chosen_microphone_is_kept_until_the_default_is_chosen_again() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectInputDevice(Some("Headset".to_string()))).await;
    rig.send(Message::SelectOutputDevice(Some("Headphones".to_string()))).await;
    let saved = rig.app.backend.load_desktop_settings();
    assert_eq!((saved.input_device.as_deref(), saved.output_device.as_deref()), (Some("Headset"), Some("Headphones")));

    rig.send(Message::SelectInputDevice(None)).await;
    assert_eq!(rig.app.backend.load_desktop_settings().input_device, None);
}

#[tokio::test]
async fn a_call_on_the_phone_is_left_to_it() {
    let mut rig = Rig::new().await;
    rig.event(call_event("incoming", "in", json!({}))).await;
    assert_eq!(rig.call(), Some(("in", "incoming")));
    rig.event(call_event("connected", "in", json!({}))).await;
    assert_eq!(rig.call(), None, "answered there");

    for state in ["outgoing", "ringing", "connected"] {
        rig.event(call_event(state, "phone", json!({ "outgoing": true }))).await;
        assert_eq!(rig.call(), None);
    }
    assert!(!rig.in_a_call());
}

#[tokio::test]
async fn a_call_does_not_ring_forever() {
    let mut rig = Rig::new().await;
    rig.event(call_event("incoming", "in", json!({}))).await;
    rig.send(Message::Tick).await;
    assert!(rig.call().is_some());
    rig.app.active_call.as_mut().unwrap().rings_until = 1;
    rig.send(Message::Tick).await;
    assert_eq!(rig.call(), None);
}

#[tokio::test]
async fn the_app_opens_with_the_pin_that_was_set() {
    let mut rig = Rig::new().await;
    rig.send(Message::PinSetupInputChanged(" 2468 ".to_string())).await;
    rig.send(Message::SaveAppLockPin).await;
    for (typed, opens) in [("1357", false), ("2468", true), (" 2468 ", true)] {
        rig.send(Message::LockNow).await;
        rig.send(Message::PinInputChanged(typed.to_string())).await;
        rig.send(Message::SubmitPinUnlock).await;
        assert_eq!(!rig.app.app_locked, opens, "{typed:?}");
    }
    // One that was set with its spaces, before they were dropped.
    rig.app.settings.app_lock_pin_hash = crate::utils::sha256_hex(" 2468 ");
    rig.send(Message::LockNow).await;
    rig.send(Message::PinInputChanged(" 2468 ".to_string())).await;
    rig.send(Message::SubmitPinUnlock).await;
    assert!(!rig.app.app_locked);
}

#[tokio::test]
async fn keys_do_nothing_behind_the_lock_screen() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.app.active_modal = Some(ActiveModal::Lightbox { url: "a".to_string(), title: String::new() });
    rig.app.app_locked = true;
    rig.send(Message::KeyPressed { key: "+".to_string(), modifiers: Modifiers::default() }).await;
    rig.send(escape()).await;
    assert_eq!(rig.app.lightbox_zoom, 1.0);
    assert!(rig.app.active_modal.is_some());
}

#[tokio::test]
async fn the_app_does_not_lock_during_a_call() {
    let mut rig = Rig::new().await;
    rig.app.settings.app_lock_enabled = true;
    rig.app.settings.app_lock_pin_hash = crate::utils::sha256_hex("2468");
    rig.app.settings.app_lock_timeout_secs = 60;
    rig.call_lan(true).await;
    rig.event(call_event("connected", "out", json!({ "outgoing": true }))).await;
    assert_eq!(rig.call(), Some(("out", "connected")));

    rig.app.last_activity_ms = now_ms() - 61_000;
    rig.send(Message::Tick).await;
    assert!(!rig.app.app_locked);
    // The time runs from its end.
    rig.event(call_event("ended", "out", json!({}))).await;
    rig.send(Message::Tick).await;
    assert!(!rig.app.app_locked);
    rig.app.last_activity_ms = now_ms() - 61_000;
    rig.send(Message::Tick).await;
    assert!(rig.app.app_locked);
}

#[tokio::test]
async fn another_server_is_used_once_its_address_is_complete() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Lan" }])).await;
    let before = rig.app.settings.server.clone();
    let other = StandInCore::start().await;
    other.reply("GET /api/status", 200, json!({ "state": "ready", "ownId": "someone else" }));
    let address = other.settings()["server"].clone();

    rig.send(Message::SetServerOnDevice(false)).await;
    rig.send(Message::SetRemoteServerUrl("ftp://nowhere".to_string())).await;
    rig.send(Message::ApplyServerSettings).await;
    assert!(rig.toast().contains("http://"), "{}", rig.toast());
    assert_eq!((&rig.app.settings.server, rig.app.threads.len()), (&before, 1));

    rig.send(Message::SetRemoteServerUrl(address["serverUrl"].as_str().unwrap().to_string())).await;
    rig.send(Message::SetRemoteServerToken(address["token"].as_str().unwrap().to_string())).await;
    assert_eq!(rig.app.settings.server, before, "still typing");
    rig.send(Message::ApplyServerSettings).await;
    assert_eq!(rig.toast(), "Connected to the server.");
    assert_eq!(rig.app.status.own_id.as_deref(), Some("someone else"));
    assert!(rig.app.threads.is_empty(), "those were on the other server");

    // An answer from the one before comes too late.
    rig.send(Message::ServerAnswered { server: before, res: Err("Connection refused".to_string()) }).await;
    assert_eq!((rig.toast(), &rig.app.core_error), ("Connected to the server.", &None));
}

#[tokio::test]
async fn settings_from_the_background_service_leave_a_draft_being_typed_alone() {
    let mut rig = Rig::new().await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("On my way".to_string())).await;
    let mut theirs = rig.app.settings.clone();
    theirs.drafts.clear();
    theirs.data_saver = true;
    rig.send(Message::Backend(BackendEvent::SettingsSynced(theirs.clone()))).await;
    assert!(rig.app.settings.data_saver);
    assert_eq!(rig.app.settings.drafts["user:111"], "On my way");

    // Saved: now both know the same, and what they say is the newest.
    rig.app.flush_drafts_if_dirty();
    rig.send(Message::Backend(BackendEvent::SettingsSynced(theirs))).await;
    assert!(rig.app.settings.drafts.is_empty());
}

/// What a window gets from the background service when it opens.
fn bootstrap(rig: &Rig, status: Value) -> Box<crate::backend::daemon_ipc::DaemonBootstrapDto> {
    Box::new(crate::backend::daemon_ipc::DaemonBootstrapDto {
        settings: rig.app.settings.clone(),
        status,
        status_error: None,
        threads: json!([{ "id": "111", "kind": "user", "name": "Lan" }]),
        labels: Value::Null,
        core_prefs: Value::Null,
        relay_status: None,
        scheduled: json!([]),
        reminders: json!([]),
        lock_state: Default::default(),
        unread_count: 0,
        connection_state: String::new(),
        concealed_chats: Some(ConcealedChats::Known(Default::default())),
    })
}

#[tokio::test]
async fn a_window_that_opens_again_has_everything() {
    let mut rig = Rig::new().await;
    rig.app.status = SessionStatus::default();
    let mut down = bootstrap(&rig, Value::Null);
    down.status_error = Some("The core didn't start".to_string());
    rig.send(Message::DaemonBootstrapLoaded(Ok(*down))).await;
    assert_eq!(rig.app.core_error.as_deref(), Some("The core didn't start"));

    rig.core.reply("GET /api/friends", 200, json!([{ "id": "111", "name": "Lan" }]));
    let up = bootstrap(&rig, json!({ "state": "ready", "ownId": "me" }));
    rig.send(Message::DaemonBootstrapLoaded(Ok(*up))).await;
    assert_eq!((rig.app.threads.len(), rig.app.friends.len()), (1, 1));
    assert_eq!(rig.app.core_error, None);
    assert_eq!(rig.core.calls("GET /api/friend-requests").len(), 1);
}

#[tokio::test]
async fn windows_hello_waits_to_hear_whether_the_app_is_locked() {
    use crate::backend::daemon_ipc::{AppLockState, DaemonLock};

    let mut rig = Rig::new().await;
    rig.app.settings.app_lock_enabled = true;
    rig.app.settings.app_lock_windows_hello = true;
    rig.app.settings.app_lock_timeout_secs = 60;
    let saved = serde_json::to_value(&rig.app.settings).unwrap();
    SettingsStore::open(&rig.dir).save(saved).unwrap();
    let nobody = DaemonLock { protocol_version: 1, pid: 0, port: 1, token: "token".to_string(), started_at_ms: 0 };

    let now = now_ms();
    let left = |explicitly_locked, ever_unlocked, last_activity_ms| {
        Some(AppLockState { explicitly_locked, ever_unlocked, last_activity_ms })
    };
    for (how, left, locked) in [
        ("unlocked, a moment ago", left(false, true, now - 5_000), false),
        ("unlocked, too long ago", left(false, true, now - 61_000), true),
        ("locked", left(true, true, now - 5_000), true),
        ("never unlocked", left(false, false, now - 5_000), true),
        ("nobody knows how", None, true),
    ] {
        rig.app = ZaloApp::from_backend(DesktopBackend::with_daemon(rig.dir.clone(), nobody.clone()));
        rig.send(Message::HelloAvailabilityChecked(HelloAvailability::Available)).await;
        assert!(rig.app.app_locked, "{how}: nothing to see yet");
        assert!(!rig.app.should_offer_hello(), "{how}: not known to be locked");

        let answer = match left {
            Some(lock_state) => {
                let mut boot = bootstrap(&rig, json!({ "state": "ready", "ownId": "me" }));
                boot.lock_state = lock_state;
                Ok(*boot)
            }
            None => Err("The background service doesn't answer".to_string()),
        };
        // What it goes on to ask the background service has no answer here.
        let _ = rig.app.update(Message::DaemonBootstrapLoaded(answer));
        assert_eq!(rig.app.app_locked, locked, "{how}");
        assert_eq!(rig.app.should_offer_hello(), locked, "{how}");
    }
}

#[tokio::test]
async fn a_restored_backup_brings_its_settings() {
    let mut rig = Rig::new().await;
    let file = rig.dir.join("mine.zalobak");
    rig.send(Message::SetDataSaver(true)).await;
    rig.app.backend.export_backup_async("secret".to_string(), file.clone()).await.unwrap();
    rig.send(Message::SetDataSaver(false)).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("Not in the backup".to_string())).await;

    rig.app.backup_password = "wrong".to_string();
    rig.send(Message::RestoreBackupFrom(file.clone())).await;
    assert!(!rig.app.settings.data_saver && rig.app.active_thread.is_some());
    assert_eq!(rig.app.settings.drafts["user:111"], "Not in the backup");

    rig.app.backup_password = "secret".to_string();
    rig.send(Message::RestoreBackupFrom(file)).await;
    assert_eq!(rig.toast(), "Backup restored and core restarted.");
    assert!(rig.app.settings.data_saver && rig.app.settings.drafts.is_empty());
    rig.app.flush_drafts_if_dirty();
    let saved = SettingsStore::open(&rig.dir).desktop_settings();
    assert!(saved.data_saver && saved.drafts.is_empty(), "nor written over afterwards");
}

#[tokio::test]
async fn only_messages_the_user_wants_to_hear_of_get_attention() {
    let mut rig = Rig::new().await;
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Lan" }, { "id": "9", "kind": "user", "name": "Shop", "isOfficialAccount": true }])).await;
    let wanted = |rig: &Rig, chat: &str, event: Value| {
        let msg = serde_json::from_value(message("m1", &user(chat), 1000, "hi")).unwrap();
        rig.app.wants_attention(&event, &msg)
    };
    let loud = json!({ "notify": true });
    assert!(wanted(&rig, "111", loud.clone()) && wanted(&rig, "9", loud.clone()));
    assert!(!wanted(&rig, "111", json!({ "notify": false, "muted": true })));
    rig.app.settings.hide_official_accounts = true;
    rig.app.settings.hidden_chats.insert("user:111".to_string());
    assert!(!wanted(&rig, "111", loud.clone()) && !wanted(&rig, "9", loud));
}

#[tokio::test]
async fn the_address_of_the_phone_bridge_stays_in_its_field() {
    let mut rig = Rig::new().await;
    rig.send(Message::RelayCustomUrlChanged(" https://zalo.example.org ".to_string())).await;
    rig.send(Message::ApplyRelayConfig { regenerate_token: false }).await;
    assert_eq!(rig.app.relay_custom_url_input, "https://zalo.example.org");
    // The next start of the app.
    let again = ZaloApp::from_backend(DesktopBackend::with_root_dir(rig.dir.clone()));
    assert_eq!(again.relay_custom_url_input, "https://zalo.example.org");
}

/// The window was closed while a message is on its way to a core that takes its time.
async fn closed_while_sending(daemon: bool) -> (Rig, Option<DaemonIpcHandle>, tokio::sync::watch::Sender<()>) {
    let mut rig = Rig::new().await;
    let daemon = if daemon { Some(rig.attach_to_daemon().await) } else { None };
    rig.chats(json!([{ "id": "111", "kind": "user", "name": "Lan" }])).await;
    rig.send(Message::SelectThread(user("111"))).await;
    rig.send(Message::ComposerTextChanged("On my way".to_string())).await;
    let route = "POST /api/threads/user/111/messages";
    rig.core.reply(route, 200, json!({ "msgId": "m1" }));
    let slow = rig.core.hold(route);
    rig.start(Message::SendMessage);
    eventually("it is on its way", || !rig.core.calls(route).is_empty()).await;
    assert_eq!(rig.start(Message::WindowCloseRequested), [Effect::HideToTray]);
    (rig, daemon, slow)
}

#[tokio::test]
async fn closing_the_window_does_not_cut_off_a_message() {
    let (mut rig, _daemon, slow) = closed_while_sending(true).await;
    drop(slow);
    rig.until_it_quits().await;
    let sent = rig.app.messages_by_thread["user:111"].last().unwrap();
    assert_eq!((sent.id.as_str(), sent.status.as_deref()), ("m1", Some("sent")));

    // With nothing left to do, it goes at once.
    let mut rig = Rig::new().await;
    let _daemon = rig.attach_to_daemon().await;
    assert_eq!(rig.send(Message::WindowCloseRequested).await, [Effect::HideToTray, Effect::Quit]);
}

#[tokio::test]
async fn a_message_that_fails_after_the_window_was_closed_is_told_and_kept() {
    let (mut rig, _daemon, slow) = closed_while_sending(true).await;
    rig.core.fail("POST /api/threads/user/111/messages", "Zalo is unreachable");
    drop(slow);
    rig.until_it_quits().await;
    eventually("a notification says so", || notifications::SHOWN.with_borrow(|shown| !shown.is_empty())).await;
    let failure = "Failed to send: HTTP 502: Zalo is unreachable".to_string();
    assert_eq!(notifications::SHOWN.take(), [("Zalỏ".to_string(), failure, Some(user("111")))]);
    assert_eq!(SettingsStore::open(&rig.dir).desktop_settings().drafts["user:111"], "On my way");
}

#[tokio::test]
async fn a_window_that_was_opened_again_meanwhile_stays() {
    let (mut rig, _daemon, slow) = closed_while_sending(true).await;
    assert_eq!(rig.start(Message::Backend(BackendEvent::ActivateWindow { wake_call_id: None })), [Effect::ShowWindow]);
    rig.start(Message::WindowFocusChanged(true));
    drop(slow);
    loop {
        let (done, effects) = rig.go_on(|msg| matches!(msg, Message::WorkFinished)).await;
        assert!(!effects.contains(&Effect::Quit));
        if done {
            break;
        }
    }
    assert!(rig.app.active_thread.is_some() && !rig.app.hidden_to_tray);
}

#[tokio::test]
async fn quitting_waits_for_a_message_but_not_forever() {
    for daemon in [true, false] {
        let mut rig = Rig::new().await;
        let _daemon = if daemon { Some(rig.attach_to_daemon().await) } else { None };
        let route = "POST /api/threads/user/111/read";
        let slow = rig.core.hold(route);
        rig.start(Message::MarkThreadRead(user("111")));
        eventually("it is on its way", || !rig.core.calls(route).is_empty()).await;
        let quit = Message::Backend(BackendEvent::TrayAction(TrayCommand::Quit));
        assert_eq!(rig.start(quit), [Effect::HideToTray]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rig.done.try_recv().is_err(), "it may still get there");
        rig.until_it_quits().await;
        drop(slow);
    }
}

#[tokio::test]
async fn a_closed_window_is_not_read_in() {
    let (mut rig, _daemon, _slow) = closed_while_sending(true).await;
    assert!(rig.app.reported_viewing.is_none());
    let read = "POST /api/threads/user/111/read";
    let when_it_was_open = rig.core.calls(read).len();
    let news = message("m2", &user("111"), now_ms(), "Where are you?");
    rig.event(json!({ "type": "message", "notify": true, "message": news })).await;
    assert_eq!(rig.core.calls(read).len(), when_it_was_open);
}

#[tokio::test]
async fn a_call_goes_on_after_the_window_was_closed() {
    let mut rig = Rig::new().await;
    let _daemon = rig.attach_to_daemon().await;
    rig.call_lan(false).await;
    assert_eq!(rig.start(Message::WindowCloseRequested), [Effect::HideToTray]);
    assert_eq!(rig.call(), Some(("out", "calling")));
    let over = Message::Backend(BackendEvent::ZaloRaw(call_event("ended", "out", json!({ "act": "declined" })).to_string()));
    rig.start(over);
    assert_eq!(rig.call(), None);
    rig.until_it_quits().await;
}
