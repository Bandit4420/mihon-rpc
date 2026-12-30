use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::config::{save_tokens, DiscordConfig, TokenStore};
use crate::util::{now_secs, percent_decode, percent_encode};

const DISCORD_AUTH_URL: &str = "https://discord.com/oauth2/authorize";
const DISCORD_TOKEN_URL: &str = "https://discord.com/api/v10/oauth2/token";
pub const OAUTH_SCOPE: &str = "openid sdk.social_layer_presence";

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
    #[serde(default)]
    scope: String,
}

fn default_expires_in() -> u64 {
    604_800
}

pub fn generate_pkce_pair() -> Result<(String, String)> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw)
        .map_err(|e| anyhow::anyhow!("failed to generate random PKCE verifier: {e}"))?;
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    Ok((verifier, challenge))
}

pub fn generate_state() -> Result<String> {
    let mut raw = [0u8; 16];
    getrandom::getrandom(&mut raw)
        .map_err(|e| anyhow::anyhow!("failed to generate random OAuth state: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

pub fn build_authorize_url(cfg: &DiscordConfig, code_challenge: &str, state: &str) -> String {
    format!(
        "{DISCORD_AUTH_URL}?response_type=code&client_id={}&scope={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256&prompt=consent",
        percent_encode(cfg.client_id.trim()),
        percent_encode(OAUTH_SCOPE),
        percent_encode(cfg.redirect_uri.trim()),
        percent_encode(state),
        percent_encode(code_challenge),
    )
}

/// Runs the interactive OAuth2 PKCE login flow and persists tokens to `token_path`.
pub async fn run_oauth_login(
    cfg: &DiscordConfig,
    token_path: &Path,
    manual: bool,
) -> Result<TokenStore> {
    if cfg.client_id.trim().is_empty() {
        bail!(
            "discord.client_id is empty. Run `mihon-rpc init`, set discord.client_id in config.toml, \
             enable Public Client + add redirect URI `{}` in Discord Developer Portal, then retry.",
            cfg.redirect_uri
        );
    }

    let (verifier, challenge) = generate_pkce_pair()?;
    let state = generate_state()?;
    let auth_url = build_authorize_url(cfg, &challenge, &state);

    println!("Open this URL in your browser to authorize mihon-rpc:\n");
    println!("  {auth_url}\n");

    let (code, returned_state) = if manual {
        println!("After approving, paste the full redirected URL (or just the `code` value):");
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("failed to read pasted URL/code")?;
        extract_code_from_input(line.trim())?
    } else {
        let listen_addr = parse_loopback_addr(&cfg.redirect_uri)?;
        println!("Waiting for OAuth2 callback on http://{listen_addr} ...");
        listen_for_callback(&listen_addr).await?
    };

    if let Some(st) = returned_state {
        if st != state {
            bail!("OAuth2 state mismatch — aborting for safety");
        }
    }

    let store = exchange_code(cfg, &code, &verifier).await?;
    save_tokens(token_path, &store)?;
    println!("Saved OAuth2 tokens to {} (mode 0600).", token_path.display());
    Ok(store)
}

pub async fn exchange_code(
    cfg: &DiscordConfig,
    code: &str,
    code_verifier: &str,
) -> Result<TokenStore> {
    let mut form = format!(
        "grant_type=authorization_code&client_id={}&code={}&redirect_uri={}&code_verifier={}",
        percent_encode(cfg.client_id.trim()),
        percent_encode(code),
        percent_encode(cfg.redirect_uri.trim()),
        percent_encode(code_verifier),
    );
    if let Some(secret) = cfg.client_secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        form.push_str("&client_secret=");
        form.push_str(&percent_encode(secret));
    }

    post_token_form(&form, None).await
}

pub async fn refresh_tokens(
    cfg: &DiscordConfig,
    current: &TokenStore,
) -> Result<TokenStore> {
    let refresh_token = current
        .refresh_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .context("no refresh_token available — run `mihon-rpc auth` again")?;

    let mut form = format!(
        "grant_type=refresh_token&client_id={}&refresh_token={}",
        percent_encode(cfg.client_id.trim()),
        percent_encode(refresh_token),
    );
    if let Some(secret) = cfg.client_secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        form.push_str("&client_secret=");
        form.push_str(&percent_encode(secret));
    }

    post_token_form(&form, Some(refresh_token.to_string())).await
}

async fn post_token_form(form: &str, fallback_refresh: Option<String>) -> Result<TokenStore> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("mihon-rpc/0.1")
        .build()?;
    let resp = http
        .post(DISCORD_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form.to_string())
        .send()
        .await
        .context("failed to contact Discord OAuth2 token endpoint")?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("Discord OAuth2 token request failed ({status}): {text}");
    }
    let parsed: OAuthTokenResponse =
        serde_json::from_str(&text).context("invalid JSON from Discord OAuth2 token endpoint")?;

    Ok(TokenStore {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token.or(fallback_refresh),
        expires_at: now_secs().saturating_add(parsed.expires_in),
        scope: parsed.scope,
    })
}

