use serde::{Deserialize, Serialize};

use crate::config::{PresenceConfig, PrivacyConfig};
use crate::util::{format_elapsed, now_millis, truncate_chars};

/// Incoming reading state sent from Mihon/bridge/CLI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReadingEvent {
    /// Manga title, e.g. "Chainsmoker Cat".
    pub title: String,
    /// Author / creator name, e.g. "Nyan Nyan Factory".
    #[serde(default)]
    pub author: Option<String>,
    /// Chapter label or number, e.g. "30" or "Chapter 30".
    #[serde(default)]
    pub chapter: Option<String>,
    /// Current page number (1-indexed), e.g. 2.
    #[serde(default)]
    pub page: Option<u32>,
    /// Total pages in the chapter, e.g. 4.
    #[serde(default)]
    pub total_pages: Option<u32>,
    /// Direct cover image URL (https://...). If absent, metadata lookup can fetch it.
    #[serde(default)]
    pub cover_url: Option<String>,
    /// Mihon extension/source name, used for NSFW blocklist matching.
    #[serde(default)]
    pub source: Option<String>,
    /// Explicit NSFW flag (e.g. from Mihon/fork/extension).
    #[serde(default)]
    pub nsfw: bool,
    /// Optional explicit reading session start time (Unix milliseconds).
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    /// Optional override URL for the large image / button link (e.g. AniList / MangaDex page).
    #[serde(default)]
    pub url: Option<String>,
}

