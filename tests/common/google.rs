//! An in-memory Google Calendar, Tasks and token endpoint.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Google {
    /// `(id, summary, access role, primary)`
    pub calendars: Vec<(String, String, String, bool)>,
    /// Description, colour and personal name of a calendar.
    pub looks: HashMap<String, Value>,
    pub events: HashMap<String, Vec<Value>>,
    pub tasklists: Vec<(String, String)>,
    pub tasks: HashMap<String, Vec<Value>>,
    next: u64,
}

pub type Shared = Arc<Mutex<Google>>;

impl Google {
    pub fn id(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{}", self.next)
    }

    pub fn live_events(&self, calendar: &str) -> Vec<Value> {
        self.events
            .get(calendar)
            .into_iter()
            .flatten()
            .filter(|e| e["status"] != "cancelled")
            .cloned()
            .collect()
    }

    pub fn all_live_events(&self) -> Vec<Value> {
        self.events.keys().flat_map(|c| self.live_events(c)).collect()
    }

    pub fn all_tasks(&self) -> Vec<Value> {
        self.tasks.values().flatten().cloned().collect()
    }

    /// An event added by the user in Google Calendar itself.
    pub fn external_event(&mut self, calendar: &str, summary: &str, start: &str, end: &str) -> String {
        let id = self.id("ext");
        let event = json!({ "id": id, "summary": summary, "status": "confirmed", "etag": self.id("e"),
            "start": { "dateTime": start }, "end": { "dateTime": end } });
        self.events.entry(calendar.into()).or_default().push(event);
        id
    }
}

fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (key, value) in patch {
                if value.is_null() {
                    target.remove(key);
                } else {
                    merge(target.entry(key.clone()).or_insert(Value::Null), value);
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

fn strip_nulls(value: &Value) -> Value {
    let mut clean = json!({});
    merge(&mut clean, value);
    clean
}

fn instant(v: &Value) -> i64 {
    if let Some(d) = v["date"].as_str() {
        return format!("{d}T00:00:00Z").parse::<jiff::Timestamp>().unwrap().as_second();
    }
    v["dateTime"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": { "message": "Not Found" } })),
    )
        .into_response()
}

async fn handle(State(state): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let url = url::Url::parse(&format!("http://fake{uri}")).unwrap();
    let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let path: Vec<String> = url
        .path_segments()
        .unwrap()
        .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned())
        .collect();
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut g = state.lock().unwrap();
    let ok = |v: Value| Json(v).into_response();

    match (method.as_str(), path.as_slice()) {
        ("POST", ["token"]) => ok(
            json!({ "access_token": "access", "refresh_token": "refresh", "expires_in": 3600,
            "scope": "https://www.googleapis.com/auth/calendar https://www.googleapis.com/auth/tasks" }),
        ),
        ("GET", ["calendar", "v3", "users", "me", "settings", "timezone"]) => {
            ok(json!({ "value": "America/Sao_Paulo" }))
        }
        ("GET", ["calendar", "v3", "users", "me", "calendarList"]) => {
            let items: Vec<Value> = g
                .calendars
                .iter()
                .map(|(id, summary, role, primary)| {
                    let mut entry = json!({ "id": id, "summary": summary, "accessRole": role, "primary": primary });
                    if let Some(look) = g.looks.get(id) {
                        merge(&mut entry, look);
                    }
                    entry
                })
                .collect();
            ok(json!({ "items": items }))
        }
        ("POST", ["calendar", "v3", "calendars"]) => {
            let id = format!("{}@group", g.id("cal"));
            g.calendars.push((
                id.clone(),
                body["summary"].as_str().unwrap().into(),
                "owner".into(),
                false,
            ));
            ok(json!({ "id": id }))
        }
        (verb, ["calendar", "v3", "users", "me", "calendarList", id]) => {
            let Some(i) = g.calendars.iter().position(|c| c.0 == *id) else {
                return not_found();
            };
            match verb {
                "PATCH" => {
                    let look = g.looks.entry(id.to_string()).or_insert_with(|| json!({}));
                    merge(look, &body);
                }
                "DELETE" => {
                    g.calendars.remove(i);
                    return StatusCode::NO_CONTENT.into_response();
                }
                _ => {}
            }
            let (id, summary, role, primary) = g.calendars[i].clone();
            let mut entry = json!({ "id": id, "summary": summary, "accessRole": role, "primary": primary,
                "backgroundColor": "#9fc6e7" });
            if let Some(look) = g.looks.get(&id) {
                merge(&mut entry, look);
            }
            ok(entry)
        }
        (verb, ["calendar", "v3", "calendars", id]) => {
            let Some(i) = g.calendars.iter().position(|c| c.0 == *id) else {
                return not_found();
            };
            assert_eq!(g.calendars[i].2, "owner", "only owners change or delete a calendar");
            match verb {
                "PATCH" => {
                    if let Some(summary) = body["summary"].as_str() {
                        g.calendars[i].1 = summary.into();
                    }
                    if !body["description"].is_null() {
                        let look = g.looks.entry(id.to_string()).or_insert_with(|| json!({}));
                        look["description"] = body["description"].clone();
                    }
                    ok(json!({ "id": id }))
                }
                "DELETE" => {
                    g.calendars.remove(i);
                    g.events.remove(*id);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => not_found(),
            }
        }
        (verb, ["tasks", "v1", "users", "@me", "lists", id]) => {
            let id = if *id == "@default" { "default" } else { id };
            let Some(i) = g.tasklists.iter().position(|l| l.0 == id) else {
                return not_found();
            };
            match verb {
                "GET" => ok(json!({ "id": id })),
                "PATCH" => {
                    g.tasklists[i].1 = body["title"].as_str().unwrap().into();
                    ok(json!({ "id": id }))
                }
                "DELETE" => {
                    g.tasklists.remove(i);
                    g.tasks.remove(id);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => not_found(),
            }
        }
        ("GET", ["calendar", "v3", "calendars", calendar, "events"]) => {
            let min = instant(&json!({ "dateTime": query["timeMin"] }));
            let max = instant(&json!({ "dateTime": query["timeMax"] }));
            let words = query.get("q").map(|q| q.to_lowercase());
            let mut items: Vec<Value> = g
                .live_events(calendar)
                .into_iter()
                .filter(|e| instant(&e["end"]) > min && instant(&e["start"]) < max)
                .filter(|e| {
                    words
                        .as_ref()
                        .is_none_or(|w| e["summary"].as_str().unwrap_or("").to_lowercase().contains(w))
                })
                .collect();
            items.sort_by_key(|e| instant(&e["start"]));
            ok(json!({ "items": items }))
        }
        ("POST", ["calendar", "v3", "calendars", calendar, "events"]) => {
            assert_eq!(query.get("sendUpdates").map(String::as_str), Some("none"));
            let mut event = strip_nulls(&body);
            event["id"] = json!(g.id("ev"));
            event["etag"] = json!(g.id("e"));
            g.events.entry(calendar.to_string()).or_default().push(event.clone());
            ok(event)
        }
        ("POST", ["calendar", "v3", "calendars", from, "events", id, "move"]) => {
            let to = query["destination"].clone();
            let Some(i) = g.events.get(*from).and_then(|l| l.iter().position(|e| e["id"] == *id)) else {
                return not_found();
            };
            let mut event = g.events.get_mut(*from).unwrap().remove(i);
            event["etag"] = json!(g.id("e"));
            g.events.entry(to).or_default().push(event.clone());
            ok(event)
        }
        (verb, ["calendar", "v3", "calendars", calendar, "events", id]) => {
            let etag = g.id("e");
            let Some(event) = g
                .events
                .get_mut(*calendar)
                .and_then(|l| l.iter_mut().find(|e| e["id"] == *id))
            else {
                return not_found();
            };
            match verb {
                "GET" => ok(event.clone()),
                "PATCH" => {
                    merge(event, &body);
                    event["etag"] = json!(etag);
                    ok(event.clone())
                }
                "DELETE" => {
                    event["status"] = json!("cancelled");
                    event["etag"] = json!(etag);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => not_found(),
            }
        }
        ("GET", ["tasks", "v1", "users", "@me", "lists"]) => ok(json!({ "items": g.tasklists.iter()
            .map(|(id, title)| json!({ "id": id, "title": title })).collect::<Vec<_>>() })),
        ("POST", ["tasks", "v1", "users", "@me", "lists"]) => {
            let id = g.id("list");
            g.tasklists.push((id.clone(), body["title"].as_str().unwrap().into()));
            ok(json!({ "id": id }))
        }
        ("GET", ["tasks", "v1", "lists", list, "tasks"]) => {
            let all = query.get("showCompleted").map(String::as_str) == Some("true");
            let items: Vec<Value> = g
                .tasks
                .get(*list)
                .into_iter()
                .flatten()
                .filter(|t| all || t["status"] != "completed")
                .cloned()
                .collect();
            ok(json!({ "items": items }))
        }
        ("POST", ["tasks", "v1", "lists", list, "tasks"]) => {
            let mut task = strip_nulls(&body);
            task["id"] = json!(g.id("task"));
            task["updated"] = json!(g.id("u"));
            if task["status"].is_null() {
                task["status"] = json!("needsAction");
            }
            g.tasks.entry(list.to_string()).or_default().push(task.clone());
            ok(task)
        }
        (verb, ["tasks", "v1", "lists", list, "tasks", id]) => {
            let updated = g.id("u");
            let Some(tasks) = g.tasks.get_mut(*list) else {
                return not_found();
            };
            let Some(i) = tasks.iter().position(|t| t["id"] == *id) else {
                return not_found();
            };
            match verb {
                "GET" => ok(tasks[i].clone()),
                "PATCH" => {
                    merge(&mut tasks[i], &body);
                    tasks[i]["updated"] = json!(updated);
                    ok(tasks[i].clone())
                }
                "DELETE" => {
                    tasks.remove(i);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => not_found(),
            }
        }
        _ => {
            eprintln!("fake Google: unhandled {method} {uri}");
            not_found()
        }
    }
}

pub fn router(state: Shared) -> Router {
    Router::new().fallback(handle).with_state(state)
}
