pub mod gateway;
pub mod headless;
pub mod ipc;

use std::path::PathBuf;

use anyhow::Result;

use crate::config::{load_tokens, Config, DiscordConfig, PresenceConfig, TransportKind};
use crate::presence::{render_card_preview, ActivityPayload};

use self::gateway::GatewayTransport;
use self::headless::HeadlessTransport;
use self::ipc::IpcTransport;

pub enum ActiveTransport {
    Headless(HeadlessTransport),
    Gateway(GatewayTransport),
    Ipc(IpcTransport),
}

impl ActiveTransport {
    fn kind(&self) -> TransportKind {
        match self {
            ActiveTransport::Headless(_) => TransportKind::Headless,
            ActiveTransport::Gateway(_) => TransportKind::Gateway,
            ActiveTransport::Ipc(_) => TransportKind::Ipc,
        }
    }

    fn status_label(&self) -> String {
        match self {
            ActiveTransport::Headless(_) => "headless-ready".to_string(),
            ActiveTransport::Gateway(g) => g.state_label(),
            ActiveTransport::Ipc(_) => "ipc".to_string(),
        }
    }

    async fn set_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        match self {
            ActiveTransport::Headless(h) => h.set_activity(activity).await,
            ActiveTransport::Gateway(g) => g.set_activity(activity).await,
            ActiveTransport::Ipc(i) => i.set_activity(activity).await,
        }
    }

    async fn clear_activity(&mut self) -> Result<()> {
        match self {
            ActiveTransport::Headless(h) => h.clear_activity().await,
            ActiveTransport::Gateway(g) => g.clear_activity().await,
            ActiveTransport::Ipc(i) => i.clear_activity().await,
        }
    }

    async fn shutdown(&mut self) {
        let _ = self.clear_activity().await;
        if let ActiveTransport::Gateway(g) = self {
            g.shutdown().await;
        }
    }
}

/// Manages Discord presence lazily: stays completely disconnected while Mihon is closed,
/// and supports automatic fallback (`headless` -> `gateway` -> `ipc`) so users don't have
/// to manually edit config if Discord restricts Headless Sessions for their app.
pub enum Transport {
    /// Lazy / auto transport that only opens a connection when Mihon starts reading,
    /// and cleanly disconnects when Mihon closes.
    Auto {
        discord_cfg: DiscordConfig,
        token_path: PathBuf,
        active: Option<ActiveTransport>,
        headless_disabled: bool,
    },
    Headless(HeadlessTransport),
    Gateway(GatewayTransport),
    Ipc(IpcTransport),
    DryRun(PresenceConfig),
}

impl Transport {
    pub fn from_config(cfg: &Config, token_path: PathBuf) -> Result<Self> {
        match cfg.discord.transport {
            TransportKind::Auto => Ok(Self::Auto {
                discord_cfg: cfg.discord.clone(),
                token_path,
                active: None,
                headless_disabled: false,
            }),
            TransportKind::Headless => Ok(Self::Headless(HeadlessTransport::new(
                cfg.discord.clone(),
                token_path,
            )?)),
            TransportKind::Gateway => Ok(Self::Gateway(GatewayTransport::start(
                cfg.discord.clone(),
                token_path,
            )?)),
            TransportKind::Ipc => Ok(Self::Ipc(IpcTransport::new(cfg.discord.client_id.clone()))),
            TransportKind::DryRun => Ok(Self::DryRun(cfg.presence.clone())),
        }
    }

    pub fn kind(&self) -> TransportKind {
        match self {
            Transport::Auto { active: Some(inner), .. } => inner.kind(),
            Transport::Auto { active: None, .. } => TransportKind::Auto,
            Transport::Headless(_) => TransportKind::Headless,
            Transport::Gateway(_) => TransportKind::Gateway,
            Transport::Ipc(_) => TransportKind::Ipc,
            Transport::DryRun(_) => TransportKind::DryRun,
        }
    }

    pub fn is_headless(&self) -> bool {
        self.kind() == TransportKind::Headless
    }

    pub fn status_label(&self) -> String {
        match self {
            Transport::Auto { active: Some(inner), .. } => {
                format!("auto({})", inner.status_label())
            }
            Transport::Auto { active: None, .. } => "idle-disconnected".to_string(),
            Transport::Headless(_) => "headless-ready".to_string(),
            Transport::Gateway(g) => g.state_label(),
            Transport::Ipc(_) => "ipc".to_string(),
            Transport::DryRun(_) => "dry-run".to_string(),
        }
    }

