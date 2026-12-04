//! Server configuration, read once from the environment.

use std::{collections::HashSet, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Clone, Debug)]
pub struct Config {
    pub telegram_token: String,
    pub allowed_ids: HashSet<i64>,
    pub owner_id: Option<i64>,
    pub app_secret: String,
    pub public_url: String,
    pub google_client_id: String,
    pub google_client_secret: String,
    pub data_dir: PathBuf,
    pub http_addr: SocketAddr,
    pub mcp_addr: SocketAddr,
    pub default_timezone: String,
    pub claude_bin: String,
    pub whisper_bin: String,
    pub whisper_model: String,
    pub ffmpeg_bin: String,
    /// The Pushover application token. Without it there are no phone alarms.
    pub pushover_token: Option<String>,
    /// Overridden in tests.
    pub pushover_url: String,
    pub google_api_base: String,
    pub google_tasks_base: String,
    pub google_auth_url: String,
    pub google_token_url: String,
    pub telegram_api_url: Option<String>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn required(name: &str) -> Result<String> {
    var(name).with_context(|| format!("{name} is not set"))
}

pub fn parse_ids(raw: &str) -> Result<HashSet<i64>> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().with_context(|| format!("`{s}` is not a Telegram user ID")))
        .collect()
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let app_secret = required("APP_SECRET")?;
        if app_secret.len() < 32 {
            bail!("APP_SECRET must be at least 32 characters (`openssl rand -hex 32`)");
        }
        let allowed_ids = parse_ids(&var("ALLOWED_TELEGRAM_IDS").unwrap_or_default())?;
        let owner_id = var("OWNER_TELEGRAM_ID")
            .map(|v| v.trim().parse::<i64>().context("OWNER_TELEGRAM_ID is not a number"))
            .transpose()?;
        Ok(Self {
            telegram_token: required("TELEGRAM_BOT_TOKEN")?,
            allowed_ids,
            owner_id,
            app_secret,
            public_url: required("PUBLIC_URL")?.trim_end_matches('/').to_string(),
            google_client_id: required("GOOGLE_CLIENT_ID")?,
            google_client_secret: required("GOOGLE_CLIENT_SECRET")?,
            data_dir: var("DATA_DIR").unwrap_or_else(|| "./data".into()).into(),
            http_addr: var("HTTP_ADDR").unwrap_or_else(|| "0.0.0.0:8080".into()).parse()?,
            mcp_addr: var("MCP_ADDR").unwrap_or_else(|| "127.0.0.1:8181".into()).parse()?,
            default_timezone: var("DEFAULT_TIMEZONE").unwrap_or_else(|| "UTC".into()),
            claude_bin: var("CLAUDE_BIN").unwrap_or_else(|| "claude".into()),
            whisper_bin: var("WHISPER_BIN").unwrap_or_else(|| "whisper-cli".into()),
            whisper_model: var("WHISPER_MODEL").unwrap_or_else(|| "small".into()),
            ffmpeg_bin: var("FFMPEG_BIN").unwrap_or_else(|| "ffmpeg".into()),
            pushover_token: var("PUSHOVER_TOKEN").map(|v| v.trim().to_string()),
            pushover_url: "https://api.pushover.net".into(),
            google_api_base: "https://www.googleapis.com".into(),
            google_tasks_base: "https://tasks.googleapis.com".into(),
            google_auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            google_token_url: "https://oauth2.googleapis.com/token".into(),
            telegram_api_url: var("TELEGRAM_API_URL"),
        })
    }

    pub fn user_dir(&self, user_id: i64) -> PathBuf {
        self.data_dir.join("users").join(user_id.to_string())
    }
}