/// Normalized Discord Rich Presence activity matching the reference layout.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityPayload {
    pub name: String,
    #[serde(rename = "type")]
    pub activity_type: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<ActivityTimestamps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<ActivityAssets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buttons: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ActivityMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityTimestamps {
    pub start: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityAssets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityMetadata {
    pub button_urls: Vec<String>,
}

/// Checks whether a reading event should be suppressed by privacy/NSFW settings.
pub fn blocked_reason(event: &ReadingEvent, meta_nsfw: bool, privacy: &PrivacyConfig) -> Option<String> {
    if !privacy.block_nsfw {
        return None;
    }
    if event.nsfw {
        return Some("event marked as NSFW".to_string());
    }
    if meta_nsfw {
        return Some("metadata flagged as NSFW/adult".to_string());
    }
    if let Some(source) = &event.source {
        let lower = source.to_lowercase();
        for pat in &privacy.blocked_sources {
            if !pat.is_empty() && lower.contains(&pat.to_lowercase()) {
                return Some(format!("source matches blocked pattern '{pat}'"));
            }
        }
    }
    let title_lower = event.title.to_lowercase();
    for pat in &privacy.blocked_titles {
        if !pat.is_empty() && title_lower.contains(&pat.to_lowercase()) {
            return Some(format!("title matches blocked pattern '{pat}'"));
        }
    }
    None
}

/// Normalizes chapter text so "30" -> "Chapter 30" while keeping "Chapter 30" or "Ch. 30" clean.
pub fn format_chapter(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("chapter") || lower.starts_with("vol") || lower.starts_with("prologue") || lower.starts_with("epilogue") || lower.starts_with("extra") || lower.starts_with("oneshot") {
        return trimmed.to_string();
    }
    if let Some(rest) = lower.strip_prefix("ch.").or_else(|| lower.strip_prefix("ch ")) {
        let offset = trimmed.len() - rest.len();
        let num = trimmed[offset..].trim();
        if !num.is_empty() {
            return format!("Chapter {num}");
        }
    }
    // Plain numeric chapter like "30" or "30.5"
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
    {
        return format!("Chapter {trimmed}");
    }
    trimmed.to_string()
}

/// Format the state line: `Chapter 30 • Page 2/4`
pub fn format_state(
    chapter: Option<&str>,
    page: Option<u32>,
    total_pages: Option<u32>,
    sep: &str,
) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    if let Some(ch) = chapter {
        let formatted = format_chapter(ch);
        if !formatted.is_empty() {
            parts.push(formatted);
        }
    }
    if let Some(p) = page {
        if p > 0 {
            if let Some(total) = total_pages.filter(|t| *t > 0) {
                parts.push(format!("Page {p}/{total}"));
            } else {
                parts.push(format!("Page {p}"));
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(truncate_chars(&parts.join(sep), 128))
    }
}

/// Format the details line: `Chainsmoker Cat — Nyan Nyan Factory`
pub fn format_details(title: &str, author: Option<&str>, sep: &str) -> String {
    let t = title.trim();
    match author.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => truncate_chars(&format!("{t}{sep}{a}"), 128),
        None => truncate_chars(t, 128),
    }
}

/// Builds a Discord Rich Presence `ActivityPayload` styled after the reference image.
pub fn build_activity(
    event: &ReadingEvent,
    cfg: &PresenceConfig,
    session_start_ms: u64,
    application_id: Option<&str>,
    platform: Option<&str>,
) -> ActivityPayload {
    let details = format_details(
        &event.title,
        event.author.as_deref(),
        &cfg.title_author_separator,
    );
    let state = format_state(
        event.chapter.as_deref(),
        event.page,
        event.total_pages,
        &cfg.chapter_page_separator,
    );

    let small_image = {
        let s = cfg.small_image.trim();
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    };
    let small_text = {
        let s = cfg.small_text.trim();
        if s.is_empty() {
            None
        } else {
            Some(truncate_chars(s, 128))
        }
    };

    let assets = Some(ActivityAssets {
        large_image: event.cover_url.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        large_text: Some(truncate_chars(event.title.trim(), 128)),
        small_image,
        small_text,
    });

    let (buttons, metadata) = match (&cfg.button_label, cfg.button_url.as_deref().or(event.url.as_deref())) {
        (Some(label), Some(url)) if !label.trim().is_empty() && url.starts_with("http") => (
            Some(vec![truncate_chars(label.trim(), 32)]),
            Some(ActivityMetadata {
                button_urls: vec![url.to_string()],
            }),
        ),
        _ => (None, None),
    };

    ActivityPayload {
        name: truncate_chars(&cfg.activity_name, 128),
        activity_type: cfg.activity_type.discord_code(),
        details: Some(details),
        state,
        timestamps: Some(ActivityTimestamps {
            start: session_start_ms,
        }),
        assets,
        buttons,
        metadata,
        application_id: application_id.filter(|s| !s.is_empty()).map(str::to_string),
        platform: platform.filter(|s| !s.is_empty()).map(str::to_string),
    }
}

/// Renders a compact ASCII preview mirroring Discord's Rich Presence card layout.
pub fn render_card_preview(activity: &ActivityPayload, cfg: &PresenceConfig) -> String {
    let verb = cfg.activity_type.verb();
    let header = format!("{verb} {}", activity.name);
    let details = activity.details.as_deref().unwrap_or("");
    let state = activity.state.as_deref().unwrap_or("");
    let elapsed_secs = activity
        .timestamps
        .as_ref()
        .map(|ts| now_millis().saturating_sub(ts.start) / 1000)
        .unwrap_or(0);
    let timer = format_elapsed(elapsed_secs);
    let cover_hint = activity
        .assets
        .as_ref()
        .and_then(|a| a.large_image.as_deref())
        .map(|u| truncate_chars(u, 48))
        .unwrap_or_else(|| "(no cover)".to_string());

    format!(
        "┌──────────────────────────────────────────────────────────────┐\n\
         │ {header:<60} │\n\
         │                                                              │\n\
         │ ┌────────┐  {details:<48} │\n\
         │ │ Cover  │  {state:<48} │\n\
         │ │   [み] │  ▶ {timer:<46} │\n\
         │ └────────┘                                                   │\n\
         │   img: {cover_hint:<53} │\n\
         └──────────────────────────────────────────────────────────────┘"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_matches_reference_screenshot() {
        let event = ReadingEvent {
            title: "Chainsmoker Cat".to_string(),
            author: Some("Nyan Nyan Factory".to_string()),
            chapter: Some("30".to_string()),
            page: Some(2),
            total_pages: Some(4),
            cover_url: Some("https://example.com/cover.jpg".to_string()),
            ..Default::default()
        };
        let cfg = PresenceConfig::default();
        let activity = build_activity(&event, &cfg, 1_700_000_000_000, Some("123456"), Some("android"));
        assert_eq!(activity.activity_type, 3);
        assert_eq!(activity.name, "Reading in Mihon");
        assert_eq!(activity.details.as_deref(), Some("Chainsmoker Cat — Nyan Nyan Factory"));
        assert_eq!(activity.state.as_deref(), Some("Chapter 30 • Page 2/4"));
        assert_eq!(
            activity.assets.as_ref().and_then(|a| a.small_text.as_deref()),
            Some("Mihon")
        );
    }

    #[test]
    fn test_format_chapter_variants() {
        assert_eq!(format_chapter("30"), "Chapter 30");
        assert_eq!(format_chapter("30.5"), "Chapter 30.5");
        assert_eq!(format_chapter("Ch. 12"), "Chapter 12");
        assert_eq!(format_chapter("Chapter 7 - Title"), "Chapter 7 - Title");
        assert_eq!(format_chapter("Prologue"), "Prologue");
    }

    #[test]
    fn test_nsfw_blocking() {
        let privacy = PrivacyConfig::default();
        let e1 = ReadingEvent {
            title: "Safe Manga".into(),
            source: Some("nHentai".into()),
            ..Default::default()
        };
        assert!(blocked_reason(&e1, false, &privacy).is_some());

        let e2 = ReadingEvent {
            title: "Safe Manga".into(),
            ..Default::default()
        };
        assert!(blocked_reason(&e2, true, &privacy).is_some());
        assert!(blocked_reason(&e2, false, &privacy).is_none());
    }
}