    pub async fn set_activity(&mut self, activity: &ActivityPayload) -> Result<()> {
        match self {
            Transport::Auto {
                discord_cfg,
                token_path,
                active,
                headless_disabled,
            } => {
                if let Some(inner) = active.as_mut() {
                    match inner.set_activity(activity).await {
                        Ok(()) => return Ok(()),
                        Err(err) => {
                            let is_headless_auth_denied =
                                matches!(inner, ActiveTransport::Headless(_))
                                    && is_scope_or_auth_error(&err.to_string());
                            if is_headless_auth_denied {
                                eprintln!(
                                    "[auto] headless sessions rejected ({err}); switching to Gateway WebSocket..."
                                );
                                *headless_disabled = true;
                                inner.shutdown().await;
                                *active = None;
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }

                let has_tokens = load_tokens(token_path).ok().flatten().is_some();
                if has_tokens {
                    if !*headless_disabled {
                        if let Ok(mut h) =
                            HeadlessTransport::new(discord_cfg.clone(), token_path.clone())
                        {
                            let mut headless_act = activity.clone();
                            headless_act.platform = Some(discord_cfg.platform.clone());
                            match h.set_activity(&headless_act).await {
                                Ok(()) => {
                                    *active = Some(ActiveTransport::Headless(h));
                                    return Ok(());
                                }
                                Err(err) => {
                                    if is_scope_or_auth_error(&err.to_string()) {
                                        eprintln!(
                                            "[auto] headless sessions unavailable ({err}); falling back to Gateway WebSocket"
                                        );
                                        *headless_disabled = true;
                                    } else {
                                        eprintln!(
                                            "[auto] headless error ({err}); trying Gateway WebSocket"
                                        );
                                    }
                                }
                            }
                        }
                    }

                    let mut gw =
                        GatewayTransport::start(discord_cfg.clone(), token_path.clone())?;
                    let mut gw_act = activity.clone();
                    gw_act.platform = None;
                    gw.set_activity(&gw_act).await?;
                    *active = Some(ActiveTransport::Gateway(gw));
                    return Ok(());
                }

                let mut ipc = IpcTransport::new(discord_cfg.client_id.clone());
                let mut ipc_act = activity.clone();
                ipc_act.platform = None;
                ipc.set_activity(&ipc_act).await?;
                *active = Some(ActiveTransport::Ipc(ipc));
                Ok(())
            }
            Transport::Headless(h) => h.set_activity(activity).await,
            Transport::Gateway(g) => g.set_activity(activity).await,
            Transport::Ipc(i) => i.set_activity(activity).await,
            Transport::DryRun(pcfg) => {
                println!("{}", render_card_preview(activity, pcfg));
                Ok(())
            }
        }
    }

    pub async fn clear_activity(&mut self) -> Result<()> {
        match self {
            Transport::Auto { active, .. } => {
                if let Some(mut inner) = active.take() {
                    let res = inner.clear_activity().await;
                    if let ActiveTransport::Gateway(mut g) = inner {
                        g.shutdown().await;
                    }
                    return res;
                }
                Ok(())
            }
            Transport::Headless(h) => h.clear_activity().await,
            Transport::Gateway(g) => g.clear_activity().await,
            Transport::Ipc(i) => i.clear_activity().await,
            Transport::DryRun(_) => {
                println!("[dry-run] cleared Discord presence");
                Ok(())
            }
        }
    }

    /// Clears presence AND disconnects any open WebSocket / IPC handle so zero resources stay active.
    pub async fn disconnect(&mut self) {
        match self {
            Transport::Auto { active, .. } => {
                if let Some(mut inner) = active.take() {
                    inner.shutdown().await;
                }
            }
            Transport::Headless(h) => {
                let _ = h.clear_activity().await;
            }
            Transport::Gateway(g) => {
                let _ = g.clear_activity().await;
                g.shutdown().await;
            }
            Transport::Ipc(i) => {
                let _ = i.clear_activity().await;
            }
            Transport::DryRun(_) => {
                println!("[dry-run] cleared Discord presence");
            }
        }
    }

    pub async fn shutdown(&mut self) {
        self.disconnect().await;
    }
}

fn is_scope_or_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("403")
        || lower.contains("401")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("missing access")
        || lower.contains("activities.write")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scope_or_auth_error_detection() {
        assert!(is_scope_or_auth_error(
            "Discord Headless Sessions error (403 Forbidden): Missing Access"
        ));
        assert!(is_scope_or_auth_error(
            "Discord Headless Sessions error (401 Unauthorized): Invalid token"
        ));
        assert!(!is_scope_or_auth_error("connection timed out"));
    }
}
