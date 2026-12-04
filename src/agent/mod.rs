//! Runs `claude -p` for one request, with a clean environment and only the tools it needs.

pub mod chat;

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::Context;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

use crate::{
    App,
    domain::{credentials, users::User},
};

const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("no Claude credential")]
    NoCredential,
    #[error("Claude rejected the credential: {0}")]
    Auth(String),
    #[error("Claude usage limit: {0}")]
    Limit(String),
    #[error("{0}")]
    Other(String),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure::Other(format!("{e:#}"))
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Other(e.to_string())
    }
}

pub enum Session<'a> {
    /// Nothing is kept.
    None,
    New(&'a str),
    Resume(&'a str),
}

pub struct Request<'a> {
    pub prompt: &'a str,
    pub system: &'a str,
    /// The only folder the agent can read.
    pub dir: &'a Path,
    pub model: &'a str,
    /// Bearer token for the bot's MCP server; without it the agent gets no tools at all.
    pub mcp_token: Option<&'a str>,
    pub session: Session<'a>,
}

pub fn is_subscription_token(secret: &str) -> bool {
    secret.starts_with("sk-ant-oat")
}

pub fn is_api_key(secret: &str) -> bool {
    secret.starts_with("sk-ant-api")
}

/// Only the server owner may use a subscription: Anthropic does not allow routing other people's.
pub fn may_use(app: &App, user: &User, secret: &str) -> bool {
    is_api_key(secret) || (is_subscription_token(secret) && app.cfg.owner_id == Some(user.telegram_id))
}

pub async fn run(app: &App, user: &User, request: Request<'_>) -> Result<String, Failure> {
    let secret = credentials::get(app, user.id, credentials::CLAUDE)
        .await?
        .ok_or(Failure::NoCredential)?;
    let secret = String::from_utf8(secret).map_err(|_| Failure::NoCredential)?;
    if !may_use(app, user, &secret) {
        return Err(Failure::NoCredential);
    }
    run_with(app, user, &secret, request).await
}

/// Like `run`, with a credential that is not stored yet (used to verify a pasted one).
pub async fn run_with(app: &App, user: &User, secret: &str, request: Request<'_>) -> Result<String, Failure> {
    let base = std::path::absolute(app.cfg.user_dir(user.id))?;
    let home = base.join("home");
    let config = base.join("claude");
    for dir in [&home, &config, &request.dir.to_path_buf()] {
        tokio::fs::create_dir_all(dir).await?;
    }

    let mut command = Command::new(&app.cfg.claude_bin);
    command
        .args(["-p", "--output-format", "stream-json", "--verbose"])
        .args([
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--permission-mode",
            "dontAsk",
        ])
        .arg("--restricted")
        .args(["--system-prompt", request.system])
        .args(["--model", request.model]);

    // Written outside the readable folder.
    let mcp_file = config.join(format!("mcp-{}.json", crate::crypto::token()));
    match request.mcp_token {
        Some(token) => {
            let url = format!("http://{}/mcp", app.cfg.mcp_addr);
            let servers = json!({ "mcpServers": { "taskobot": {
                "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {token}") },
            } } });
            write_private(&mcp_file, &servers.to_string()).await?;
            command.arg("--mcp-config").arg(&mcp_file).args([
                "--tools",
                "Read,WebSearch",
                "--allowedTools",
                "WebSearch,mcp__taskobot",
            ]);
        }
        None => {
            command.args(["--tools", ""]);
        }
    }
    match request.session {
        Session::None => command.arg("--no-session-persistence"),
        Session::New(id) => command.args(["--session-id", id]),
        Session::Resume(id) => command.args(["--resume", id]),
    };

    // None of the server's secrets reach the agent.
    command.env_clear();
    for name in [
        "PATH",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
    ] {
        if let Ok(value) = std::env::var(name) {
            command.env(name, value);
        }
    }
    command
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("LANG", "C.UTF-8")
        .env("TZ", &user.timezone)
        .env("DISABLE_AUTOUPDATER", "1")
        .env("DISABLE_TELEMETRY", "1")
        .env("MCP_TIMEOUT", "30000")
        .env(
            if is_subscription_token(secret) {
                "CLAUDE_CODE_OAUTH_TOKEN"
            } else {
                "ANTHROPIC_API_KEY"
            },
            secret,
        )
        .current_dir(request.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = async {
        let mut child = command
            .spawn()
            .with_context(|| format!("cannot start `{}`", app.cfg.claude_bin))?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        stdin.write_all(request.prompt.as_bytes()).await?;
        drop(stdin);
        anyhow::Ok(child.wait_with_output().await?)
    };
    let output = tokio::time::timeout(TIMEOUT, output).await;
    if request.mcp_token.is_some() {
        let _ = tokio::fs::remove_file(&mcp_file).await;
    }
    let output = output.map_err(|_| Failure::Other("Claude took too long".into()))??;
    parse(
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

async fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await
}

/// Reads the final `result` line of the stream.
pub fn parse(stdout: &str, stderr: &str) -> Result<String, Failure> {
    let result = stdout
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "result");
    let Some(result) = result else {
        let detail: String = stderr.trim().chars().take(300).collect();
        return Err(classify(
            0,
            if detail.is_empty() {
                "Claude produced no result"
            } else {
                &detail
            },
        ));
    };
    let text = result["result"].as_str().unwrap_or_default().to_string();
    if result["is_error"] == true || result["subtype"] != "success" {
        let status = result["api_error_status"].as_u64().unwrap_or(0);
        let detail = if text.is_empty() {
            result["subtype"].as_str().unwrap_or("error").to_string()
        } else {
            text
        };
        return Err(classify(status, &detail));
    }
    Ok(text)
}

fn classify(status: u64, detail: &str) -> Failure {
    let lower = detail.to_lowercase();
    let detail: String = detail.chars().take(300).collect();
    if matches!(status, 401 | 403) || lower.contains("failed to authenticate") || lower.contains("/login") {
        Failure::Auth(detail)
    } else if status == 429 || lower.contains("usage limit") || lower.contains("hit your limit") {
        Failure::Limit(detail)
    } else {
        Failure::Other(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_final_result() {
        let ok = "{\"type\":\"system\"}\n{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Hi\"}\n";
        assert_eq!(parse(ok, "").unwrap(), "Hi");
    }

    #[test]
    fn classifies_failures() {
        // As printed by the CLI for a bad token.
        let auth = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Failed to authenticate. API Error: 401 OAuth access token is invalid."}"#;
        assert!(matches!(parse(auth, ""), Err(Failure::Auth(_))));
        let limit = r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your limit · resets 5pm"}"#;
        assert!(matches!(parse(limit, ""), Err(Failure::Limit(_))));
        assert!(matches!(parse("", "boom"), Err(Failure::Other(m)) if m == "boom"));
    }
}
