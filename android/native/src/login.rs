//! Discord OAuth2 PKCE login from the app: loopback redirect, with pasting the
//! redirected URL as a fallback.

use std::path::PathBuf;
use std::sync::Mutex;
use std::thread::JoinHandle;

use anyhow::{bail, Context, Result};
use mihon_rpc::auth::{
    build_authorize_url, exchange_code, extract_code_from_input, generate_pkce_pair,
    generate_state, wait_for_callback,
};
use mihon_rpc::config::{save_tokens, tokens_path, DiscordConfig};
use tokio::sync::oneshot;

use crate::engine::set_login_status;

#[derive(Clone)]
struct Attempt {
    cfg: DiscordConfig,
    token_path: PathBuf,
    verifier: String,
    state: String,
}

struct Pending {
    attempt: Attempt,
    cancel: oneshot::Sender<()>,
    listener: JoinHandle<()>,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn take_pending() -> Option<Attempt> {
    let pending = PENDING.lock().ok()?.take()?;
    let _ = pending.cancel.send(());
    // Wait for the port to be released.
    let _ = pending.listener.join();
    Some(pending.attempt)
}

async fn finish(a: &Attempt, code: &str, state: Option<String>) -> Result<()> {
    if state.is_some_and(|s| s != a.state) {
        bail!("state mismatch, start the login again");
    }
    let tokens = exchange_code(&a.cfg, code, &a.verifier).await?;
    save_tokens(&a.token_path, &tokens)?;
    Ok(())
}

fn report(result: Result<()>, on_success: fn()) {
    match result {
        Ok(()) => {
            set_login_status("Logged in to Discord");
            on_success();
        }
        Err(err) => set_login_status(format!("Login failed: {err}")),
    }
}

/// Starts listening for the redirect and returns the URL to open in a browser.
pub fn begin(dir: PathBuf, client_id: &str, on_success: fn()) -> Result<String> {
    if client_id.trim().is_empty() {
        bail!("Enter your Discord application ID first");
    }
    take_pending();

    let cfg = DiscordConfig {
        client_id: client_id.trim().to_string(),
        ..DiscordConfig::default()
    };
    let (verifier, challenge) = generate_pkce_pair()?;
    let state = generate_state()?;
    let url = build_authorize_url(&cfg, &challenge, &state);
    let attempt = Attempt {
        cfg,
        token_path: tokens_path(&dir.join("config.toml")),
        verifier,
        state,
    };

    // Bind before returning so the browser can't redirect too early.
    let socket = std::net::TcpListener::bind("127.0.0.1:8765")
        .context("port 8765 is busy, close whatever uses it")?;
    socket.set_nonblocking(true)?;

    let (cancel, cancelled) = oneshot::channel();
    let a = attempt.clone();
    let listener = std::thread::spawn(move || {
        let result = runtime().and_then(|rt| {
            rt.block_on(async {
                let socket = tokio::net::TcpListener::from_std(socket)?;
                let (code, st) = tokio::select! {
                    r = wait_for_callback(socket) => r?,
                    _ = cancelled => return Ok(false),
                };
                finish(&a, &code, st).await.map(|()| true)
            })
        });
        match result {
            Ok(false) => {}
            other => report(other.map(|_| ()), on_success),
        }
    });

    *PENDING.lock().map_err(|_| anyhow::anyhow!("login lock poisoned"))? = Some(Pending {
        attempt,
        cancel,
        listener,
    });
    set_login_status("Waiting for Discord approval...");
    Ok(url)
}

/// Fallback: the user pastes the URL the browser was redirected to.
pub fn paste(input: String, on_success: fn()) {
    let Some(attempt) = take_pending() else {
        set_login_status("Tap \"Log in with Discord\" first");
        return;
    };
    set_login_status("Checking the code...");
    std::thread::spawn(move || {
        let result = runtime().and_then(|rt| {
            rt.block_on(async {
                let (code, state) = extract_code_from_input(input.trim())?;
                finish(&attempt, &code, state).await
            })
        });
        report(result, on_success);
    });
}
