use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

use crate::config::Config;
use crate::reader_source::{detect_mihon_state, MihonState, ReaderExtractor, ShellRunner};
use crate::session::{Outcome, PresenceSession};

/// Runs mihon-rpc in pure lifecycle mode (NO localhost HTTP server):
/// - Stays completely disconnected from Discord while Mihon is closed.
/// - Connects lazily and publishes Rich Presence as soon as Mihon opens `ReaderActivity`.
/// - Updates live on chapter/page changes and refreshes headless sessions only while reading.
/// - Clears presence and disconnects immediately when Mihon closes or leaves the reader.
pub async fn run_watch(cfg: Config, token_path: PathBuf) -> Result<()> {
    let mut session = PresenceSession::new(cfg.clone(), token_path)?;
    let mut extractor = ReaderExtractor::new(cfg.adb.reader_source);

    let mut runner: Option<ShellRunner> = None;
    let mut active_pkg: Option<String> = None;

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
                        match session.apply(event).await {
                            Ok(Outcome::Hidden(reason)) => {
                                eprintln!("[privacy] hiding presence: {reason}");
                            }
                            Ok(_) => {}
                            Err(err) => eprintln!("[watch] failed to update Discord presence: {err}"),
                        }
                    }
                }

                if let Err(err) = session.keepalive().await {
                    eprintln!("[watch] headless keepalive failed: {err}");
                }

                active_poll
            }
            Some(MihonState::InApp(_)) if !cfg.adb.clear_outside_reader => {
                // Keep presence active while briefly switching to chapters/details in Mihon.
                active_poll
            }
            Some(MihonState::InApp(_)) | Some(MihonState::Closed) => {
                if active_pkg.take().is_some() || session.is_active() {
                    eprintln!("[watch] Mihon reader closed — clearing presence & disconnecting");
                    extractor.reset_session();
                    session.clear().await;
                }
                idle_poll
            }
            None => {
                // Device disconnected (USB unplugged / wireless ADB dropped): disconnect Discord cleanly.
                eprintln!("[watch] device disconnected — pausing until device returns");
                runner = None;
                if active_pkg.take().is_some() || session.is_active() {
                    extractor.reset_session();
                    session.clear().await;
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

    session.clear().await;
    Ok(())
}
