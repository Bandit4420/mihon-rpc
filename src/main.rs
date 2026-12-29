mod adb;
mod auth;
mod config;
mod discord;
mod metadata;
mod presence;
mod reader_source;
mod server;
mod util;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::auth::run_oauth_login;
use crate::config::{
    default_config_path, load_config, load_tokens, tokens_path, write_default_config,
    ReaderSourceMode, ShellBackend, TransportKind,
};
use crate::discord::Transport;
use crate::metadata::MetadataResolver;
use crate::presence::{blocked_reason, build_activity, render_card_preview, ReadingEvent};
use crate::server::run_server;
use crate::util::{now_millis, now_secs};
use crate::watch::run_watch;

#[derive(Parser)]
#[command(
    name = "mihon-rpc",
    version,
    about = "Minimal-resource Discord Rich Presence for Mihon — runs only while Mihon is open (no localhost server required)"
)]
struct Cli {
    /// Path to config.toml
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    /// Override transport: auto, headless, gateway, ipc, dry-run
    #[arg(long, global = true)]
    transport: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Watch Mihon directly and publish Discord Rich Presence only while reading (default)
    Watch {
        /// Shell backend: auto, adb, su (root), or rish (Shizuku)
        #[arg(long)]
        shell: Option<String>,
        /// Reading data source: auto (db -> ui fallback), db, or ui
        #[arg(long)]
        source: Option<String>,
        /// Optional ADB device serial
        #[arg(long)]
        serial: Option<String>,
        /// Keep presence active while browsing Mihon outside the reader
        #[arg(long)]
        keep_in_app: bool,
    },
    /// Create a default config.toml file
    Init {
        /// Overwrite existing config.toml
        #[arg(long)]
        force: bool,
    },
    /// Authorize via official Discord OAuth2 PKCE (sdk.social_layer_presence)
    Auth {
        /// Paste the redirect URL or code manually (for headless / Termux)
        #[arg(long)]
        manual: bool,
    },
    /// Optional: run HTTP webhook server (only needed for Tasker/MacroDroid/custom forks)
    Serve {
        /// Override HTTP listen address (e.g. 0.0.0.0:4444)
        #[arg(long)]
        bind: Option<String>,
        /// Enable ADB ReaderActivity watcher to auto-clear when leaving Mihon
        #[arg(long)]
        adb: bool,
    },
    /// Send a single reading presence update directly
    Set {
        #[arg(long)]
        title: String,
        #[arg(long)]
        author: Option<String>,
        #[arg(long)]
        chapter: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        total_pages: Option<u32>,
        #[arg(long)]
        cover_url: Option<String>,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        nsfw: bool,
        /// Keep the process alive for N seconds before clearing (useful for testing)
        #[arg(long, default_value_t = 0)]
        stay_secs: u64,
    },
    /// Clear any active presence via the optional HTTP daemon (if running)
    Clear,
    /// Preview the exact Discord Rich Presence card matching the reference screenshot
    Demo {
        /// Actually send the demo activity through the configured transport
        #[arg(long)]
        send: bool,
        /// Print raw JSON payload instead of ASCII card
        #[arg(long)]
        json: bool,
    },
    /// Show config, OAuth2 token status, and shell backend availability
    Status,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(default_config_path);
    let tok_path = tokens_path(&cfg_path);
    let mut cfg = load_config(&cfg_path)?;

    if let Some(t) = cli.transport.as_deref() {
        cfg.discord.transport = match t.to_ascii_lowercase().as_str() {
            "auto" => TransportKind::Auto,
            "headless" => TransportKind::Headless,
            "gateway" => TransportKind::Gateway,
            "ipc" => TransportKind::Ipc,
            "dry-run" | "dryrun" => TransportKind::DryRun,
            other => anyhow::bail!(
                "unknown transport `{other}` (use auto, headless, gateway, ipc, or dry-run)"
            ),
        };
    }

    let command = cli.command.unwrap_or(Commands::Watch {
        shell: None,
        source: None,
        serial: None,
        keep_in_app: false,
    });

