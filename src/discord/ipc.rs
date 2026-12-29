use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::presence::ActivityPayload;
use crate::util::now_secs;

/// Minimal zero-dependency local Discord Desktop IPC transport (`discord-ipc-0..9`).
/// Useful as an optional fallback when Discord Desktop is open without OAuth2 setup.
pub struct IpcTransport {
    client_id: String,
    #[cfg(unix)]
    stream: Option<tokio::net::UnixStream>,
    #[cfg(not(unix))]
    stream: Option<()>,
}

impl IpcTransport {
    pub fn new(client_id: String) -> Self {
        Self {
            client_id,
            stream: None,
        }
    }

    #[cfg(unix)]
    async fn ensure_connected(&mut self) -> Result<()> {
        if self.stream.is_some() {
            return Ok(());
        }
        if self.client_id.trim().is_empty() {
            bail!("discord.client_id is required for Discord Desktop IPC");
        }
        let mut last_err = None;
        for base in ipc_dirs() {
            for idx in 0..10 {
                let path = format!("{base}/discord-ipc-{idx}");
                match tokio::net::UnixStream::connect(&path).await {
                    Ok(mut s) => {
                        let handshake = json!({ "v": 1, "client_id": self.client_id });
                        send_frame(&mut s, 0, &handshake).await?;
                        let _ = read_frame(&mut s).await?;
                        self.stream = Some(s);
                        return Ok(());
                    }
                    Err(e) => last_err = Some(e),
                }
            }
        }
        Err(anyhow::anyhow!(
            "could not connect to local Discord IPC socket (is Discord desktop running?): {:?}",
            last_err
        ))
    }

    #[cfg(unix)]
    pub async fn set_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        self.ensure_connected().await?;
        let pid = std::process::id();
        let nonce = format!("mihon-{}", now_secs());
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": activity,
            },
            "nonce": nonce,
        });
        let s = self.stream.as_mut().context("IPC stream missing")?;
        if let Err(err) = send_frame(s, 1, &payload).await {
            self.stream = None;
            return Err(err);
        }
        let _ = read_frame(s).await;
        Ok(())
    }

    #[cfg(unix)]
    pub async fn clear_activity(&mut self) -> Result<()> {
        let Some(s) = self.stream.as_mut() else {
            return Ok(());
        };
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": std::process::id(),
                "activity": Value::Null,
            },
            "nonce": format!("mihon-clear-{}", now_secs()),
        });
        if send_frame(s, 1, &payload).await.is_err() {
            self.stream = None;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    pub async fn set_activity(&mut self, _activity: &ActivityPayload) -> Result<()> {
        bail!("Discord Desktop IPC transport is currently implemented for Unix sockets; use `headless` or `gateway` on this OS")
    }

    #[cfg(not(unix))]
    pub async fn clear_activity(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
fn ipc_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() {
                dirs.push(v.clone());
                dirs.push(format!("{v}/app/com.discordapp.Discord"));
                dirs.push(format!("{v}/snap.discord"));
            }
        }
    }
    dirs.push("/tmp".to_string());
    dirs
}

#[cfg(unix)]
async fn send_frame(stream: &mut tokio::net::UnixStream, opcode: u32, payload: &Value) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let body = serde_json::to_vec(payload)?;
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&opcode.to_le_bytes());
    header[4..8].copy_from_slice(&(body.len() as u32).to_le_bytes());
    stream.write_all(&header).await?;
    stream.write_all(&body).await?;
    Ok(())
}

#[cfg(unix)]
async fn read_frame(stream: &mut tokio::net::UnixStream) -> Result<Value> {
    use tokio::io::AsyncReadExt;
    let mut header = [0u8; 8];
    stream.read_exact(&mut header).await?;
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > 1_048_576 {
        bail!("oversized Discord IPC frame: {len} bytes");
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}