fn parse_loopback_addr(redirect_uri: &str) -> Result<String> {
    let rest = redirect_uri
        .strip_prefix("http://")
        .context("redirect_uri must start with http:// for automatic callback listener; use --manual otherwise")?;
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() {
        bail!("invalid redirect_uri host:port: {redirect_uri}");
    }
    Ok(host_port.to_string())
}

async fn listen_for_callback(addr: &str) -> Result<(String, Option<String>)> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind OAuth2 callback listener on {addr}"))?;
    wait_for_callback(listener).await
}

/// Waits (5 minutes) for the browser redirect. Browsers may open spare
/// connections or ask for a favicon, so anything without `code`/`error` is skipped.
pub async fn wait_for_callback(listener: TcpListener) -> Result<(String, Option<String>)> {
    tokio::time::timeout(Duration::from_secs(300), accept_callback(listener))
        .await
        .context("timed out waiting for OAuth2 callback (5 minutes)")?
}

async fn accept_callback(listener: TcpListener) -> Result<(String, Option<String>)> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = [0u8; 4096];
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await;
        let n = match read {
            Ok(Ok(n)) => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");

        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let (code, state, error) = parse_query(query);

        let (status_line, body) = if code.is_some() {
            (
                "HTTP/1.1 200 OK",
                "<html><body style='font-family:sans-serif;text-align:center;padding:3rem;background:#1e1f22;color:#f2f3f5'>\
                 <h2>mihon-rpc authorized</h2><p>You can close this tab and go back.</p></body></html>",
            )
        } else {
            (
                "HTTP/1.1 400 Bad Request",
                "<html><body style='font-family:sans-serif;text-align:center;padding:3rem;background:#1e1f22;color:#f2f3f5'>\
                 <h2>Authorization failed</h2></body></html>",
            )
        };

        let resp = format!(
            "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;

        if let Some(err) = error {
            bail!("Discord returned OAuth2 error: {err}");
        }
        if let Some(code) = code {
            return Ok((code, state));
        }
    }
}

fn parse_query(query: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "code" => code = Some(percent_decode(v)),
                "state" => state = Some(percent_decode(v)),
                "error" => error = Some(percent_decode(v)),
                _ => {}
            }
        }
    }
    (code, state, error)
}

pub fn extract_code_from_input(input: &str) -> Result<(String, Option<String>)> {
    if input.is_empty() {
        bail!("empty OAuth2 code input");
    }
    if input.contains("code=") {
        let query = input.split_once('?').map(|(_, q)| q).unwrap_or(input);
        let (code, state, error) = parse_query(query);
        if let Some(err) = error {
            bail!("Discord returned OAuth2 error: {err}");
        }
        return Ok((code.context("no `code` parameter found")?, state));
    }
    Ok((input.to_string(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pkce_pair_shape() {
        let (verifier, challenge) = generate_pkce_pair().unwrap();
        assert!(verifier.len() >= 43);
        assert!(challenge.len() >= 43);
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        assert!(!challenge.contains('/'));
    }

    #[test]
    fn test_extract_code_manual() {
        let (c, s) = extract_code_from_input("http://127.0.0.1:8765/callback?code=abc123&state=xyz").unwrap();
        assert_eq!(c, "abc123");
        assert_eq!(s.as_deref(), Some("xyz"));

        let (c2, s2) = extract_code_from_input("rawcode99").unwrap();
        assert_eq!(c2, "rawcode99");
        assert_eq!(s2, None);
    }
}
