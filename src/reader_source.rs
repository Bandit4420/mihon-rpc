use std::time::Duration;

use tokio::process::Command;

use crate::config::{AdbConfig, ReaderSourceMode, ShellBackend};
use crate::presence::ReadingEvent;

const UNIT_SEP: char = '\x1f';

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MihonState {
    Closed,
    InApp(String),
    InReader(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveBackend {
    Adb,
    Su,
    Rish,
}

impl ActiveBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            ActiveBackend::Adb => "adb",
            ActiveBackend::Su => "su",
            ActiveBackend::Rish => "rish",
        }
    }
}

/// Runs shell commands against the Android device running Mihon (via ADB, root `su`, or Shizuku `rish`).
#[derive(Debug, Clone)]
pub struct ShellRunner {
    backend: ActiveBackend,
    serial: Option<String>,
}

impl ShellRunner {
    pub async fn detect(cfg: &AdbConfig) -> Option<Self> {
        let serial = cfg
            .serial
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let candidates: &[ActiveBackend] = match cfg.shell {
            ShellBackend::Auto => &[ActiveBackend::Adb, ActiveBackend::Su, ActiveBackend::Rish],
            ShellBackend::Adb => &[ActiveBackend::Adb],
            ShellBackend::Su => &[ActiveBackend::Su],
            ShellBackend::Rish => &[ActiveBackend::Rish],
        };

        // On Android/Termux prefer local `su` / `rish` automatically when `adb` isn't attached.
        let ordered: Vec<ActiveBackend> = if cfg.shell == ShellBackend::Auto && is_android_env() {
            vec![ActiveBackend::Rish, ActiveBackend::Su, ActiveBackend::Adb]
        } else {
            candidates.to_vec()
        };

        for backend in ordered {
            let runner = Self {
                backend,
                serial: serial.clone(),
            };
            if runner.probe().await {
                return Some(runner);
            }
        }
        None
    }

    pub fn backend(&self) -> ActiveBackend {
        self.backend
    }

    async fn probe(&self) -> bool {
        match self.backend {
            ActiveBackend::Adb => self
                .run_shell("echo mihon-rpc-ok", Duration::from_secs(3))
                .await
                .map(|s| s.contains("mihon-rpc-ok"))
                .unwrap_or(false),
            ActiveBackend::Su => self
                .run_shell("id -u", Duration::from_secs(3))
                .await
                .map(|s| s.trim() == "0")
                .unwrap_or(false),
            ActiveBackend::Rish => self
                .run_shell("echo mihon-rpc-ok", Duration::from_secs(3))
                .await
                .map(|s| s.contains("mihon-rpc-ok"))
                .unwrap_or(false),
        }
    }

    pub async fn run_shell(&self, shell_cmd: &str, timeout: Duration) -> Option<String> {
        let mut cmd = match self.backend {
            ActiveBackend::Adb => {
                let mut c = Command::new("adb");
                if let Some(serial) = &self.serial {
                    c.arg("-s").arg(serial);
                }
                c.arg("shell").arg(shell_cmd);
                c
            }
            ActiveBackend::Su => {
                let mut c = Command::new("su");
                c.arg("-c").arg(shell_cmd);
                c
            }
            ActiveBackend::Rish => {
                let mut c = Command::new("rish");
                c.arg("-c").arg(shell_cmd);
                c
            }
        };

        cmd.kill_on_drop(true)
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null());

