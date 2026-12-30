//! Presence state shared by `watch` and the Android app: privacy filter,
//! metadata lookup, activity building and publishing.

use std::path::PathBuf;

use anyhow::Result;

use crate::config::{Config, TransportKind};
use crate::discord::Transport;
use crate::metadata::MetadataResolver;
use crate::presence::{blocked_reason, build_activity, ActivityPayload, ReadingEvent};
use crate::util::{now_millis, now_secs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Published,
    Unchanged,
    Hidden(String),
}

pub struct PresenceSession {
    cfg: Config,
    transport: Transport,
    metadata: MetadataResolver,
    manga_key: Option<String>,
    start_ms: Option<u64>,
    activity: Option<ActivityPayload>,
    last_push_secs: u64,
}

impl PresenceSession {
    pub fn new(cfg: Config, token_path: PathBuf) -> Result<Self> {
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
            manga_key: None,
            start_ms: None,
            activity: None,
            last_push_secs: 0,
        })
    }

    pub fn is_active(&self) -> bool {
        self.activity.is_some()
    }

    pub async fn apply(&mut self, mut event: ReadingEvent) -> Result<Outcome> {
        if let Some(reason) = blocked_reason(&event, false, &self.cfg.privacy) {
            return Ok(self.hide(reason).await);
        }

        let needs_meta = is_blank(&event.cover_url)
            || is_blank(&event.author)
            || self.cfg.privacy.block_nsfw;
        let mut meta_nsfw = false;
        if needs_meta {
            if let Some(meta) = self.metadata.resolve(&event.title).await {
                meta_nsfw = meta.is_adult;
                if is_blank(&event.author) {
                    event.author = meta.author;
                }
                if is_blank(&event.cover_url) {
                    event.cover_url = meta.cover_url;
                }
                if event.url.is_none() {
                    event.url = meta.site_url;
                }
            }
        }

        if let Some(reason) = blocked_reason(&event, meta_nsfw, &self.cfg.privacy) {
            return Ok(self.hide(reason).await);
        }

        let manga_key = event.title.trim().to_lowercase();
        let start_ms = if self.cfg.presence.persist_timer_per_manga
            && self.manga_key.as_deref() == Some(manga_key.as_str())
        {
            self.start_ms.unwrap_or_else(now_millis)
        } else {
            now_millis()
        };

        let app_id = if self.cfg.discord.client_id.trim().is_empty() {
            None
        } else {
            Some(self.cfg.discord.client_id.as_str())
        };
        let platform = match self.transport.kind() {
            TransportKind::Headless | TransportKind::Auto => {
                Some(self.cfg.discord.platform.as_str())
            }
            _ => None,
        };

        let activity = build_activity(&event, &self.cfg.presence, start_ms, app_id, platform);
        if self.activity.as_ref() == Some(&activity) {
            return Ok(Outcome::Unchanged);
        }
        self.transport.set_activity(&activity).await?;
        self.last_push_secs = now_secs();
        self.manga_key = Some(manga_key);
        self.start_ms = Some(start_ms);
        self.activity = Some(activity);
        Ok(Outcome::Published)
    }

    /// Refresh headless sessions before Discord's 20-minute expiry.
    pub async fn keepalive(&mut self) -> Result<()> {
        if !self.transport.is_headless() {
            return Ok(());
        }
        let Some(act) = self.activity.clone() else {
            return Ok(());
        };
        let every = self.cfg.discord.headless_refresh_secs.clamp(60, 1080);
        if now_secs().saturating_sub(self.last_push_secs) >= every {
            self.transport.set_activity(&act).await?;
            self.last_push_secs = now_secs();
        }
        Ok(())
    }

    /// Clear presence and drop any Discord connection.
    pub async fn clear(&mut self) {
        self.manga_key = None;
        self.start_ms = None;
        self.activity = None;
        self.last_push_secs = 0;
        self.transport.disconnect().await;
    }

    async fn hide(&mut self, reason: String) -> Outcome {
        if self.activity.is_some() {
            self.clear().await;
        }
        Outcome::Hidden(reason)
    }
}

fn is_blank(s: &Option<String>) -> bool {
    s.as_deref().map(str::trim).unwrap_or("").is_empty()
}
