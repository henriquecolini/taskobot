pub mod config;
pub mod crypto;
pub mod db;
pub mod domain;
pub mod google;
pub mod i18n;
pub mod sync;
pub mod timeutil;

use std::sync::atomic::{AtomicI64, Ordering};

use anyhow::Result;
use sqlx::SqlitePool;
use teloxide::Bot;

/// Everything shared by the bot, the HTTP endpoints, the MCP server and the scheduler.
pub struct App {
    pub cfg: config::Config,
    pub db: SqlitePool,
    pub http: reqwest::Client,
    pub bot: Bot,
    /// Serializes Google token refreshes.
    pub refresh_lock: tokio::sync::Mutex<()>,
    /// Fixed time for tests; 0 means the real clock.
    clock: AtomicI64,
}

impl App {
    pub async fn new(cfg: config::Config) -> Result<App> {
        let db = db::open(&cfg.data_dir.join("taskobot.db")).await?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()?;
        let mut bot = Bot::new(&cfg.telegram_token);
        if let Some(url) = &cfg.telegram_api_url {
            bot = bot.set_api_url(url.parse()?);
        }
        Ok(App {
            cfg,
            db,
            http,
            bot,
            refresh_lock: Default::default(),
            clock: AtomicI64::new(0),
        })
    }

    /// Unix seconds.
    pub fn now(&self) -> i64 {
        match self.clock.load(Ordering::Relaxed) {
            0 => jiff::Timestamp::now().as_second(),
            fixed => fixed,
        }
    }

    pub fn set_clock(&self, ts: i64) {
        self.clock.store(ts, Ordering::Relaxed);
    }
}