        let output = tokio::time::timeout(timeout, cmd.output())
            .await
            .ok()?
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn is_android_env() -> bool {
    std::env::var_os("ANDROID_ROOT").is_some()
        || std::env::var("PREFIX")
            .map(|p| p.contains("com.termux"))
            .unwrap_or(false)
}

/// Checks whether Mihon is currently closed, browsing library, or actively inside `ReaderActivity`.
pub async fn detect_mihon_state(runner: &ShellRunner, packages: &[String]) -> Option<MihonState> {
    let out = runner
        .run_shell("dumpsys activity activities", Duration::from_secs(4))
        .await?;
    Some(parse_mihon_state(&out, packages))
}

pub fn parse_mihon_state(dumpsys: &str, packages: &[String]) -> MihonState {
    for line in dumpsys.lines() {
        let trimmed = line.trim();
        let is_focus = trimmed.contains("topResumedActivity")
            || trimmed.contains("mResumedActivity")
            || trimmed.contains("ResumedActivity:");
        if !is_focus {
            continue;
        }
        if let Some(pkg) = packages.iter().find(|p| trimmed.contains(p.as_str())) {
            if trimmed.contains("ReaderActivity") {
                return MihonState::InReader(pkg.clone());
            }
            return MihonState::InApp(pkg.clone());
        }
    }
    MihonState::Closed
}

/// Extracts current reading info from an unmodified Mihon installation, remembering last known
/// title/chapter when the non-root reader toolbar auto-hides.
pub struct ReaderExtractor {
    mode: ReaderSourceMode,
    db_available: Option<bool>,
    last_title: Option<String>,
    last_chapter: Option<String>,
}

impl ReaderExtractor {
    pub fn new(mode: ReaderSourceMode) -> Self {
        Self {
            mode,
            db_available: None,
            last_title: None,
            last_chapter: None,
        }
    }

    pub fn reset_session(&mut self) {
        self.last_title = None;
        self.last_chapter = None;
    }

    pub async fn read(&mut self, runner: &ShellRunner, pkg: &str) -> Option<ReadingEvent> {
        // 1. Exact SQLite DB read (works with root `su` or debuggable `run-as`).
        if matches!(self.mode, ReaderSourceMode::Auto | ReaderSourceMode::Db)
            && self.db_available != Some(false)
        {
            match read_from_db(runner, pkg).await {
                Some(ev) => {
                    self.db_available = Some(true);
                    self.last_title = Some(ev.title.clone());
                    self.last_chapter = ev.chapter.clone();
                    return Some(ev);
                }
                None => {
                    // Cache negative probe only in Auto mode so we don't spawn failing sqlite3 calls every 3s.
                    if self.mode == ReaderSourceMode::Auto {
                        self.db_available = Some(false);
                    }
                }
            }
        }

        // 2. Non-root UI hierarchy dump fallback (works via ADB or Shizuku `rish`).
        if matches!(self.mode, ReaderSourceMode::Auto | ReaderSourceMode::Ui) {
            if let Some(mut ev) = read_from_ui(runner, self.last_title.as_deref(), self.last_chapter.as_deref()).await {
                if !ev.title.trim().is_empty() {
                    self.last_title = Some(ev.title.clone());
                } else if let Some(prev) = &self.last_title {
                    ev.title = prev.clone();
                }
                if ev.chapter.is_some() {
                    self.last_chapter = ev.chapter.clone();
                } else if let Some(prev) = &self.last_chapter {
                    ev.chapter = Some(prev.clone());
                }
                if !ev.title.trim().is_empty() {
                    return Some(ev);
                }
            }
        }

        None
    }
}

/// Modern 2026 Mihon SQLDelight query (`manga`, `chapter`, `history`, `source`).
const MODERN_DB_QUERY: &str = "\
SELECT \
  m.remote_title, \
  COALESCE(m.remote_author, ''), \
  COALESCE(m.remote_cover, ''), \
  COALESCE(c.remote_number, c.remote_name, ''), \
  COALESCE(c.user_last_page_read, 0), \
  COALESCE(s.name, ''), \
  COALESCE(m.remote_content_rating, 0), \
  COALESCE(m.remote_genre, '') \
FROM history h \
JOIN chapter c ON h.chapter_id = c.id \
JOIN manga m ON h.manga_id = m.id \
LEFT JOIN source s ON m.source_id = s.id \
WHERE h.read_at IS NOT NULL \
ORDER BY h.read_at DESC \
LIMIT 1;";

/// Legacy Tachiyomi / older Mihon / SY / J2K / Komikku SQLite query (`mangas`, `chapters`, `history`).
const LEGACY_DB_QUERY: &str = "\
SELECT \
  m.title, \
  COALESCE(m.author, ''), \
  COALESCE(m.thumbnail_url, ''), \
  CASE WHEN c.chapter_number >= 0 THEN CAST(c.chapter_number AS TEXT) ELSE c.name END, \
  COALESCE(c.last_page_read, 0), \
  CAST(m.source AS TEXT), \
  0, \
  COALESCE(m.genre, '') \
FROM history h \
JOIN chapters c ON h.chapter_id = c.id \
JOIN mangas m ON c.manga_id = m.id \
ORDER BY h.last_read DESC \
LIMIT 1;";

async fn read_from_db(runner: &ShellRunner, pkg: &str) -> Option<ReadingEvent> {
    if !is_safe_pkg(pkg) {
        return None;
    }
    let db_path = format!("/data/data/{pkg}/databases/tachiyomi.db");
    let modern_cmd = format!(
        "sqlite3 -readonly -noheader -separator $'\\x1f' {db_path} \"{MODERN_DB_QUERY}\" 2>/dev/null"
    );
    let modern_cmd_run_as = format!("run-as {pkg} {modern_cmd}");

    // Try direct (when running as root or adb root), then run-as (debuggable builds).
    let out = match runner.run_shell(&modern_cmd, Duration::from_secs(4)).await {
        Some(s) if !s.trim().is_empty() => Some(s),
        _ => runner.run_shell(&modern_cmd_run_as, Duration::from_secs(4)).await,
    };
    if let Some(line) = out.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ev) = parse_db_row(line) {
            return Some(ev);
        }
    }

    // Fallback to legacy Tachiyomi/fork schema.
    let legacy_cmd = format!(
        "sqlite3 -readonly -noheader -separator $'\\x1f' {db_path} \"{LEGACY_DB_QUERY}\" 2>/dev/null"
    );
    let legacy_cmd_run_as = format!("run-as {pkg} {legacy_cmd}");
    let out = match runner.run_shell(&legacy_cmd, Duration::from_secs(4)).await {
        Some(s) if !s.trim().is_empty() => Some(s),
        _ => runner.run_shell(&legacy_cmd_run_as, Duration::from_secs(4)).await,
    };
    out.as_deref().and_then(parse_db_row)
}

