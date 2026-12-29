use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

use crate::adb::{spawn_adb_watcher, AdbEvent};
use crate::config::{Config, TransportKind};
use crate::discord::Transport;
use crate::metadata::MetadataResolver;
use crate::presence::{blocked_reason, build_activity, ActivityPayload, ReadingEvent};
use crate::util::{ct_eq, now_millis, now_secs};

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;

pub struct DaemonState {
    cfg: Config,
    transport: Transport,
    metadata: MetadataResolver,
    current_manga_key: Option<String>,
    session_start_ms: Option<u64>,
    current_activity: Option<ActivityPayload>,
    last_update_secs: u64,
    last_push_secs: u64,
    started_at_secs: u64,
}

enum ControlMsg {
    Set {
        event: ReadingEvent,
        reply: oneshot::Sender<Result<Value>>,
    },
    Clear {
        reply: oneshot::Sender<Result<Value>>,
    },
    Status {
        reply: oneshot::Sender<Value>,
    },
}

impl DaemonState {
    fn new(cfg: Config, token_path: PathBuf) -> Result<Self> {
        let transport = Transport::from_config(&cfg, token_path)?;
        let metadata = MetadataResolver::new(
            cfg.metadata.lookup_enabled,
            cfg.metadata.cache_size,
            cfg.metadata.timeout_secs,
        );
        Ok(Self {
            cfg,
            transport,
            metadata,
            current_manga_key: None,
            session_start_ms: None,
            current_activity: None,
            last_update_secs: 0,
            last_push_secs: 0,
            started_at_secs: now_secs(),
        })
    }

    async fn handle_set(&mut self, mut event: ReadingEvent) -> Result<Value> {
        if event.title.trim().is_empty() {
            anyhow::bail!("missing required field `title`");
        }

        // Fast-path block check before doing any network metadata request.
        if let Some(reason) = blocked_reason(&event, false, &self.cfg.privacy) {
            eprintln!("[privacy] hiding presence: {reason}");
            self.clear_inner().await?;
            return Ok(json!({ "ok": true, "suppressed": true, "reason": reason }));
        }

        // Fetch cover/author/NSFW metadata only if something is missing or NSFW check is active.
        let needs_meta = event.cover_url.as_deref().map(str::trim).unwrap_or("").is_empty()
            || event.author.as_deref().map(str::trim).unwrap_or("").is_empty()
            || self.cfg.privacy.block_nsfw;
        let mut meta_nsfw = false;
        if needs_meta {
            if let Some(meta) = self.metadata.resolve(&event.title).await {
                meta_nsfw = meta.is_adult;
                if event.author.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    event.author = meta.author;
                }
                if event.cover_url.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    event.cover_url = meta.cover_url;
                }
                if event.url.is_none() {
                    event.url = meta.site_url;
                }
            }
        }

        if let Some(reason) = blocked_reason(&event, meta_nsfw, &self.cfg.privacy) {
            eprintln!("[privacy] hiding presence: {reason}");
            self.clear_inner().await?;
            return Ok(json!({ "ok": true, "suppressed": true, "reason": reason }));
        }

        let manga_key = event.title.trim().to_lowercase();
        let session_start_ms = if let Some(explicit) = event.started_at_ms {
            explicit
        } else if self.cfg.presence.persist_timer_per_manga
            && self.current_manga_key.as_deref() == Some(manga_key.as_str())
        {
            self.session_start_ms.unwrap_or_else(now_millis)
        } else {
            now_millis()
        };

        let app_id = if self.cfg.discord.client_id.trim().is_empty() {
            None
        } else {
            Some(self.cfg.discord.client_id.as_str())
        };
        let platform = match self.transport.kind() {
            TransportKind::Headless | TransportKind::Auto => Some(self.cfg.discord.platform.as_str()),
            _ => None,
        };

        let activity = build_activity(&event, &self.cfg.presence, session_start_ms, app_id, platform);
        let now = now_secs();
        let changed = self.current_activity.as_ref() != Some(&activity);

        if changed || self.last_push_secs == 0 {
            self.transport.set_activity(&activity).await?;
            self.last_push_secs = now;
        }
        self.current_manga_key = Some(manga_key);
        self.session_start_ms = Some(session_start_ms);
        self.current_activity = Some(activity.clone());
        self.last_update_secs = now;

        Ok(json!({
            "ok": true,
            "suppressed": false,
            "updated": changed,
            "activity": activity,
        }))
    }

    async fn clear_inner(&mut self) -> Result<()> {
        self.current_manga_key = None;
        self.session_start_ms = None;
        self.current_activity = None;
        self.last_update_secs = 0;
        self.last_push_secs = 0;
        self.transport.clear_activity().await
    }

    async fn tick_housekeeping(&mut self) {
        if self.current_activity.is_none() {
            return;
        }
        let now = now_secs();
        let idle = self.cfg.presence.idle_timeout_secs;
        if idle > 0 && now.saturating_sub(self.last_update_secs) >= idle {
            eprintln!("[daemon] idle timeout reached ({idle}s) — clearing presence");
            if let Err(err) = self.clear_inner().await {
                eprintln!("[daemon] clear failed: {err}");
            }
            return;
        }
        // Discord Headless Sessions expire after 20 minutes; keep active reading alive.
        if self.transport.is_headless() {
            let refresh_every = self.cfg.discord.headless_refresh_secs.clamp(60, 1080);
            if now.saturating_sub(self.last_push_secs) >= refresh_every {
                if let Some(activity) = self.current_activity.clone() {
                    if let Err(err) = self.transport.set_activity(&activity).await {
                        eprintln!("[headless] keepalive refresh failed: {err}");
                    } else {
                        self.last_push_secs = now;
                    }
                }
            }
        }
    }

    fn status_json(&self) -> Value {
        json!({
            "ok": true,
            "transport": self.transport.kind().as_str(),
            "connection": self.transport.status_label(),
            "uptime_secs": now_secs().saturating_sub(self.started_at_secs),
            "metadata_cache_entries": self.metadata.cache_len(),
            "active": self.current_activity.is_some(),
            "activity": self.current_activity,
        })
    }
}

