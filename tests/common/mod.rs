//! A whole bot wired to fake Google, Telegram and Claude.

#![allow(dead_code)]

pub mod google;
pub mod pushover;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::Uri,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use taskobot::{App, config::Config, domain::users, mcp, telegram};
use teloxide::types::{CallbackQuery, Message};
use tokio::net::TcpListener;

pub const OWNER: i64 = 1001;
pub const FRIEND: i64 = 1002;
pub const STRANGER: i64 = 9999;
pub const TOKEN: &str = "sk-ant-oat01-testtoken_ABCDEF";
/// Friday 2026-12-04 10:00 in São Paulo.
pub const NOW: &str = "2026-12-04T13:00:00Z";

pub fn ts(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_second()
}

#[derive(Default)]
pub struct Telegram {
    /// `(method, body)` of every call.
    pub calls: Vec<(String, Value)>,
    /// Contents served for downloads, by file id.
    pub files: HashMap<String, Vec<u8>>,
    next: i64,
}

type Chat = Arc<Mutex<Telegram>>;

async fn bot_api(State(chat): State<Chat>, uri: Uri, body: Bytes) -> Response {
    // File downloads: the "file id" doubles as the content.
    if let Some(name) = uri.path().strip_prefix("/file/").and_then(|p| p.split('/').next_back()) {
        let content = chat.lock().unwrap().files.get(name).cloned().unwrap_or_default();
        return content.into_response();
    }
    let method = uri.path().rsplit('/').next().unwrap_or_default().to_string();
    let body: Value =
        serde_json::from_slice(&body).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&body) }));
    let mut t = chat.lock().unwrap();
    t.next += 1;
    let message = json!({ "message_id": t.next, "date": 0, "text": "x",
        "chat": { "id": body["chat_id"].as_i64().unwrap_or(0), "type": "private", "first_name": "x" } });
    let name = method.to_lowercase();
    t.calls.push((name.clone(), body));
    let result = match name.as_str() {
        "getfile" => {
            let id = t.calls.last().unwrap().1["file_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            json!({ "file_id": id, "file_unique_id": id, "file_size": 1, "file_path": id })
        }
        "sendmessage" | "editmessagereplymarkup" | "senddocument" => message,
        _ => Value::Bool(true),
    };
    Json(json!({ "ok": true, "result": result })).into_response()
}

async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

pub struct World {
    pub app: Arc<App>,
    pub google: google::Shared,
    pub telegram: Chat,
    pub pushover: pushover::Shared,
    pub dir: tempfile::TempDir,
    message_id: std::sync::atomic::AtomicI64,
}

impl World {
    pub async fn new() -> World {
        World::configured(|_| {}).await
    }

    pub async fn with_claude(claude_bin: String) -> World {
        World::configured(|cfg| cfg.claude_bin = claude_bin).await
    }

    pub async fn configured(change: impl FnOnce(&mut Config)) -> World {
        let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake_claude.py");
        let google: google::Shared = Default::default();
        google.lock().unwrap().calendars.push((
            "me@example.com".into(),
            "me@example.com".into(),
            "owner".into(),
            true,
        ));
        google
            .lock()
            .unwrap()
            .tasklists
            .push(("default".into(), "My Tasks".into()));
        let google_url = serve(google::router(google.clone())).await;
        let telegram: Chat = Default::default();
        let telegram_url = serve(Router::new().fallback(bot_api).with_state(telegram.clone())).await;
        let pushover: pushover::Shared = Default::default();
        let pushover_url = serve(pushover::router(pushover.clone())).await;
        let mcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config {
            telegram_token: "123:TELEGRAMSECRET".into(),
            allowed_ids: [OWNER, FRIEND].into(),
            owner_id: Some(OWNER),
            app_secret: "0123456789abcdef0123456789abcdef".into(),
            public_url: "https://bot.example.com".into(),
            google_client_id: "client".into(),
            google_client_secret: "GOOGLESECRET".into(),
            data_dir: dir.path().to_path_buf(),
            http_addr: "127.0.0.1:0".parse().unwrap(),
            mcp_addr: mcp_listener.local_addr().unwrap(),
            default_timezone: "UTC".into(),
            claude_bin: fake.to_string_lossy().into_owned(),
            whisper_bin: "false".into(),
            whisper_model: "none".into(),
            ffmpeg_bin: "false".into(),
            pushover_token: Some("PUSHOVERSECRET".into()),
            pushover_url,
            google_api_base: google_url.clone(),
            google_tasks_base: google_url.clone(),
            google_auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            google_token_url: format!("{google_url}/token"),
            telegram_api_url: Some(telegram_url),
        };
        change(&mut cfg);
        let app = Arc::new(App::new(cfg).await.unwrap());
        app.set_clock(ts(NOW));
        app.set_settle_ms(50);
        let router = mcp::router(app.clone());
        tokio::spawn(async move { axum::serve(mcp_listener, router).await });
        World {
            app,
            google,
            telegram,
            pushover,
            dir,
            message_id: 100.into(),
        }
    }

