use anyhow::{Context, Result};
use jiff::civil::Date;
use reqwest::Method;
use serde::Serialize;
use serde_json::{Value, json};

use super::{Google, GoogleError, Service::Tasks};

#[derive(Clone, Debug, Serialize)]
pub struct Task {
    pub list_id: String,
    pub id: String,
    pub title: String,
    pub notes: String,
    /// Google keeps only the date; times of day live in the bot's database.
    pub due: Option<Date>,
    pub done: bool,
    #[serde(skip)]
    pub updated: String,
}

impl Task {
    pub fn parse(list_id: &str, v: &Value) -> Option<Task> {
        if v["deleted"] == true {
            return None;
        }
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Some(Task {
            list_id: list_id.to_string(),
            id: v["id"].as_str()?.to_string(),
            title: text("title"),
            notes: text("notes"),
            due: v["due"].as_str().and_then(|d| d.get(..10)).and_then(|d| d.parse().ok()),
            done: v["status"] == "completed",
            updated: text("updated"),
        })
    }
}

pub fn due_json(due: Option<Date>) -> Value {
    match due {
        Some(d) => json!(format!("{d}T00:00:00.000Z")),
        None => Value::Null,
    }
}

impl Google<'_> {
    /// `(id, title)` of every task list.
    pub async fn tasklists(&self) -> Result<Vec<(String, String)>> {
        let items = self
            .list(Tasks, &["users", "@me", "lists"], &[("maxResults", "100")])
            .await?;
        Ok(items
            .iter()
            .filter_map(|v| Some((v["id"].as_str()?.into(), v["title"].as_str().unwrap_or("?").into())))
            .collect())
    }

    /// The list Google Tasks puts things in when none is chosen.
    pub async fn default_tasklist(&self) -> Result<String> {
        let path = ["users", "@me", "lists", "@default"];
        let v = self.call(Tasks, Method::GET, &path, &[], None).await?;
        v["id"]
            .as_str()
            .map(str::to_string)
            .context("Google sent no task list id")
    }

    pub async fn rename_tasklist(&self, list: &str, name: &str) -> Result<()> {
        let body = json!({ "title": name });
        let path = ["users", "@me", "lists", list];
        self.call(Tasks, Method::PATCH, &path, &[], Some(&body)).await?;
        Ok(())
    }

    pub async fn delete_tasklist(&self, list: &str) -> Result<()> {
        let path = ["users", "@me", "lists", list];
        self.call(Tasks, Method::DELETE, &path, &[], None).await?;
        Ok(())
    }

    pub async fn create_tasklist(&self, name: &str) -> Result<String> {
        let v = self
            .call(
                Tasks,
                Method::POST,
                &["users", "@me", "lists"],
                &[],
                Some(&json!({ "title": name })),
            )
            .await?;
        v["id"]
            .as_str()
            .map(str::to_string)
            .context("Google sent no task list id")
    }

    pub async fn tasks(&self, list: &str, include_done: bool) -> Result<Vec<Task>> {
        let done = if include_done { "true" } else { "false" };
        let items = self
            .list(
                Tasks,
                &["lists", list, "tasks"],
                &[("maxResults", "100"), ("showCompleted", done), ("showHidden", done)],
            )
            .await?;
        Ok(items.iter().filter_map(|v| Task::parse(list, v)).collect())
    }

    pub async fn task(&self, list: &str, id: &str) -> Result<Task> {
        let v = self
            .call(Tasks, Method::GET, &["lists", list, "tasks", id], &[], None)
            .await?;
        Task::parse(list, &v).ok_or_else(|| GoogleError::NotFound.into())
    }

    pub async fn insert_task(&self, list: &str, body: &Value) -> Result<Task> {
        let v = self
            .call(Tasks, Method::POST, &["lists", list, "tasks"], &[], Some(body))
            .await?;
        Task::parse(list, &v).context("Google sent an unreadable task")
    }

    pub async fn patch_task(&self, list: &str, id: &str, body: &Value) -> Result<Task> {
        let v = self
            .call(Tasks, Method::PATCH, &["lists", list, "tasks", id], &[], Some(body))
            .await?;
        Task::parse(list, &v).context("Google sent an unreadable task")
    }

    pub async fn delete_task(&self, list: &str, id: &str) -> Result<()> {
        self.call(Tasks, Method::DELETE, &["lists", list, "tasks", id], &[], None)
            .await?;
        Ok(())
    }
}
