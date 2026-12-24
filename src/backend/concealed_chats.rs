//! Finds out which chats the user hid in Zalo.
//!
//! Zalo gives the list of them, along with their PIN, to every client and leaves it to that to keep
//! them out of sight. The core doesn't ask for it and serves these chats like any other, so it is
//! done here, with the login the core saved. That only works for the core of this computer: a remote
//! server keeps its login to itself.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;
use zalo_proto::{md5_hex, Credentials, ProtoError, ZaloClient};

use crate::backend::core_manager::CoreManager;
use crate::backend::events::PresenceState;
use crate::backend::settings_store::atomic_write_bytes;
use crate::models::{ConcealedChats, ConcealedList, ServerSettings, ThreadRef};

/// Zalo's last answer, so that the chats are out of sight from the start, and without a connection.
/// Next to the core's `credentials.json`, whose account it belongs to.
const SAVED_AS: &str = "hidden_chats.json";

/// How long Zalo may take to answer, which includes signing in.
const ANSWER_WITHIN: Duration = Duration::from_secs(12);
/// Zalo doesn't tell when the user hides a chat on another device, so it is asked again this often.
const ASK_EVERY: Duration = Duration::from_secs(10 * 60);
/// It is asked sooner when the user turns to the window, or a lost connection is back, but not more
/// often than this.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(20);
/// How long to wait after each failure in a row, before `ASK_EVERY` applies again.
const RETRY_AFTER: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
/// The chats are held back until it is known which of them to hide, but not for longer than this
/// many failures.
const HOLD_BACK_FOR: usize = 2;

/// Keeps `presence` told of the chats that are hidden in Zalo, until the end of the program.
pub async fn follow(core_mgr: Arc<CoreManager>, presence: Arc<PresenceState>) {
    let zalo = Zalo::default();
    let server = core_mgr.settings().watch_server();
    follow_with(server, core_mgr.data_dir(), &presence, |login| zalo.concealed_chats(login)).await;
}