fn is_safe_pkg(pkg: &str) -> bool {
    !pkg.is_empty()
        && pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

/// Parses a unit-separator-delimited SQLite row into a `ReadingEvent`.
/// Columns: title, author, cover, chapter, last_page_read (0-indexed), source, content_rating, genre.
pub fn parse_db_row(row: &str) -> Option<ReadingEvent> {
    let line = row.lines().find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = line.split(UNIT_SEP).collect();
    if cols.len() < 5 {
        return None;
    }
    let title = cols[0].trim();
    if title.is_empty() {
        return None;
    }
    let author = non_empty(cols[1]);
    let cover_url = non_empty(cols[2]).filter(|u| u.starts_with("http"));
    let chapter = non_empty(cols[3]);
    let last_page_zero = cols[4].trim().parse::<u32>().ok();
    let page = last_page_zero.map(|p| p.saturating_add(1));
    let source = cols.get(5).and_then(|s| non_empty(s));
    let content_rating = cols
        .get(6)
        .and_then(|s| s.trim().parse::<u8>().ok())
        .unwrap_or(0);
    let genre_lower = cols
        .get(7)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // Mihon ContentRating::Adults = 3; also catch explicit adult genres.
    let nsfw = content_rating >= 3
        || genre_lower.contains("hentai")
        || genre_lower.contains("erotica")
        || genre_lower.contains("pornographic")
        || genre_lower.contains("adult")
        || genre_lower.contains("smut");

    Some(ReadingEvent {
        title: title.to_string(),
        author,
        chapter,
        page,
        total_pages: None,
        cover_url,
        source,
        nsfw,
        started_at_ms: None,
        url: None,
    })
}

async fn read_from_ui(
    runner: &ShellRunner,
    prev_title: Option<&str>,
    prev_chapter: Option<&str>,
) -> Option<ReadingEvent> {
    let xml = runner
        .run_shell("uiautomator dump /dev/tty 2>/dev/null", Duration::from_secs(6))
        .await?;
    parse_ui_dump(&xml, prev_title, prev_chapter)
}

/// Parses Android `uiautomator dump` XML from Mihon's Jetpack Compose reader screen.
///
/// Works with both toolbar hidden (extracting the `2/4` page indicator) and toolbar visible
/// (extracting manga title, chapter title, and page indicator).
pub fn parse_ui_dump(
    xml: &str,
    prev_title: Option<&str>,
    prev_chapter: Option<&str>,
) -> Option<ReadingEvent> {
    parse_ui_texts(&extract_xml_text_nodes(xml), prev_title, prev_chapter)
}

/// Same as `parse_ui_dump`, for text already pulled off the screen (Android app).
pub fn parse_ui_texts(
    texts: &[String],
    prev_title: Option<&str>,
    prev_chapter: Option<&str>,
) -> Option<ReadingEvent> {
    if texts.is_empty() {
        return None;
    }

    let mut page: Option<u32> = None;
    let mut total_pages: Option<u32> = None;
    let mut chapter: Option<String> = None;
    let mut title_candidates: Vec<String> = Vec::new();

    for raw in texts {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        if page.is_none() {
            if let Some((p, t)) = parse_page_indicator(s) {
                page = Some(p);
                total_pages = Some(t);
                continue;
            }
        }
        if chapter.is_none() && looks_like_chapter(s) {
            chapter = Some(s.to_string());
            continue;
        }
        if is_noise_ui_text(s) {
            continue;
        }
        title_candidates.push(s.to_string());
    }

    let title = title_candidates
        .into_iter()
        .next()
        .or_else(|| prev_title.map(str::to_string))
        .unwrap_or_default();

    let chapter = chapter.or_else(|| prev_chapter.map(str::to_string));

    if title.is_empty() && page.is_none() && chapter.is_none() {
        return None;
    }

    Some(ReadingEvent {
        title,
        chapter,
        page,
        total_pages,
        ..Default::default()
    })
}

fn extract_xml_text_nodes(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for attr in ["text=\"", "content-desc=\""] {
        let mut rest = xml;
        while let Some(idx) = rest.find(attr) {
            rest = &rest[idx + attr.len()..];
            if let Some(end) = rest.find('"') {
                let raw = &rest[..end];
                if !raw.is_empty() {
                    out.push(unescape_xml(raw));
                }
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Parses `"2/4"`, `"2 / 4"`, or `"Page 2 of 4"`.
pub fn parse_page_indicator(s: &str) -> Option<(u32, u32)> {
    let trimmed = s.trim();
    if let Some((a, b)) = trimmed.split_once('/') {
        let p = a.trim().parse::<u32>().ok()?;
        let t = b.trim().parse::<u32>().ok()?;
        if p > 0 && t >= p && t <= 9999 {
            return Some((p, t));
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("page ") {
        if let Some((a, b)) = rest.split_once(" of ") {
            let p = a.trim().parse::<u32>().ok()?;
            let t = b.trim().parse::<u32>().ok()?;
            if p > 0 && t >= p && t <= 9999 {
                return Some((p, t));
            }
        }
    }
    None
}

fn looks_like_chapter(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("chapter ")
        || lower.starts_with("ch.")
        || lower.starts_with("ch ")
        || lower.starts_with("vol.")
        || lower.starts_with("volume ")
        || lower.starts_with("episode ")
        || lower.starts_with("ep.")
        || lower == "prologue"
        || lower == "epilogue"
        || lower == "oneshot"
}

fn is_noise_ui_text(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "back"
            | "navigate up"
            | "more options"
            | "open in webview"
            | "bookmark"
            | "remove bookmark"
            | "share"
            | "save"
            | "settings"
            | "reading mode"
            | "rotation"
            | "crop borders"
            | "chapter list"
            | "previous chapter"
            | "next chapter"
            | "mihon"
            | "auto scroll"
            | "pause"
            | "play"
    ) {
        return true;
    }
    // Pure numbers (battery %, seekbar position) or clock times (09:30).
    if s.chars().all(|c| c.is_ascii_digit() || c == '%' || c == ':' || c == ' ') {
        return true;
    }
    false
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_mihon_state() {
        let pkgs = vec!["app.mihon".to_string(), "app.komikku".to_string()];
        let reader = "topResumedActivity=ActivityRecord{12 u0 app.mihon/eu.kanade.tachiyomi.ui.reader.ReaderActivity t7}";
        assert_eq!(parse_mihon_state(reader, &pkgs), MihonState::InReader("app.mihon".into()));

        let main = "mResumedActivity: ActivityRecord{12 u0 app.mihon/eu.kanade.tachiyomi.ui.main.MainActivity t7}";
        assert_eq!(parse_mihon_state(main, &pkgs), MihonState::InApp("app.mihon".into()));

        let launcher = "topResumedActivity=ActivityRecord{12 u0 com.android.launcher/.Launcher t1}";
        assert_eq!(parse_mihon_state(launcher, &pkgs), MihonState::Closed);
    }

    #[test]
    fn test_parse_modern_db_row_safe_and_nsfw() {
        let safe = "Chainsmoker Cat\x1fNyan Nyan Factory\x1fhttps://example.com/c.jpg\x1f30\x1f1\x1fMangaDex\x1f0\x1fComedy,Slice of Life";
        let ev = parse_db_row(safe).unwrap();
        assert_eq!(ev.title, "Chainsmoker Cat");
        assert_eq!(ev.author.as_deref(), Some("Nyan Nyan Factory"));
        assert_eq!(ev.chapter.as_deref(), Some("30"));
        assert_eq!(ev.page, Some(2));
        assert_eq!(ev.source.as_deref(), Some("MangaDex"));
        assert!(!ev.nsfw);

        let nsfw = "Some Title\x1fAuthor\x1f\x1f1\x1f0\x1fSrc\x1f3\x1fRomance";
        assert!(parse_db_row(nsfw).unwrap().nsfw);

        let nsfw_genre = "Other\x1fAuthor\x1f\x1f5\x1f0\x1fSrc\x1f0\x1fDrama, Hentai";
        assert!(parse_db_row(nsfw_genre).unwrap().nsfw);
    }

    #[test]
    fn test_parse_ui_dump_toolbar_visible_and_hidden() {
        let xml_visible = r#"<hierarchy>
            <node text="Back" />
            <node text="Chainsmoker Cat" />
            <node text="Chapter 30" />
            <node text="2/4" />
            <node content-desc="Bookmark" />
        </hierarchy>"#;
        let ev = parse_ui_dump(xml_visible, None, None).unwrap();
        assert_eq!(ev.title, "Chainsmoker Cat");
        assert_eq!(ev.chapter.as_deref(), Some("Chapter 30"));
        assert_eq!(ev.page, Some(2));
        assert_eq!(ev.total_pages, Some(4));

        // Toolbar auto-hidden: only page counter remains visible -> keep previous title/chapter.
        let xml_hidden = r#"<hierarchy><node text="3 / 4" /></hierarchy>"#;
        let ev2 = parse_ui_dump(xml_hidden, Some("Chainsmoker Cat"), Some("Chapter 30")).unwrap();
        assert_eq!(ev2.title, "Chainsmoker Cat");
        assert_eq!(ev2.chapter.as_deref(), Some("Chapter 30"));
        assert_eq!(ev2.page, Some(3));
        assert_eq!(ev2.total_pages, Some(4));
    }

    #[test]
    fn test_parse_page_indicator_variants() {
        assert_eq!(parse_page_indicator("2/4"), Some((2, 4)));
        assert_eq!(parse_page_indicator(" 12 / 34 "), Some((12, 34)));
        assert_eq!(parse_page_indicator("Page 5 of 20"), Some((5, 20)));
        assert_eq!(parse_page_indicator("09:30"), None);
        assert_eq!(parse_page_indicator("10/2"), None);
    }
}
