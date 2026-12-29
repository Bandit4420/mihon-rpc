use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

use crate::config::{Config, TransportKind};
use crate::discord::Transport;
use crate::metadata::MetadataResolver;
use crate::presence::{blocked_reason, build_activity, ActivityPayload, ReadingEvent};
use crate::reader_source::{detect_mihon_state, MihonState, ReaderExtractor, ShellRunner};
use crate::util::{now_millis, now_secs};

/// Runs mihon-rpc in pure lifecycle mode (NO localhost HTTP server):
/// - Stays completely disconnected from Discord while Mihon is closed.
/// - Connects lazily and publishes Rich Presence as soon as Mihon opens `ReaderActivity`.
/// - Updates live on chapter/page changes and refreshes headless sessions only while reading.
/// - Clears presence and disconnects immediately when Mihon closes or leaves the reader.
pub async fn run_watch(cfg: Config, token_path: PathBuf) -> Result<()> {
    let mut transport = Transport::from_config(&cfg, token_path)?;
    let mut metadata = MetadataResolver::new(
        cfg.metadata.lookup_enabled,
        cfg.metadata.cache_size,
        cfg.metadata.timeout_secs,
    );
    let mut extractor = ReaderExtractor::new(cfg.adb.reader_source);

    let mut runner: Option<ShellRunner> = None;
    let mut active_pkg: Option<String> = None;
    let mut current_manga_key: Option<String> = None;
    let mut session_start_ms: Option<u64> = None;
    let mut current_activity: Option<ActivityPayload> = None;
    let mut last_push_secs: u64 = 0;

    let idle_poll = Duration::from_secs(cfg.adb.idle_poll_secs.max(2));
    let active_poll = Duration::from_secs(cfg.adb.poll_secs.max(1));

    println!(
        "mihon-rpc watching Mihon (transport: {}, source: {:?}, shell: {:?})",
        cfg.discord.transport.as_str(),
        cfg.adb.reader_source,
        cfg.adb.shell
    );
    println!("No localhost server started. Discord stays disconnected until Mihon opens.");

    loop {
        // Ensure we have a live Android shell backend (ADB, root `su`, or Shizuku `rish`).
        if runner.is_none() {
            let detected = tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("[watch] shutting down...");
                    break;
                }
                res = ShellRunner::detect(&cfg.adb) => res,
            };
            match detected {
                Some(r) => {
                    eprintln!("[watch] connected via `{}`", r.backend().as_str());
                    runner = Some(r);
                }
                None => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => break,
                        _ = tokio::time::sleep(idle_poll) => continue,
                    }
                }
            }
        }

        let state = match runner.as_ref() {
            Some(r) => tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("[watch] shutting down — clearing presence & disconnecting...");
                    break;
                }
                s = detect_mihon_state(r, &cfg.adb.packages) => s,
            },
            None => None,
        };

        let sleep_dur = match state {
            Some(MihonState::InReader(pkg)) => {
                if active_pkg.as_deref() != Some(pkg.as_str()) {
                    eprintln!("[watch] Mihon reader opened ({pkg})");
                    active_pkg = Some(pkg.clone());
                }

                if let Some(r) = runner.as_ref() {
                    if let Some(event) = extractor.read(r, &pkg).await {
                        if let Err(err) = apply_event(
                            &cfg,
                            &mut transport,
                            &mut metadata,
                            &mut current_manga_key,
                            &mut session_start_ms,
                            &mut current_activity,
                            &mut last_push_secs,
                            event,
                        )
                        .await
                        {
                            eprintln!("[watch] failed to update Discord presence: {err}");
                        }
                    }
                }

                // Refresh active headless sessions before Discord's 20-minute expiration.
                if transport.is_headless() && current_activity.is_some() {
                    let refresh_every = cfg.discord.headless_refresh_secs.clamp(60, 1080);
                    if now_secs().saturating_sub(last_push_secs) >= refresh_every {
                        if let Some(act) = current_activity.clone() {
                            match transport.set_activity(&act).await {
                                Ok(()) => last_push_secs = now_secs(),
                                Err(err) => eprintln!("[watch] headless keepalive failed: {err}"),
                            }
                        }
                    }
                }

                active_poll
            }
            Some(MihonState::InApp(_)) if !cfg.adb.clear_outside_reader => {
                // Keep presence active while briefly switching to chapters/details in Mihon.
                active_poll
            }
            Some(MihonState::InApp(_)) | Some(MihonState::Closed) => {
                if active_pkg.take().is_some() || current_activity.is_some() {
                    eprintln!("[watch] Mihon reader closed — clearing presence & disconnecting");
                    clear_and_disconnect(
                        &mut transport,
                        &mut extractor,
                        &mut current_manga_key,
                        &mut session_start_ms,
                        &mut current_activity,
                        &mut last_push_secs,
                    )
                    .await;
                }
                idle_poll
            }
            None => {
                // Device disconnected (USB unplugged / wireless ADB dropped): disconnect Discord cleanly.
                eprintln!("[watch] device disconnected — pausing until device returns");
                runner = None;
                if active_pkg.take().is_some() || current_activity.is_some() {
                    clear_and_disconnect(
                        &mut transport,
                        &mut extractor,
                        &mut current_manga_key,
                        &mut session_start_ms,
                        &mut current_activity,
                        &mut last_push_secs,
                    )
                    .await;
                }
                idle_poll
            }
        };

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                eprintln!("[watch] shutting down — clearing presence & disconnecting...");
                break;
            }
            _ = tokio::time::sleep(sleep_dur) => {}
        }
    }

    transport.disconnect().await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_event(
    cfg: &Config,
    transport: &mut Transport,
    metadata: &mut MetadataResolver,
    current_manga_key: &mut Option<String>,
    session_start_ms: &mut Option<u64>,
    current_activity: &mut Option<ActivityPayload>,
    last_push_secs: &mut u64,
    mut event: ReadingEvent,
) -> Result<()> {
    if let Some(reason) = blocked_reason(&event, false, &cfg.privacy) {
        eprintln!("[privacy] hiding presence: {reason}");
        if current_activity.is_some() {
            *current_manga_key = None;
            *session_start_ms = None;
            *current_activity = None;
            *last_push_secs = 0;
            transport.disconnect().await;
        }
        return Ok(());
    }

    let needs_meta = event.cover_url.as_deref().map(str::trim).unwrap_or("").is_empty()
        || event.author.as_deref().map(str::trim).unwrap_or("").is_empty()
        || cfg.privacy.block_nsfw;
    let mut meta_nsfw = false;
    if needs_meta {
        if let Some(meta) = metadata.resolve(&event.title).await {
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

    if let Some(reason) = blocked_reason(&event, meta_nsfw, &cfg.privacy) {
        eprintln!("[privacy] hiding presence: {reason}");
        if current_activity.is_some() {
            *current_manga_key = None;
            *session_start_ms = None;
            *current_activity = None;
            *last_push_secs = 0;
            transport.disconnect().await;
        }
        return Ok(());
    }

    let manga_key = event.title.trim().to_lowercase();
    let start_ms = if cfg.presence.persist_timer_per_manga
        && current_manga_key.as_deref() == Some(manga_key.as_str())
    {
        session_start_ms.unwrap_or_else(now_millis)
    } else {
        now_millis()
    };

    let app_id = if cfg.discord.client_id.trim().is_empty() {
        None
    } else {
        Some(cfg.discord.client_id.as_str())
    };
    let platform = match transport.kind() {
        TransportKind::Headless | TransportKind::Auto => Some(cfg.discord.platform.as_str()),
        _ => None,
    };

    let activity = build_activity(&event, &cfg.presence, start_ms, app_id, platform);
    if current_activity.as_ref() != Some(&activity) {
        transport.set_activity(&activity).await?;
        *last_push_secs = now_secs();
        *current_manga_key = Some(manga_key);
        *session_start_ms = Some(start_ms);
        *current_activity = Some(activity);
    }
    Ok(())
}

async fn clear_and_disconnect(
    transport: &mut Transport,
    extractor: &mut ReaderExtractor,
    current_manga_key: &mut Option<String>,
    session_start_ms: &mut Option<u64>,
    current_activity: &mut Option<ActivityPayload>,
    last_push_secs: &mut u64,
) {
    extractor.reset_session();
    *current_manga_key = None;
    *session_start_ms = None;
    *current_activity = None;
    *last_push_secs = 0;
    transport.disconnect().await;
}
