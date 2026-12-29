use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8765/callback";
pub const DEFAULT_MIHON_ICON_URL: &str =
    "https://avatars.githubusercontent.com/u/156513628?s=280&v=4";
pub const DEFAULT_ACTIVITY_NAME: &str = "Reading in Mihon";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub discord: DiscordConfig,
    pub presence: PresenceConfig,
    pub server: ServerConfig,
    pub metadata: MetadataConfig,
    pub privacy: PrivacyConfig,
    pub adb: AdbConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discord: DiscordConfig::default(),
            presence: PresenceConfig::default(),
            server: ServerConfig::default(),
            metadata: MetadataConfig::default(),
            privacy: PrivacyConfig::default(),
            adb: AdbConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscordConfig {
    /// Discord Application / Client ID from https://discord.com/developers/applications
    pub client_id: String,
    /// Optional OAuth2 client secret. Leave empty when "Public Client" + PKCE is enabled.
    pub client_secret: Option<String>,
    /// OAuth2 redirect URI registered in the Discord Developer Portal (only used during one-time `auth`).
    pub redirect_uri: String,
    /// Presence transport: "auto" (default: headless -> gateway fallback -> ipc),
    /// "headless", "gateway", "ipc", or "dry-run".
    pub transport: TransportKind,
    /// Activity platform reported in headless mode (e.g. "android", "desktop").
    pub platform: String,
    /// Refresh interval for Discord Headless Sessions (seconds). Sessions expire after 20 min (1200s).
    pub headless_refresh_secs: u64,
    /// Online status used only by the "gateway" transport ("online", "idle", "dnd", "invisible").
    pub gateway_status: String,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            client_secret: None,
            redirect_uri: DEFAULT_REDIRECT_URI.to_string(),
            transport: TransportKind::Auto,
            platform: "android".to_string(),
            headless_refresh_secs: 600,
            gateway_status: "online".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportKind {
    Auto,
    Headless,
    Gateway,
    Ipc,
    DryRun,
}

impl TransportKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TransportKind::Auto => "auto",
            TransportKind::Headless => "headless",
            TransportKind::Gateway => "gateway",
            TransportKind::Ipc => "ipc",
            TransportKind::DryRun => "dry-run",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PresenceConfig {
    /// Header text shown after the activity verb (e.g. "Watching Reading in Mihon").
    pub activity_name: String,
    /// Activity type: "watching" (3, TV icon + green timer like screenshot), "playing" (0),
    /// "listening" (2), or "competing" (5).
    pub activity_type: ActivityTypeConfig,
    /// Small circular badge image URL or uploaded Discord asset key.
    pub small_image: String,
    /// Hover text for the small circular badge.
    pub small_text: String,
    /// Separator between manga title and author in the details line.
    pub title_author_separator: String,
    /// Separator between chapter and page in the state line.
    pub chapter_page_separator: String,
    /// Keep the elapsed session timer running across chapters of the same manga.
    pub persist_timer_per_manga: bool,
    /// Optional clickable button label & URL (shown beneath the presence card when supported).
    pub button_label: Option<String>,
    pub button_url: Option<String>,
    /// Clear Discord presence automatically after this many seconds without updates (0 = never).
    pub idle_timeout_secs: u64,
}

impl Default for PresenceConfig {
    fn default() -> Self {
        Self {
            activity_name: DEFAULT_ACTIVITY_NAME.to_string(),
            activity_type: ActivityTypeConfig::Watching,
            small_image: DEFAULT_MIHON_ICON_URL.to_string(),
            small_text: "Mihon".to_string(),
            title_author_separator: " — ".to_string(),
            chapter_page_separator: " • ".to_string(),
            persist_timer_per_manga: true,
            button_label: None,
            button_url: None,
            idle_timeout_secs: 300,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityTypeConfig {
    Playing,
    Listening,
    Watching,
    Competing,
}

impl ActivityTypeConfig {
    pub fn discord_code(self) -> u8 {
        match self {
            ActivityTypeConfig::Playing => 0,
            ActivityTypeConfig::Listening => 2,
            ActivityTypeConfig::Watching => 3,
            ActivityTypeConfig::Competing => 5,
        }
    }

    pub fn verb(self) -> &'static str {
        match self {
            ActivityTypeConfig::Playing => "Playing",
            ActivityTypeConfig::Listening => "Listening to",
            ActivityTypeConfig::Watching => "Watching",
            ActivityTypeConfig::Competing => "Competing in",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Local address to listen on (use "0.0.0.0:4444" only with `api_key` set on a trusted LAN).
    pub bind: String,
    /// Optional shared secret expected in `X-API-Key` or `Authorization: Bearer <key>`.
    pub api_key: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:4444".to_string(),
            api_key: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MetadataConfig {
    /// Look up missing cover art, author, and NSFW status via AniList (with MangaDex fallback).
    pub lookup_enabled: bool,
    /// Maximum entries kept in memory cache.
    pub cache_size: usize,
    /// Request timeout for metadata lookups (seconds).
    pub timeout_secs: u64,
}

impl Default for MetadataConfig {
    fn default() -> Self {
        Self {
            lookup_enabled: true,
            cache_size: 128,
            timeout_secs: 6,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Hide (and clear) presence when a manga or source is flagged as NSFW.
    pub block_nsfw: bool,
    /// Case-insensitive substrings in source names that should never be published.
    pub blocked_sources: Vec<String>,
    /// Case-insensitive substrings in manga titles that should never be published.
    pub blocked_titles: Vec<String>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            block_nsfw: true,
            blocked_sources: vec![
                "nhentai".to_string(),
                "e-hentai".to_string(),
                "exhentai".to_string(),
                "hentai".to_string(),
                "hitomi".to_string(),
                "imhentai".to_string(),
                "pururin".to_string(),
            ],
            blocked_titles: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellBackend {
    /// Detect automatically: local `su` / `rish` (Termux on Android) or `adb` (USB / wireless).
    Auto,
    /// Desktop/remote Android Debug Bridge (`adb shell ...`).
    Adb,
    /// Direct root shell on Android (`su -c ...`).
    Su,
    /// Shizuku shell on Android (`rish -c ...`).
    Rish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReaderSourceMode {
    /// Try exact SQLite DB (`tachiyomi.db`) first, then fall back to UI hierarchy dump.
    Auto,
    /// Read Mihon's SQLite DB directly (requires root `su` or debuggable `run-as`).
    Db,
    /// Parse `uiautomator dump` XML nodes (works without root via ADB / Shizuku).
    Ui,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdbConfig {
    /// Watch Mihon directly and only run Discord RPC while Mihon's reader is open.
    pub enabled: bool,
    /// Shell execution backend: "auto", "adb", "su", or "rish" (Shizuku).
    pub shell: ShellBackend,
    /// Reading info extraction strategy: "auto" (db -> ui fallback), "db", or "ui".
    pub reader_source: ReaderSourceMode,
    /// Polling interval while Mihon is closed (seconds, gentle on battery).
    pub idle_poll_secs: u64,
    /// Polling interval while actively reading in Mihon (seconds).
    pub poll_secs: u64,
    /// Optional ADB device serial (empty = default connected device).
    pub serial: Option<String>,
    /// Clear Discord presence as soon as Mihon exits ReaderActivity (vs staying while browsing library).
    pub clear_outside_reader: bool,
    /// Android package names recognized as Mihon or compatible forks.
    pub packages: Vec<String>,
}

impl Default for AdbConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shell: ShellBackend::Auto,
            reader_source: ReaderSourceMode::Auto,
            idle_poll_secs: 4,
            poll_secs: 3,
            serial: None,
            clear_outside_reader: true,
            packages: vec![
                "app.mihon".to_string(),
                "app.mihon.debug".to_string(),
                "app.mihon.foss".to_string(),
                "eu.kanade.tachiyomi".to_string(),
                "eu.kanade.tachiyomi.sy".to_string(),
                "eu.kanade.tachiyomi.j2k".to_string(),
                "app.komikku".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenStore {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix timestamp (seconds) when `access_token` expires.
    pub expires_at: u64,
    #[serde(default)]
    pub scope: String,
}

impl TokenStore {
    pub fn is_expiring_soon(&self, now_secs: u64) -> bool {
        now_secs.saturating_add(120) >= self.expires_at
    }
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mihon-rpc")
}

pub fn default_config_path() -> PathBuf {
    default_config_dir().join("config.toml")
}

pub fn tokens_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_dir)
        .join("tokens.json")
}

pub fn load_config(path: &Path) -> Result<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    let cfg: Config = toml::from_str(&raw)
        .with_context(|| format!("failed to parse config file {}", path.display()))?;
    Ok(cfg)
}

pub fn write_default_config(path: &Path, force: bool) -> Result<bool> {
    if path.exists() && !force {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let rendered = toml::to_string_pretty(&Config::default())
        .context("failed to serialize default config")?;
    let content = format!(
        "# mihon-rpc configuration\n\
         # Edit discord.client_id after creating an app at https://discord.com/developers/applications\n\
         # Then run: mihon-rpc auth\n\n{rendered}"
    );
    fs::write(path, content)
        .with_context(|| format!("failed to write config file {}", path.display()))?;
    Ok(true)
}

pub fn load_tokens(path: &Path) -> Result<Option<TokenStore>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read tokens file {}", path.display()))?;
    let store: TokenStore = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse tokens file {}", path.display()))?;
    Ok(Some(store))
}

pub fn save_tokens(path: &Path, store: &TokenStore) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let raw = serde_json::to_string_pretty(store).context("failed to serialize tokens")?;
    fs::write(path, raw)
        .with_context(|| format!("failed to write tokens file {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