    fn next_id(&self) -> i64 {
        self.message_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub async fn message(&self, from: i64, extra: Value) {
        let mut raw = json!({
            "message_id": self.next_id(), "date": 0,
            "chat": { "id": from, "type": "private", "first_name": "Sam" },
            "from": { "id": from, "is_bot": false, "first_name": "Sam", "language_code": "en" },
        });
        for (k, v) in extra.as_object().unwrap() {
            raw[k] = v.clone();
        }
        let message: Message = serde_json::from_str(&raw.to_string()).expect("a valid message");
        telegram::on_message(self.app.clone(), message).await.unwrap();
    }

    /// Makes `id` downloadable.
    pub fn upload(&self, id: &str, content: &[u8]) {
        self.telegram.lock().unwrap().files.insert(id.into(), content.to_vec());
    }

    pub async fn say(&self, from: i64, text: &str) {
        self.message(from, json!({ "text": text })).await;
    }

    pub async fn press(&self, from: i64, data: &str) {
        let raw = json!({
            "id": self.next_id().to_string(), "chat_instance": "x", "data": data,
            "from": { "id": from, "is_bot": false, "first_name": "Sam" },
            "message": { "message_id": 5, "date": 0, "text": "x", "chat": { "id": from, "type": "private", "first_name": "Sam" } },
        });
        let query: CallbackQuery = serde_json::from_str(&raw.to_string()).expect("a valid callback");
        telegram::on_callback(self.app.clone(), query).await.unwrap();
    }

    pub fn mark(&self) -> usize {
        self.telegram.lock().unwrap().calls.len()
    }

    /// Texts sent to `chat` since `mark`.
    pub fn sent(&self, chat: i64, mark: usize) -> Vec<String> {
        self.telegram.lock().unwrap().calls[mark..]
            .iter()
            .filter(|(m, b)| m == "sendmessage" && b["chat_id"] == chat)
            .map(|(_, b)| b["text"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// Callback data of every button sent to `chat` since `mark`.
    pub fn buttons(&self, chat: i64, mark: usize) -> Vec<String> {
        self.telegram.lock().unwrap().calls[mark..]
            .iter()
            .filter(|(_, b)| b["chat_id"] == chat)
            .flat_map(|(_, b)| {
                b["reply_markup"]["inline_keyboard"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .flat_map(|row| row.as_array().cloned().unwrap_or_default())
            .filter_map(|button| button["callback_data"].as_str().map(str::to_string))
            .collect()
    }

    pub fn button(&self, chat: i64, mark: usize, prefix: &str) -> String {
        let buttons = self.buttons(chat, mark);
        buttons
            .iter()
            .find(|b| b.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` button in {buttons:?}; sent {:?}", self.sent(chat, mark)))
            .clone()
    }

    /// Waits until the chat queue has finished.
    pub async fn settle(&self) {
        for _ in 0..6000 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if self.app.workers.lock().await.is_empty() {
                return;
            }
        }
        panic!("the chat queue did not finish");
    }

    /// What the fake agent should do on its next chat turns.
    pub fn plan(&self, plan: Value) {
        std::fs::write(self.dir.path().join("plan.json"), plan.to_string()).unwrap();
    }

    /// Sends a message and has the agent make these tool calls. Returns their results.
    pub async fn chat(&self, from: i64, text: &str, calls: Value) -> Vec<Value> {
        self.plan(json!({ "calls": calls, "reply": "Alright." }));
        self.say(from, text).await;
        self.settle().await;
        let results = self.runs().last().expect("the agent ran")["results"]
            .as_array()
            .unwrap()
            .clone();
        for r in &results {
            assert_eq!(r["error"], false, "tool failed: {r}");
        }
        results.into_iter().map(|r| r["value"].clone()).collect()
    }

    pub fn runs(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("claude.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    pub async fn user(&self, telegram_id: i64) -> users::User {
        users::by_telegram_id(&self.app, telegram_id)
            .await
            .unwrap()
            .expect("known user")
    }

    pub fn calendar(&self, name: &str) -> String {
        self.google
            .lock()
            .unwrap()
            .calendars
            .iter()
            .find(|c| c.1 == name)
            .expect("calendar")
            .0
            .clone()
    }

    /// Completes the Google sign-in the way the browser would.
    pub async fn google_callback(&self, mark: usize) -> u16 {
        let url = self.telegram.lock().unwrap().calls[mark..]
            .iter()
            .find_map(|(_, b)| {
                b["reply_markup"]["inline_keyboard"][0][0]["url"]
                    .as_str()
                    .map(str::to_string)
            })
            .expect("a sign-in link");
        let state = url::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        let base = serve(taskobot::http::router(self.app.clone())).await;
        reqwest::get(format!("{base}/oauth/google/callback?code=abc&state={state}"))
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    /// Goes through the whole setup.
    pub async fn onboard(&self, who: i64, secret: &str) {
        self.say(who, "/start").await;
        let mark = self.mark();
        self.press(who, "lang:en").await;
        assert_eq!(self.google_callback(mark).await, 200);
        self.press(who, "cal:done").await;
        if self.user(who).await.step == "starter" {
            self.press(who, "starter:yes").await;
        }
        self.say(who, secret).await;
        assert!(self.user(who).await.ready(), "{:?}", self.sent(who, mark));
    }
}
