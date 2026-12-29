use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

use crate::auth::refresh_tokens;
use crate::config::{load_tokens, save_tokens, DiscordConfig, TokenStore};
use crate::presence::ActivityPayload;
use crate::util::{now_secs, BoundedCache};

const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

enum GatewayCmd {
    Set(ActivityPayload),
    Clear,
    Shutdown,
}

/// Optional Discord Gateway WebSocket transport using `sdk.social_layer_presence` OAuth2 token.
///
/// Works even when Discord Desktop & Mobile are switched off. Uses a single background task
/// on the shared single-threaded Tokio runtime to keep memory usage tiny.
pub struct GatewayTransport {
    tx: mpsc::Sender<GatewayCmd>,
    status_rx: watch::Receiver<String>,
}

#[derive(Deserialize)]
struct ExternalAssetEntry {
    external_asset_path: Option<String>,
}

impl GatewayTransport {
    pub fn start(cfg: DiscordConfig, token_path: PathBuf) -> Result<Self> {
        let tokens = load_tokens(&token_path)?.with_context(|| {
            format!(
                "no Discord OAuth2 tokens found at {} — run `mihon-rpc auth` first",
                token_path.display()
            )
        })?;
        let (tx, rx) = mpsc::channel(8);
        let (status_tx, status_rx) = watch::channel("connecting".to_string());

        tokio::spawn(run_gateway_loop(cfg, token_path, tokens, rx, status_tx));
        Ok(Self { tx, status_rx })
    }

    pub fn state_label(&self) -> String {
        self.status_rx.borrow().clone()
    }

    pub async fn set_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        self.tx
            .send(GatewayCmd::Set(activity.clone()))
            .await
            .map_err(|_| anyhow::anyhow!("gateway task stopped"))
    }

    pub async fn clear_activity(&mut self) -> Result<()> {
        let _ = self.tx.send(GatewayCmd::Clear).await;
        Ok(())
    }

    pub async fn shutdown(&mut self) {
        let _ = self.tx.send(GatewayCmd::Shutdown).await;
    }
}

async fn run_gateway_loop(
    cfg: DiscordConfig,
    token_path: PathBuf,
    mut tokens: TokenStore,
    mut rx: mpsc::Receiver<GatewayCmd>,
    status_tx: watch::Sender<String>,
) {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("mihon-rpc/0.1")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut asset_cache: BoundedCache<String, String> = BoundedCache::new(128);
    let mut current: Option<ActivityPayload> = None;
    let mut backoff_secs = 2u64;

    loop {
        if tokens.is_expiring_soon(now_secs()) {
            match refresh_tokens(&cfg, &tokens).await {
                Ok(new_tok) => {
                    let _ = save_tokens(&token_path, &new_tok);
                    tokens = new_tok;
                }
                Err(err) => {
                    eprintln!("[gateway] token refresh failed: {err}");
                    let _ = status_tx.send("auth-error".to_string());
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            }
        }

        let _ = status_tx.send("connecting".to_string());
        match connect_once(
            &cfg,
            &tokens,
            &http,
            &mut asset_cache,
            &mut current,
            &mut rx,
            &status_tx,
        )
        .await
        {
            Ok(true) => {
                let _ = status_tx.send("stopped".to_string());
                return;
            }
            Ok(false) => {
                backoff_secs = 2;
            }
            Err(err) => {
                eprintln!("[gateway] disconnected: {err}");
                if err.to_string().contains("4004") {
                    if let Ok(new_tok) = refresh_tokens(&cfg, &tokens).await {
                        let _ = save_tokens(&token_path, &new_tok);
                        tokens = new_tok;
                    }
                }
                let _ = status_tx.send("reconnecting".to_string());
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    cmd = rx.recv() => {
                        match cmd {
                            Some(GatewayCmd::Set(a)) => current = Some(a),
                            Some(GatewayCmd::Clear) => current = None,
                            Some(GatewayCmd::Shutdown) | None => return,
                        }
                    }
                }
                backoff_secs = (backoff_secs * 2).min(60);
            }
        }
    }
}

