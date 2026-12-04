//! A small REST client for the parts of Google Calendar and Tasks the bot uses.

pub mod calendar;
pub mod oauth;
pub mod tasks;

use anyhow::{Result, anyhow};
use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::{App, domain::users::User};

#[derive(Debug, thiserror::Error)]
pub enum GoogleError {
    #[error("Google is not connected")]
    NotConnected,
    #[error("Google access was revoked")]
    Revoked,
    #[error("not found in Google")]
    NotFound,
    #[error("Google answered {status}: {message}")]
    Api { status: u16, message: String },
}

pub fn is_not_found(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<GoogleError>(), Some(GoogleError::NotFound))
}

#[derive(Clone, Copy)]
pub enum Service {
    Calendar,
    Tasks,
}

/// Calls Google on behalf of one user.
pub struct Google<'a> {
    pub app: &'a App,
    pub user: &'a User,
}

impl Google<'_> {
    /// `path` is a list of segments so that ids containing `/`, `#` or `@` are encoded.
    pub async fn call(
        &self,
        service: Service,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value> {
        let base = match service {
            Service::Calendar => &self.app.cfg.google_api_base,
            Service::Tasks => &self.app.cfg.google_tasks_base,
        };
        let mut url = url::Url::parse(base)?;
        {
            let mut segments = url.path_segments_mut().map_err(|_| anyhow!("bad Google base URL"))?;
            segments.pop_if_empty();
            match service {
                Service::Calendar => segments.extend(["calendar", "v3"]),
                Service::Tasks => segments.extend(["tasks", "v1"]),
            };
            segments.extend(path);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let token = oauth::access_token(self.app, self.user.id).await?;
        let mut request = self.app.http.request(method, url).bearer_auth(token);
        match body {
            Some(body) => request = request.json(body),
            // Google rejects a POST without a length.
            None => request = request.header("content-length", "0"),
        }
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(GoogleError::NotFound.into());
        }
        if !status.is_success() {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| text.chars().take(200).collect());
            return Err(GoogleError::Api {
                status: status.as_u16(),
                message,
            }
            .into());
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// Follows `nextPageToken` and returns all `items`.
    pub async fn list(&self, service: Service, path: &[&str], query: &[(&str, &str)]) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..50 {
            let mut q = query.to_vec();
            if let Some(p) = &page {
                q.push(("pageToken", p));
            }
            let mut response = self.call(service, Method::GET, path, &q, None).await?;
            if let Some(Value::Array(batch)) = response.get_mut("items").map(Value::take) {
                items.extend(batch);
            }
            page = response["nextPageToken"].as_str().map(str::to_string);
            if page.is_none() {
                break;
            }
        }
        Ok(items)
    }
}
