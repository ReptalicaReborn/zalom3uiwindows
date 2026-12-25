//! A Zalo core for tests. It remembers what it was asked and answers what it was told to, and it is
//! reached the way a remote server is, so there is no Zalo session involved.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};

const TOKEN: &str = "the access token";

/// A request it got: `"PUT /api/labels"`, the query string and the JSON body (or `null`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    pub route: String,
    pub query: String,
    pub body: Value,
}

/// What it answers to what it is asked for: the HTTP status and the body.
type Answers<T> = Arc<Mutex<HashMap<String, (u16, T)>>>;

#[derive(Clone)]
pub(crate) struct StandInCore {
    url: String,
    calls: Arc<Mutex<Vec<Call>>>,
    replies: Answers<Value>,
    files: Answers<Vec<u8>>,
    /// Routes that aren't answered before their sender is gone.
    held: Arc<Mutex<HashMap<String, watch::Receiver<()>>>>,
    /// For everyone on `/ws`. `None` ends the connections.
    events: broadcast::Sender<Option<String>>,
}

impl StandInCore {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core = Self {
            url: format!("http://{}", listener.local_addr().unwrap()),
            calls: Default::default(),
            replies: Default::default(),
            files: Default::default(),
            held: Default::default(),
            events: broadcast::Sender::new(64),
        };
        for list in ["threads", "friends", "friend-requests", "friend-requests/sent"] {
            core.reply(&format!("GET /api/{list}"), 200, json!([]));
        }
        let router = axum::Router::new()
            .route("/ws", axum::routing::get(Self::send_events))
            .route("/ws/call-audio", axum::routing::get(Self::stay_on_the_line))
            .fallback(Self::answer)
            .layer(middleware::from_fn(Self::check_token))
            .route("/files/{name}", axum::routing::get(Self::send_file))
            .with_state(core.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        core
    }

    /// The app's settings for using it.
    pub fn settings(&self) -> Value {
        json!({ "server": { "onDevice": false, "serverUrl": self.url, "token": TOKEN } })
    }

    async fn check_token(request: Request, next: Next) -> Response {
        let sent = request.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        if sent != Some(format!("Bearer {TOKEN}").as_str()) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        next.run(request).await
    }

    async fn answer(State(core): State<Self>, method: Method, uri: Uri, body: Bytes) -> (StatusCode, String) {
        let route = format!("{method} {}", uri.path());
        core.calls.lock().unwrap().push(Call {
            route: route.clone(),
            query: uri.query().unwrap_or("").to_string(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        });
        let held = core.held.lock().unwrap().get(&route).cloned();
        if let Some(mut held) = held {
            let _ = held.changed().await;
        }
        match core.replies.lock().unwrap().get(&route) {
            Some((status, Value::Null)) => (StatusCode::from_u16(*status).unwrap(), String::new()),
            Some((status, body)) => (StatusCode::from_u16(*status).unwrap(), body.to_string()),
            None if method == Method::GET && uri.path().ends_with("/messages") => {
                (StatusCode::OK, json!({ "messages": [] }).to_string())
            }
            None => (StatusCode::NO_CONTENT, String::new()),
        }
    }

    async fn send_file(State(core): State<Self>, uri: Uri) -> (StatusCode, Vec<u8>) {
        core.calls.lock().unwrap().push(Call {
            route: format!("GET {}", uri.path()),
            query: String::new(),
            body: Value::Null,
        });
        let files = core.files.lock().unwrap();
        match files.get(uri.path().trim_start_matches("/files/")) {
            Some((status, content)) => (StatusCode::from_u16(*status).unwrap(), content.clone()),
            None => (StatusCode::NOT_FOUND, Vec::new()),
        }
    }

    async fn send_events(State(core): State<Self>, ws: WebSocketUpgrade) -> Response {
        let told = core.replies.lock().unwrap().get("GET /ws").map(|(status, _)| *status);
        if let Some(refused) = told.filter(|status| *status != 101) {
            return StatusCode::from_u16(refused).unwrap().into_response();
        }
        let mut events = core.events.subscribe();
        ws.on_upgrade(async move |mut socket: WebSocket| {
            loop {
                tokio::select! {
                    event = events.recv() => {
                        let Ok(Some(event)) = event else { return };
                        if socket.send(Message::Text(event.into())).await.is_err() {
                            return;
                        }
                    }
                    frame = socket.recv() => if !matches!(frame, Some(Ok(_))) {
                        return;
                    },
                }
            }
        })
    }

    /// The sound of a call: silence, until the app hangs up.
    async fn stay_on_the_line(ws: WebSocketUpgrade) -> Response {
        ws.on_upgrade(async |mut socket: WebSocket| while let Some(Ok(_)) = socket.recv().await {})
    }

    /// From now on `route` (without its query) is answered with this. `null` is an empty body.
    pub fn reply(&self, route: &str, status: u16, body: Value) {
        self.replies.lock().unwrap().insert(route.to_string(), (status, body));
    }

    /// From now on anyone gets this from the link it returns, as from Zalo's servers for pictures.
    pub fn serve(&self, name: &str, status: u16, content: &[u8]) -> String {
        self.files.lock().unwrap().insert(name.to_string(), (status, content.to_vec()));
        format!("{}/files/{name}", self.url)
    }

    /// `route` isn't answered as long as what this returns is there.
    pub fn hold(&self, route: &str) -> watch::Sender<()> {
        let (holding, held) = watch::channel(());
        self.held.lock().unwrap().insert(route.to_string(), held);
        holding
    }

    /// `route` fails the way the core reports errors.
    pub fn fail(&self, route: &str, reason: &str) {
        self.reply(route, 502, json!({ "error": reason }));
    }

    pub fn all_calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn calls(&self, route: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.route == route).cloned().collect()
    }

    /// The JSON bodies sent to `route`, oldest first.
    pub fn sent(&self, route: &str) -> Vec<Value> {
        self.calls(route).into_iter().map(|c| c.body).collect()
    }

    /// How many there are on `/ws`.
    pub fn listeners(&self) -> usize {
        self.events.receiver_count()
    }

    /// Sends an event to everyone on `/ws`.
    pub fn event(&self, event: Value) {
        let _ = self.events.send(Some(event.to_string()));
    }

    /// Ends every connection to `/ws`.
    pub fn hang_up(&self) {
        let _ = self.events.send(None);
    }
}

/// Waits for something that happens in the background.
pub(crate) async fn eventually(what: &str, mut happened: impl FnMut() -> bool) {
    for _ in 0..1_000 {
        if happened() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("this never happened: {what}");
}