pub async fn run_server(cfg: Config, token_path: PathBuf) -> Result<()> {
    let bind_addr = cfg.server.bind.clone();
    let api_key = cfg.server.api_key.clone().filter(|s| !s.is_empty());
    let adb_cfg = cfg.adb.clone();

    let listener = TcpListener::bind(&bind_addr)
        .await
        .with_context(|| format!("failed to bind HTTP server on {bind_addr}"))?;

    let mut state = DaemonState::new(cfg, token_path)?;
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlMsg>(32);
    let (adb_tx, mut adb_rx) = mpsc::channel::<AdbEvent>(8);

    if adb_cfg.enabled {
        spawn_adb_watcher(adb_cfg, adb_tx);
        eprintln!("[adb] watcher enabled");
    }

    println!(
        "mihon-rpc listening on http://{bind_addr} (transport: {})",
        state.transport.kind().as_str()
    );
    if api_key.is_some() {
        println!("API key authentication enabled (X-API-Key or Authorization: Bearer).");
    }

    let listener_tx = ctrl_tx.clone();
    let listener_key = api_key.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let tx = listener_tx.clone();
                    let key = listener_key.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, tx, key).await;
                    });
                }
                Err(err) => {
                    eprintln!("[http] accept error: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    });

    let mut ticker = tokio::time::interval(Duration::from_secs(15));
    ticker.tick().await;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                eprintln!("[daemon] shutting down and clearing presence...");
                state.transport.shutdown().await;
                break;
            }
            _ = ticker.tick() => {
                state.tick_housekeeping().await;
            }
            Some(adb_ev) = adb_rx.recv() => {
                if adb_ev == AdbEvent::ReaderExited && state.current_activity.is_some() {
                    eprintln!("[adb] left Mihon ReaderActivity — clearing presence");
                    if let Err(err) = state.clear_inner().await {
                        eprintln!("[adb] clear failed: {err}");
                    }
                }
            }
            Some(msg) = ctrl_rx.recv() => {
                match msg {
                    ControlMsg::Set { event, reply } => {
                        let _ = reply.send(state.handle_set(event).await);
                    }
                    ControlMsg::Clear { reply } => {
                        let res = state.clear_inner().await.map(|()| json!({ "ok": true, "cleared": true }));
                        let _ = reply.send(res);
                    }
                    ControlMsg::Status { reply } => {
                        let _ = reply.send(state.status_json());
                    }
                }
            }
        }
    }

    Ok(())
}

