use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::refresh_tokens;
use crate::config::{load_tokens, save_tokens, DiscordConfig, TokenStore};
use crate::presence::ActivityPayload;
use crate::util::now_secs;

const HEADLESS_CREATE_URL: &str = "https://discord.com/api/v10/users/@me/headless-sessions";
const HEADLESS_DELETE_URL: &str = "https://discord.com/api/v10/users/@me/headless-sessions/delete";

/// Official Discord Headless Sessions transport.
///
/// Works even when Discord Desktop & Mobile are completely switched off, and
/// uses zero idle WebSocket traffic or background heartbeats (refreshes only
/// every `headless_refresh_secs` while actively reading).
pub struct HeadlessTransport {
    cfg: DiscordConfig,
    token_path: PathBuf,
    tokens: TokenStore,
    session_token: Option<String>,
    http: reqwest::Client,
}

#[derive(Serialize)]
struct HeadlessCreateRequest<'a> {
    activities: [&'a ActivityPayload; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
}

#[derive(Deserialize)]
struct HeadlessCreateResponse {
    token: String,
}

impl HeadlessTransport {
    pub fn new(cfg: DiscordConfig, token_path: PathBuf) -> Result<Self> {
        let tokens = load_tokens(&token_path)?
            .with_context(|| {
                format!(
                    "no Discord OAuth2 tokens found at {} — run `mihon-rpc auth` first",
                    token_path.display()
                )
            })?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent("mihon-rpc/0.1")
            .build()?;
        Ok(Self {
            cfg,
            token_path,
            tokens,
            session_token: None,
            http,
        })
    }

    async fn ensure_fresh_token(&mut self) -> Result<()> {
        if self.tokens.is_expiring_soon(now_secs()) {
            let refreshed = refresh_tokens(&self.cfg, &self.tokens).await?;
            save_tokens(&self.token_path, &refreshed)?;
            self.tokens = refreshed;
        }
        Ok(())
    }

    async fn force_refresh_token(&mut self) -> Result<()> {
        let refreshed = refresh_tokens(&self.cfg, &self.tokens).await?;
        save_tokens(&self.token_path, &refreshed)?;
        self.tokens = refreshed;
        Ok(())
    }

    pub async fn set_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        self.ensure_fresh_token().await?;
        match self.send_activity(activity).await {
            Ok(()) => Ok(()),
            Err(err) if err.to_string().contains("401") => {
                // Token may have been revoked/rotated server-side; try one refresh.
                self.force_refresh_token().await?;
                self.send_activity(activity).await
            }
            Err(err) => Err(err),
        }
    }

    async fn send_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        let body = HeadlessCreateRequest {
            activities: [activity],
            token: self.session_token.as_deref(),
        };
        let resp = self
            .http
            .post(HEADLESS_CREATE_URL)
            .bearer_auth(&self.tokens.access_token)
            .json(&body)
            .send()
            .await
            .context("failed to reach Discord Headless Sessions API")?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("Discord Headless Sessions error ({status}): {text}");
        }
        let parsed: HeadlessCreateResponse = serde_json::from_str(&text)
            .context("unexpected JSON from Discord Headless Sessions API")?;
        self.session_token = Some(parsed.token);
        Ok(())
    }

    pub async fn clear_activity(&mut self) -> Result<()> {
        let Some(sess_tok) = self.session_token.take() else {
            return Ok(());
        };
        let _ = self.ensure_fresh_token().await;
        let resp = self
            .http
            .post(HEADLESS_DELETE_URL)
            .bearer_auth(&self.tokens.access_token)
            .json(&json!({ "token": sess_tok }))
            .send()
            .await
            .context("failed to clear Discord headless session")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Discord Headless Sessions delete error ({status}): {text}");
        }
        Ok(())
    }
}