async fn follow_with<Ask, Answer>(
    mut server: watch::Receiver<ServerSettings>,
    data_dir: &Path,
    presence: &PresenceState,
    ask: Ask,
) where
    Ask: Fn(Credentials) -> Answer,
    Answer: Future<Output = Result<ConcealedList, String>>,
{
    loop {
        let on_device = server.borrow_and_update().on_device;
        let follow = async {
            if on_device {
                follow_login(data_dir, presence, &ask).await;
            } else {
                presence.set_concealed(ConcealedChats::Unavailable);
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = follow => return,
            changed = server.changed() => if changed.is_err() { return },
        }
    }
}

/// [`follow`] for the core of this computer, whoever signs in to it.
async fn follow_login<Ask, Answer>(data_dir: &Path, presence: &PresenceState, ask: &Ask)
where
    Ask: Fn(Credentials) -> Answer,
    Answer: Future<Output = Result<ConcealedList, String>>,
{
    let mut session = presence.watch_session();
    let mut login = None;
    let mut known = None;
    let mut failures = 0;
    let mut asked: Option<Instant> = None;
    let mut due = Instant::now();
    presence.set_concealed(ConcealedChats::Unknown);
    loop {
        let signed_in = matches!(session.borrow_and_update().as_str(), "ready" | "disconnected" | "paused");
        let credentials = read_credentials(data_dir);
        let current = credentials.as_ref().map(login_id);
        if current != login {
            known = saved_list(data_dir, current.as_deref());
            presence.set_concealed(known.clone().map_or(ConcealedChats::Unknown, ConcealedChats::Known));
            login = current;
            failures = 0;
            asked = None;
            due = Instant::now();
        }

        if signed_in && due <= Instant::now() {
            asked = Some(Instant::now());
            let answer = async {
                let login = credentials.ok_or("the core saved no login")?;
                tokio::time::timeout(ANSWER_WITHIN, ask(login)).await.map_err(|_| "no answer")?
            };
            match answer.await {
                Ok(list) => {
                    if known.as_ref() != Some(&list) {
                        save_list(data_dir, login.as_deref(), &list);
                        known = Some(list.clone());
                    }
                    presence.set_concealed(ConcealedChats::Known(list));
                    failures = 0;
                    due = Instant::now() + ASK_EVERY;
                }
                Err(err) => {
                    tracing::warn!("Zalo didn't say which chats are hidden: {err}");
                    due = Instant::now() + RETRY_AFTER.get(failures).copied().unwrap_or(ASK_EVERY);
                    failures += 1;
                    if failures >= HOLD_BACK_FOR && known.is_none() {
                        presence.set_concealed(ConcealedChats::Unavailable);
                    }
                }
            }
            continue;
        }

        let wanted = async {
            tokio::select! {
                changed = session.changed() => changed.is_ok(),
                () = presence.concealed_chats_wanted() => true,
            }
        };
        tokio::select! {
            on = wanted => {
                if !on {
                    return;
                }
                let soonest = asked.map_or_else(Instant::now, |asked| asked + ASK_AGAIN_AFTER);
                due = due.min(soonest);
            }
            () = tokio::time::sleep_until(due), if signed_in => {}
        }
    }
}

/// The login the core uses, if there is one.
fn read_credentials(data_dir: &Path) -> Option<Credentials> {
    let saved = std::fs::read(data_dir.join("credentials.json")).ok()?;
    serde_json::from_slice(&saved).ok()
}

/// Tells one login from the next. (`imei` is made up anew for each.)
fn login_id(credentials: &Credentials) -> String {
    md5_hex(credentials.imei.as_bytes())
}

#[derive(Serialize, Deserialize)]
struct Saved {
    /// The [`login_id`] it was fetched with.
    login: Option<String>,
    #[serde(flatten)]
    list: ConcealedList,
}

/// What was saved for this login. The list of any other is deleted.
fn saved_list(data_dir: &Path, login: Option<&str>) -> Option<ConcealedList> {
    let path = data_dir.join(SAVED_AS);
    let saved = serde_json::from_slice::<Saved>(&std::fs::read(&path).ok()?).ok();
    let of_this_login = saved.filter(|saved| login.is_some() && saved.login.as_deref() == login);
    if of_this_login.is_none() {
        let _ = std::fs::remove_file(&path);
    }
    of_this_login.map(|saved| saved.list)
}

fn save_list(data_dir: &Path, login: Option<&str>, list: &ConcealedList) {
    let saved = Saved { login: login.map(str::to_string), list: list.clone() };
    let written = serde_json::to_vec(&saved)
        .map_err(|err| err.to_string())
        .and_then(|bytes| atomic_write_bytes(&data_dir.join(SAVED_AS), &bytes));
    if let Err(err) = written {
        tracing::warn!("Couldn't save which chats are hidden: {err}");
    }
}

/// A session with Zalo beside the core's, which can't be shared. It has no live connection, so
/// neither gets in the way of the other.
#[derive(Default)]
struct Zalo {
    client: Mutex<Option<ZaloClient>>,
}

impl Zalo {
    async fn concealed_chats(&self, login: Credentials) -> Result<ConcealedList, String> {
        let mut client = self.client.lock().await;
        if let Some(signed_in) = client.take().filter(|client| client.ctx().imei == login.imei) {
            match fetch(&signed_in).await {
                Ok(list) => {
                    *client = Some(signed_in);
                    return Ok(list);
                }
                // It may be the session that ended.
                Err(err) => tracing::debug!("Signing in again to ask for the hidden chats: {err}"),
            }
        }
        let signed_in = zalo_proto::login_cookie(login).await.map_err(describe)?;
        let list = fetch(&signed_in).await?;
        *client = Some(signed_in);
        Ok(list)
    }
}

async fn fetch(client: &ZaloClient) -> Result<ConcealedList, String> {
    let zalo = client.ctx();
    let service = zalo.service_url("conversation").ok_or("no address for the conversation service")?;
    let url = format!("{service}/api/hiddenconvers/get-all");
    let answer = client.http().get_encrypted(zalo, &url, &json!({ "imei": zalo.imei }), &[]).await;
    read_answer(&answer.map_err(describe)?)
}

/// Reads `{ pin, threads: [{ thread_id, is_group }] }`. Both are left out, or null, for someone who
/// never hid a chat.
fn read_answer(answer: &Value) -> Result<ConcealedList, String> {
    let field = |name: &str| answer.get(name).filter(|value| !value.is_null());
    let threads: &[Value] = match field("threads") {
        None => &[],
        Some(Value::Array(threads)) => threads,
        Some(_) => return Err("an answer that can't be read".to_string()),
    };
    let key = |thread: &Value| {
        let id = match thread.get("thread_id")? {
            Value::String(id) if !id.is_empty() => id.clone(),
            Value::Number(id) => id.to_string(),
            _ => return None,
        };
        let group = match thread.get("is_group") {
            Some(Value::Bool(group)) => *group,
            Some(Value::Number(group)) => group.as_i64() != Some(0),
            _ => false,
        };
        Some(ThreadRef::new(if group { "group" } else { "user" }, id).key())
    };
    Ok(ConcealedList {
        pin_md5: field("pin").and_then(Value::as_str).unwrap_or_default().to_string(),
        chats: threads.iter().filter_map(key).collect::<BTreeSet<_>>(),
    })
}

/// What went wrong, without the address that was called: that has the login in it.
fn describe(err: ProtoError) -> String {
    match err {
        ProtoError::Http(err) => err.without_url().to_string(),
        err => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use axum::extract::{Query, State};
    use zalo_proto::{decode_aes, encode_aes, ZaloContext, ZaloHttp};

    use super::*;

    fn list(chats: &[&str]) -> ConcealedList {
        ConcealedList {
            pin_md5: md5_hex(b"7193"),
            chats: chats.iter().map(|chat| chat.to_string()).collect(),
        }
    }

    fn known(chats: &[&str]) -> ConcealedChats {
        ConcealedChats::Known(list(chats))
    }

    #[test]
    fn reads_which_chats_are_hidden() {
        let read = |answer: Value| read_answer(&answer).unwrap();
        let pin = md5_hex(b"7193");
        // As zca-js documents it.
        let answer = json!({ "pin": pin, "threads": [
            { "is_group": 0, "thread_id": "111" },
            { "is_group": 1, "thread_id": "222" },
        ] });
        assert_eq!(read(answer), list(&["user:111", "group:222"]));
        let odd = json!({ "pin": pin, "threads": [
            { "is_group": true, "thread_id": 333 }, { "thread_id": "" }, "?",
        ] });
        assert_eq!(read(odd), list(&["group:333"]));

        // Someone who never hid a chat.
        for nothing in [Value::Null, json!({}), json!({ "pin": null, "threads": null }), json!({ "threads": [] })] {
            assert_eq!(read(nothing), ConcealedList::default());
        }
        // Not to be taken for an empty list.
        assert!(read_answer(&json!({ "threads": "3" })).is_err());
    }

    /// Zalo's conversation service. It answers a request that is encrypted as it should be.
    async fn conversation_service(State((secret, asked_by)): State<(String, String)>, Query(query): Query<Value>) -> String {
        let params = decode_aes(&secret, query["params"].as_str().unwrap()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&params).unwrap(), json!({ "imei": asked_by }));
        let answer = json!({ "error_code": 0, "error_message": "Successful.", "data": {
            "pin": md5_hex(b"7193"), "threads": [{ "is_group": 1, "thread_id": "222" }],
        } });
        let data = encode_aes(&secret, &answer.to_string()).unwrap();
        json!({ "error_code": 0, "error_message": "Successful.", "data": data }).to_string()
    }

    #[tokio::test]
    async fn asks_zalo_the_way_its_clients_do() {
        // 16 bytes, in Base64.
        let secret = "MDEyMzQ1Njc4OWFiY2RlZg==".to_string();
        let router = axum::Router::new()
            .route("/api/hiddenconvers/get-all", axum::routing::get(conversation_service))
            .with_state((secret.clone(), "this-device".to_string()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let client = ZaloClient::new(
            Arc::new(ZaloContext {
                uid: "1".to_string(),
                imei: "this-device".to_string(),
                user_agent: "a browser".to_string(),
                language: "vi".to_string(),
                api_type: 30,
                api_version: 667,
                secret_key: secret,
                service_map: [("conversation".to_string(), vec![service])].into(),
                ws_urls: Vec::new(),
                ctrs_urls: Vec::new(),
                settings: Value::Null,
                extra_ver: Value::Null,
                login_info: Value::Null,
                cookies: Default::default(),
                upload_callbacks: Default::default(),
            }),
            ZaloHttp::new().unwrap(),
        );
        assert_eq!(fetch(&client).await, Ok(list(&["group:222"])));
    }

    /// [`follow_with`], a Zalo that answers what it is told to, and the time, which only passes
    /// when the test waits.
    struct Rig {
        dir: PathBuf,
        server: watch::Sender<ServerSettings>,
        presence: Arc<PresenceState>,
        answer: Arc<Mutex<Result<ConcealedList, String>>>,
        /// Who asked, and in which second.
        asked: Arc<Mutex<Vec<(String, u64)>>>,
        start: Instant,
        _following: tokio::task::JoinHandle<()>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("zalo-concealed-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self::in_dir(dir)
        }

        fn in_dir(dir: PathBuf) -> Self {
            let server = watch::Sender::new(ServerSettings { on_device: true, ..Default::default() });
            let presence = Arc::new(PresenceState::new());
            let answer = Arc::new(Mutex::new(Ok(ConcealedList::default())));
            let asked = Arc::new(Mutex::new(Vec::new()));
            let start = Instant::now();
            let following = {
                let (server, dir, presence) = (server.subscribe(), dir.clone(), Arc::clone(&presence));
                let (answer, asked) = (Arc::clone(&answer), Arc::clone(&asked));
                tokio::spawn(async move {
                    let ask = |login: Credentials| {
                        asked.lock().unwrap().push((login.imei, start.elapsed().as_secs()));
                        std::future::ready(answer.lock().unwrap().clone())
                    };
                    follow_with(server, &dir, &presence, ask).await;
                })
            };
            Self { dir, server, presence, answer, asked, start, _following: following }
        }

        /// The app is closed and opened again.
        async fn reopened(self) -> Self {
            self._following.abort();
            tokio::time::sleep(Duration::from_millis(1)).await;
            let dir = self.dir.clone();
            let kept = dir.with_extension("kept");
            std::fs::rename(&dir, &kept).unwrap();
            drop(self);
            std::fs::rename(&kept, &dir).unwrap();
            Self::in_dir(dir)
        }

        fn zalo_says(&self, answer: Result<ConcealedList, &str>) {
            *self.answer.lock().unwrap() = answer.map_err(str::to_string);
        }

        async fn sign_in(&self, imei: &str) {
            self.session("logging_in").await;
            let login = json!({ "imei": imei, "cookie": [], "userAgent": "a browser" });
            std::fs::write(self.dir.join("credentials.json"), login.to_string()).unwrap();
            self.session("ready").await;
        }

        async fn session(&self, state: &str) {
            self.presence.set_connection_state(state);
            self.wait(0).await;
        }

        async fn wait(&self, seconds: u64) {
            tokio::time::sleep(Duration::from_secs(seconds) + Duration::from_millis(1)).await;
        }

        fn concealed(&self) -> ConcealedChats {
            self.presence.watch_concealed().borrow().clone()
        }

        /// The seconds in which it was asked since this was last called.
        fn asked_at(&self) -> Vec<u64> {
            self.asked.lock().unwrap().drain(..).map(|(_, second)| second).collect()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hidden_chats_are_known_from_the_login_on_and_after_a_restart_at_once() {
        let rig = Rig::new("known");
        rig.zalo_says(Ok(list(&["user:1"])));
        rig.wait(60).await;
        assert_eq!((rig.concealed(), rig.asked_at()), (ConcealedChats::Unknown, vec![]));

        rig.sign_in("a").await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:1"]), vec![60]));

        let rig = rig.reopened().await;
        rig.zalo_says(Ok(list(&["user:1", "group:2"])));
        rig.session("logging_in").await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:1"]), vec![]));
        rig.session("ready").await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:1", "group:2"]), vec![0]));

        // Hidden on the phone meanwhile.
        rig.zalo_says(Ok(list(&["user:3"])));
        rig.wait(599).await;
        assert_eq!(rig.concealed(), known(&["user:1", "group:2"]));
        rig.wait(1).await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:3"]), vec![600]));
    }

    #[tokio::test(start_paused = true)]
    async fn chats_are_not_held_back_forever_when_zalo_does_not_say() {
        let rig = Rig::new("fails");
        rig.zalo_says(Err("down"));
        rig.sign_in("a").await;
        assert_eq!(rig.concealed(), ConcealedChats::Unknown);
        rig.wait(2).await;
        assert_eq!(rig.concealed(), ConcealedChats::Unavailable);
        rig.wait(1300).await;
        assert_eq!(rig.asked_at(), [0, 2, 12, 42, 162, 762]);

        rig.zalo_says(Ok(list(&["user:1"])));
        rig.wait(100).await;
        assert_eq!(rig.concealed(), known(&["user:1"]));

        // What was known then stays good.
        rig.zalo_says(Err("down"));
        rig.wait(3600).await;
        assert_eq!(rig.concealed(), known(&["user:1"]));
        assert!(rig.asked_at().len() > 5);
        let rig = rig.reopened().await;
        rig.zalo_says(Err("down"));
        rig.sign_in("a").await;
        rig.wait(60).await;
        assert_eq!(rig.concealed(), known(&["user:1"]));
    }

    #[tokio::test(start_paused = true)]
    async fn another_account_has_other_hidden_chats() {
        let rig = Rig::new("accounts");
        rig.zalo_says(Ok(list(&["user:1"])));
        rig.sign_in("a").await;
        assert_eq!(rig.concealed(), known(&["user:1"]));

        std::fs::remove_file(rig.dir.join("credentials.json")).unwrap();
        rig.session("logged_out").await;
        assert_eq!(rig.concealed(), ConcealedChats::Unknown);
        assert!(!rig.dir.join(SAVED_AS).exists());

        rig.zalo_says(Ok(list(&["user:2"])));
        rig.sign_in("b").await;
        assert_eq!(rig.concealed(), known(&["user:2"]));
        let asked = std::mem::take(&mut *rig.asked.lock().unwrap());
        assert_eq!(asked, [("a".to_string(), 0), ("b".to_string(), 0)]);
    }

    #[tokio::test(start_paused = true)]
    async fn turning_to_the_window_finds_out_what_was_hidden_meanwhile() {
        let rig = Rig::new("focus");
        rig.sign_in("a").await;
        assert_eq!(rig.asked_at(), [0]);
        let turn_to = || {
            rig.presence.set_window_focused(false);
            rig.presence.set_window_focused(true);
        };
        rig.wait(5).await;
        turn_to();
        rig.wait(1).await;
        turn_to();
        rig.wait(60).await;
        assert_eq!(rig.asked_at(), [20]);

        rig.zalo_says(Ok(list(&["user:1"])));
        turn_to();
        rig.wait(0).await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:1"]), vec![66]));
        assert_eq!(rig.start.elapsed().as_secs(), 66);
    }

    #[tokio::test(start_paused = true)]
    async fn a_remote_server_keeps_its_login_to_itself() {
        let rig = Rig::new("remote");
        rig.zalo_says(Ok(list(&["user:1"])));
        rig.sign_in("a").await;
        rig.server.send_modify(|server| server.on_device = false);
        rig.wait(3600).await;
        assert_eq!((rig.concealed(), rig.asked_at()), (ConcealedChats::Unavailable, vec![0]));

        rig.server.send_modify(|server| server.on_device = true);
        rig.wait(0).await;
        assert_eq!((rig.concealed(), rig.asked_at()), (known(&["user:1"]), vec![3600]));
    }
}
