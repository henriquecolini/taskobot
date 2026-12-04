//! A fake Pushover that records what would have rung.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{Json, Router, body::Bytes, extract::State, http::StatusCode, http::Uri};
use serde_json::{Value, json};

pub const KEY: &str = "u1234567890abcdefghijklmnopqrs";

#[derive(Default)]
pub struct Pushover {
    /// The form of every emergency message sent.
    pub rings: Vec<HashMap<String, String>>,
    /// Receipts that were cancelled.
    pub cancelled: Vec<String>,
    /// Refuse to ring.
    pub failing: bool,
}

pub type Shared = Arc<Mutex<Pushover>>;

async fn api(State(state): State<Shared>, uri: Uri, body: Bytes) -> (StatusCode, Json<Value>) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let refused = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "status": 0, "errors": ["user key is invalid"] })),
        )
    };
    let mut state = state.lock().unwrap();
    let ok = |extra: Value| (StatusCode::OK, Json(extra));
    match uri.path() {
        "/1/users/validate.json" if form["user"] == KEY => ok(json!({ "status": 1 })),
        "/1/messages.json" if form["user"] == KEY && !state.failing => {
            state.rings.push(form);
            ok(json!({ "status": 1, "receipt": format!("receipt{}", state.rings.len()) }))
        }
        path => match path
            .strip_prefix("/1/receipts/")
            .and_then(|p| p.strip_suffix("/cancel.json"))
        {
            Some(receipt) => {
                state.cancelled.push(receipt.into());
                ok(json!({ "status": 1 }))
            }
            None => refused(),
        },
    }
}

pub fn router(state: Shared) -> Router {
    Router::new().fallback(api).with_state(state)
}