    match command {
        Commands::Watch {
            shell,
            source,
            serial,
            keep_in_app,
        } => {
            if let Some(s) = shell.as_deref() {
                cfg.adb.shell = match s.to_ascii_lowercase().as_str() {
                    "auto" => ShellBackend::Auto,
                    "adb" => ShellBackend::Adb,
                    "su" => ShellBackend::Su,
                    "rish" => ShellBackend::Rish,
                    other => anyhow::bail!("unknown shell backend `{other}` (use auto, adb, su, or rish)"),
                };
            }
            if let Some(src) = source.as_deref() {
                cfg.adb.reader_source = match src.to_ascii_lowercase().as_str() {
                    "auto" => ReaderSourceMode::Auto,
                    "db" => ReaderSourceMode::Db,
                    "ui" => ReaderSourceMode::Ui,
                    other => anyhow::bail!("unknown reader source `{other}` (use auto, db, or ui)"),
                };
            }
            if let Some(ser) = serial {
                cfg.adb.serial = Some(ser);
            }
            if keep_in_app {
                cfg.adb.clear_outside_reader = false;
            }
            run_watch(cfg, tok_path).await?;
        }
        Commands::Init { force } => {
            if write_default_config(&cfg_path, force)? {
                println!("Wrote default config to {}", cfg_path.display());
            } else {
                println!(
                    "Config already exists at {} (pass --force to overwrite)",
                    cfg_path.display()
                );
            }
        }
        Commands::Auth { manual } => {
            run_oauth_login(&cfg.discord, &tok_path, manual).await?;
        }
        Commands::Serve { bind, adb } => {
            if let Some(b) = bind {
                cfg.server.bind = b;
            }
            cfg.adb.enabled = adb;
            run_server(cfg, tok_path).await?;
        }
        Commands::Set {
            title,
            author,
            chapter,
            page,
            total_pages,
            cover_url,
            source,
            nsfw,
            stay_secs,
        } => {
            let mut event = ReadingEvent {
                title,
                author,
                chapter,
                page,
                total_pages,
                cover_url,
                source,
                nsfw,
                ..Default::default()
            };

            if let Some(reason) = blocked_reason(&event, false, &cfg.privacy) {
                println!("Presence suppressed ({reason}).");
                return Ok(());
            }

            let mut resolver = MetadataResolver::new(
                cfg.metadata.lookup_enabled,
                cfg.metadata.cache_size,
                cfg.metadata.timeout_secs,
            );
            let mut meta_nsfw = false;
            if event.cover_url.is_none() || event.author.is_none() || cfg.privacy.block_nsfw {
                if let Some(meta) = resolver.resolve(&event.title).await {
                    meta_nsfw = meta.is_adult;
                    if event.author.is_none() {
                        event.author = meta.author;
                    }
                    if event.cover_url.is_none() {
                        event.cover_url = meta.cover_url;
                    }
                    if event.url.is_none() {
                        event.url = meta.site_url;
                    }
                }
            }
            if let Some(reason) = blocked_reason(&event, meta_nsfw, &cfg.privacy) {
                println!("Presence suppressed ({reason}).");
                return Ok(());
            }

            let app_id = if cfg.discord.client_id.trim().is_empty() {
                None
            } else {
                Some(cfg.discord.client_id.as_str())
            };
            let platform = match cfg.discord.transport {
                TransportKind::Headless | TransportKind::Auto => Some(cfg.discord.platform.as_str()),
                _ => None,
            };
            let activity = build_activity(&event, &cfg.presence, now_millis(), app_id, platform);
            let mut transport = Transport::from_config(&cfg, tok_path)?;
            transport.set_activity(&activity).await?;
            println!("Presence updated.");

            if stay_secs > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(stay_secs)) => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
                transport.disconnect().await;
            }
        }
        Commands::Clear => {
            let url = format!("http://{}/clear", cfg.server.bind);
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()?;
            let mut req = client.post(&url);
            if let Some(key) = cfg.server.api_key.as_deref().filter(|s| !s.is_empty()) {
                req = req.header("X-API-Key", key);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    println!("Cleared presence via optional HTTP server at {url}.");
                }
                Ok(resp) => {
                    anyhow::bail!("server returned {}", resp.status());
                }
                Err(_) => {
                    println!("No optional HTTP server running (in default `watch` mode, exiting Mihon clears presence automatically).");
                }
            }
        }
        Commands::Demo { send, json } => {
            let demo_event = ReadingEvent {
                title: "Chainsmoker Cat".to_string(),
                author: Some("Nyan Nyan Factory".to_string()),
                chapter: Some("30".to_string()),
                page: Some(2),
                total_pages: Some(4),
                cover_url: Some(
                    "https://s4.anilist.co/file/anilistcdn/media/manga/cover/medium/bx162552-WKi8h70EIdSX.jpg"
                        .to_string(),
                ),
                ..Default::default()
            };
            let app_id = if cfg.discord.client_id.trim().is_empty() {
                None
            } else {
                Some(cfg.discord.client_id.as_str())
            };
            let platform = match cfg.discord.transport {
                TransportKind::Headless | TransportKind::Auto => Some(cfg.discord.platform.as_str()),
                _ => None,
            };
            // Backdate start by 5 seconds to match the reference screenshot timer `0:05`.
            let activity = build_activity(
                &demo_event,
                &cfg.presence,
                now_millis().saturating_sub(5_000),
                app_id,
                platform,
            );
            if json {
                println!("{}", serde_json::to_string_pretty(&activity)?);
            } else {
                println!("{}", render_card_preview(&activity, &cfg.presence));
            }
            if send {
                let mut transport = Transport::from_config(&cfg, tok_path)?;
                transport.set_activity(&activity).await?;
                println!("Demo presence sent (press Ctrl-C to clear and exit)...");
                let _ = tokio::signal::ctrl_c().await;
                transport.disconnect().await;
            }
        }
        Commands::Status => {
            println!(
                "Config:      {} ({})",
                cfg_path.display(),
                if cfg_path.exists() { "found" } else { "defaults" }
            );
            println!("Transport:   {}", cfg.discord.transport.as_str());
            println!(
                "Activity:    {} {}",
                cfg.presence.activity_type.verb(),
                cfg.presence.activity_name
            );
            println!(
                "NSFW filter: {}",
                if cfg.privacy.block_nsfw { "enabled" } else { "disabled" }
            );
            println!(
                "Watch mode:  shell={:?}, source={:?}, clear_outside_reader={}",
                cfg.adb.shell, cfg.adb.reader_source, cfg.adb.clear_outside_reader
            );
            match load_tokens(&tok_path)? {
                Some(tok) => {
                    let rem = tok.expires_at.saturating_sub(now_secs());
                    println!(
                        "OAuth2:      authorized (expires in {}m, scope: {})",
                        rem / 60,
                        tok.scope
                    );
                }
                None => {
                    println!("OAuth2:      not authorized (run `mihon-rpc auth`, or uses desktop IPC fallback)");
                }
            }
            match crate::reader_source::ShellRunner::detect(&cfg.adb).await {
                Some(r) => println!("Device link: ready via `{}`", r.backend().as_str()),
                None => println!("Device link: no device detected (connect ADB, Shizuku `rish`, or root `su`)"),
            }
        }
    }

    Ok(())
}