async fn connect_once(
    cfg: &DiscordConfig,
    tokens: &TokenStore,
    http: &reqwest::Client,
    asset_cache: &mut BoundedCache<String, String>,
    current: &mut Option<ActivityPayload>,
    rx: &mut mpsc::Receiver<GatewayCmd>,
    status_tx: &watch::Sender<String>,
) -> Result<bool> {
    let (ws, _) = connect_async(GATEWAY_URL)
        .await
        .context("failed to connect to Discord Gateway WebSocket")?;
    let (mut write, mut read) = ws.split();

    let hello = tokio::time::timeout(Duration::from_secs(15), read.next())
        .await
        .context("timed out waiting for Gateway HELLO")?
        .context("Gateway closed before HELLO")??;
    let hello_json: Value = serde_json::from_str(hello.to_text()?)?;
    let hb_ms = hello_json["d"]["heartbeat_interval"]
        .as_u64()
        .unwrap_or(41_250);

    let identify = json!({
        "op": 2,
        "d": {
            "token": tokens.access_token,
            "intents": 0,
            "properties": {
                "os": std::env::consts::OS,
                "browser": "mihon-rpc",
                "device": "mihon-rpc"
            },
            "presence": {
                "status": cfg.gateway_status,
                "afk": false,
                "activities": []
            }
        }
    });
    write.send(Message::Text(identify.to_string().into())).await?;

    let mut hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
    hb_interval.tick().await; // consume immediate first tick
    let mut seq: Option<u64> = None;
    let mut ready = false;

    loop {
        tokio::select! {
            _ = hb_interval.tick() => {
                let hb = json!({ "op": 1, "d": seq });
                write.send(Message::Text(hb.to_string().into())).await?;
            }
            cmd = rx.recv() => {
                match cmd {
                    Some(GatewayCmd::Set(activity)) => {
                        *current = Some(activity.clone());
                        if ready {
                            let resolved = resolve_activity_assets(cfg, tokens, http, asset_cache, activity).await;
                            send_presence(&mut write, &cfg.gateway_status, Some(&resolved)).await?;
                        }
                    }
                    Some(GatewayCmd::Clear) => {
                        *current = None;
                        if ready {
                            send_presence(&mut write, &cfg.gateway_status, None).await?;
                        }
                    }
                    Some(GatewayCmd::Shutdown) | None => {
                        if ready {
                            let _ = send_presence(&mut write, &cfg.gateway_status, None).await;
                        }
                        let _ = write.close().await;
                        return Ok(true);
                    }
                }
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(txt))) => {
                        let val: Value = match serde_json::from_str(&txt) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Some(s) = val["s"].as_u64() {
                            seq = Some(s);
                        }
                        let op = val["op"].as_u64().unwrap_or(0);
                        match op {
                            0 if val["t"].as_str() == Some("READY") => {
                                ready = true;
                                let _ = status_tx.send("connected".to_string());
                                if let Some(act) = current.clone() {
                                    let resolved = resolve_activity_assets(cfg, tokens, http, asset_cache, act).await;
                                    send_presence(&mut write, &cfg.gateway_status, Some(&resolved)).await?;
                                }
                            }
                            7 | 9 => {
                                return Ok(false);
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        if let Some(f) = frame {
                            bail!("Gateway close code {:?}: {}", f.code, f.reason);
                        }
                        return Ok(false);
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(e.into()),
                    None => return Ok(false),
                }
            }
        }
    }
}

async fn send_presence(
    write: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Message,
    >,
    status: &str,
    activity: Option<&ActivityPayload>,
) -> Result<()> {
    let activities = match activity {
        Some(a) => vec![serde_json::to_value(a)?],
        None => vec![],
    };
    let payload = json!({
        "op": 3,
        "d": {
            "since": Value::Null,
            "activities": activities,
            "status": status,
            "afk": false
        }
    });
    write.send(Message::Text(payload.to_string().into())).await?;
    Ok(())
}

async fn resolve_activity_assets(
    cfg: &DiscordConfig,
    tokens: &TokenStore,
    http: &reqwest::Client,
    cache: &mut BoundedCache<String, String>,
    mut activity: ActivityPayload,
) -> ActivityPayload {
    if let Some(assets) = activity.assets.as_mut() {
        if let Some(img) = assets.large_image.clone() {
            if img.starts_with("http") {
                assets.large_image = resolve_external_asset(cfg, tokens, http, cache, &img).await;
            }
        }
        if let Some(img) = assets.small_image.clone() {
            if img.starts_with("http") {
                assets.small_image = resolve_external_asset(cfg, tokens, http, cache, &img).await;
            }
        }
    }
    activity
}

async fn resolve_external_asset(
    cfg: &DiscordConfig,
    tokens: &TokenStore,
    http: &reqwest::Client,
    cache: &mut BoundedCache<String, String>,
    url: &str,
) -> Option<String> {
    if let Some(hit) = cache.get(&url.to_string()) {
        return Some(hit);
    }
    let endpoint = format!(
        "https://discord.com/api/v9/applications/{}/external-assets",
        cfg.client_id.trim()
    );
    let resp = http
        .post(endpoint)
        .bearer_auth(&tokens.access_token)
        .json(&json!({ "urls": [url] }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return Some(url.to_string());
    }
    let entries: Vec<ExternalAssetEntry> = resp.json().await.ok()?;
    let path = entries
        .into_iter()
        .next()
        .and_then(|e| e.external_asset_path)?;
    let mp = if path.starts_with("mp:") {
        path
    } else {
        format!("mp:{path}")
    };
    cache.insert(url.to_string(), mp.clone());
    Some(mp)
}