async fn handle_connection(
    mut stream: TcpStream,
    ctrl_tx: mpsc::Sender<ControlMsg>,
    api_key: Option<String>,
) -> Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];

    let header_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .context("read timeout")??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            write_json(&mut stream, 431, &json!({ "ok": false, "error": "headers too large" })).await?;
            return Ok(());
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").split('?').next().unwrap_or("/");

    let mut content_length = 0usize;
    let mut provided_key: Option<String> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let name_l = name.trim().to_ascii_lowercase();
            let val_t = val.trim();
            match name_l.as_str() {
                "content-length" => {
                    content_length = val_t.parse::<usize>().unwrap_or(0);
                }
                "x-api-key" => provided_key = Some(val_t.to_string()),
                "authorization" => {
                    if let Some(tok) = val_t.strip_prefix("Bearer ").or_else(|| val_t.strip_prefix("bearer ")) {
                        provided_key = Some(tok.trim().to_string());
                    }
                }
                _ => {}
            }
        }
    }

    if content_length > MAX_BODY_BYTES {
        write_json(&mut stream, 413, &json!({ "ok": false, "error": "body too large" })).await?;
        return Ok(());
    }

    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    while body.len() < content_length {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .context("body timeout")??;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    // Health endpoint stays unauthenticated for lightweight probes.
    if method == "GET" && path == "/health" {
        write_json(&mut stream, 200, &json!({ "ok": true })).await?;
        return Ok(());
    }

    if let Some(expected) = api_key.as_deref() {
        let ok = provided_key
            .as_deref()
            .map(|got| ct_eq(got, expected))
            .unwrap_or(false);
        if !ok {
            write_json(&mut stream, 401, &json!({ "ok": false, "error": "unauthorized" })).await?;
            return Ok(());
        }
    }

    match (method, path) {
        ("GET", "/status") => {
            let (tx, rx) = oneshot::channel();
            let _ = ctrl_tx.send(ControlMsg::Status { reply: tx }).await;
            let status = rx.await.unwrap_or_else(|_| json!({ "ok": false }));
            write_json(&mut stream, 200, &status).await?;
        }
        ("POST", "/presence") => {
            let event: ReadingEvent = match serde_json::from_slice(&body) {
                Ok(e) => e,
                Err(err) => {
                    write_json(
                        &mut stream,
                        400,
                        &json!({ "ok": false, "error": format!("invalid JSON: {err}") }),
                    )
                    .await?;
                    return Ok(());
                }
            };
            let (tx, rx) = oneshot::channel();
            let _ = ctrl_tx.send(ControlMsg::Set { event, reply: tx }).await;
            match rx.await {
                Ok(Ok(val)) => write_json(&mut stream, 200, &val).await?,
                Ok(Err(err)) => {
                    write_json(&mut stream, 502, &json!({ "ok": false, "error": err.to_string() })).await?;
                }
                Err(_) => {
                    write_json(&mut stream, 500, &json!({ "ok": false, "error": "daemon closed" })).await?;
                }
            }
        }
        ("POST", "/clear") | ("DELETE", "/presence") => {
            let (tx, rx) = oneshot::channel();
            let _ = ctrl_tx.send(ControlMsg::Clear { reply: tx }).await;
            match rx.await {
                Ok(Ok(val)) => write_json(&mut stream, 200, &val).await?,
                Ok(Err(err)) => {
                    write_json(&mut stream, 502, &json!({ "ok": false, "error": err.to_string() })).await?;
                }
                Err(_) => {
                    write_json(&mut stream, 500, &json!({ "ok": false, "error": "daemon closed" })).await?;
                }
            }
        }
        _ => {
            write_json(&mut stream, 404, &json!({ "ok": false, "error": "not found" })).await?;
        }
    }

    Ok(())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn write_json(stream: &mut TcpStream, code: u16, payload: &Value) -> Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Internal Server Error",
    };
    let body = serde_json::to_vec(payload)?;
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    let _ = stream.shutdown().await;
    Ok(())
}
