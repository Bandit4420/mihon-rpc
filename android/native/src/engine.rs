//! Android-side state: turns screen text into reading events and publishes
//! them through the same `PresenceSession` the CLI uses.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use mihon_rpc::config::{load_config, load_tokens, tokens_path};
use mihon_rpc::presence::ReadingEvent;
use mihon_rpc::reader_source::{parse_page_indicator, parse_ui_texts};
use mihon_rpc::session::{Outcome, PresenceSession};
use mihon_rpc::util::now_secs;
use tokio::sync::mpsc;

const RETRY_SECS: u64 = 30;

/// Content descriptions that only exist while Mihon's reader toolbar is open.
const TOOLBAR_MARKERS: [&str; 5] = [
    "navigate up",
    "bookmark",
    "reading mode",
    "rotation",
    "crop borders",
];

pub enum Cmd {
    Configure {
        dir: PathBuf,
        client_id: String,
        block_nsfw: bool,
    },
    /// Visible texts and content descriptions of the reader screen.
    Screen {
        texts: Vec<String>,
        descs: Vec<String>,
    },
    /// User is away (other app, lock screen): hide, but remember the manga.
    Pause,
    /// User left the reader: hide and forget.
    Close,
}

#[derive(Default)]
pub struct Reader {
    current: Option<ReadingEvent>,
}

impl Reader {
    pub fn current(&self) -> Option<&ReadingEvent> {
        self.current.as_ref()
    }

    pub fn reset(&mut self) {
        self.current = None;
    }

    /// Titles are only trusted while the toolbar is open. With it closed the
    /// screen may show chapter-transition text that looks like a title.
    pub fn update(&mut self, texts: &[String], descs: &[String]) {
        let toolbar = descs.iter().any(|d| {
            let d = d.to_ascii_lowercase();
            TOOLBAR_MARKERS.iter().any(|m| d.contains(m))
        });

        if !toolbar {
            if let Some(ev) = self.current.as_mut() {
                if let Some((p, t)) = texts.iter().find_map(|s| parse_page_indicator(s)) {
                    ev.page = Some(p);
                    ev.total_pages = Some(t);
                }
            }
            return;
        }

        let Some(mut ev) = parse_ui_texts(texts, None, None) else {
            return;
        };
        if ev.title.is_empty() {
            return;
        }
        // Chapter names like "#30" don't look like chapters; the toolbar puts
        // the chapter right under the title, so take the next line.
        if ev.chapter.is_none() {
            ev.chapter = texts
                .iter()
                .map(|s| s.trim())
                .skip_while(|s| *s != ev.title)
                .nth(1)
                .filter(|s| !s.is_empty() && !s.chars().all(|c| c.is_ascii_digit()))
                .filter(|s| parse_page_indicator(s).is_none())
                .map(str::to_string);
        }
        if let Some(prev) = &self.current {
            if prev.title == ev.title {
                if ev.chapter.is_none() {
                    ev.chapter = prev.chapter.clone();
                }
                if ev.page.is_none() && ev.chapter == prev.chapter {
                    ev.page = prev.page;
                    ev.total_pages = prev.total_pages;
                }
            }
        }
        self.current = Some(ev);
    }
}

#[derive(Default)]
struct Status {
    login: String,
    reading: String,
}

fn status() -> &'static Mutex<Status> {
    static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();
    STATUS.get_or_init(Default::default)
}

pub fn set_login_status(s: impl Into<String>) {
    if let Ok(mut st) = status().lock() {
        st.login = s.into();
    }
}

fn set_reading_status(s: impl Into<String>) {
    if let Ok(mut st) = status().lock() {
        st.reading = s.into();
    }
}

pub fn status_text() -> String {
    let Ok(st) = status().lock() else {
        return String::new();
    };
    [st.login.as_str(), st.reading.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
}

struct Settings {
    dir: PathBuf,
    client_id: String,
    block_nsfw: bool,
}

fn open_session(s: &Settings) -> anyhow::Result<Option<PresenceSession>> {
    let cfg_path = s.dir.join("config.toml");
    let tok_path = tokens_path(&cfg_path);
    if load_tokens(&tok_path)?.is_none() {
        return Ok(None);
    }
    let mut cfg = load_config(&cfg_path)?;
    cfg.discord.client_id = s.client_id.clone();
    cfg.privacy.block_nsfw = s.block_nsfw;
    PresenceSession::new(cfg, tok_path).map(Some)
}

/// The worker loop. Must be driven by one long-lived runtime so the Gateway
/// task keeps running between commands.
pub async fn run(mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let mut settings: Option<Settings> = None;
    let mut session: Option<PresenceSession> = None;
    let mut reader = Reader::default();
    let mut retry_at = 0;

    while let Some(first) = rx.recv().await {
        // Read every queued screen, but publish only the latest state.
        let mut next = Some(first);
        let mut publish = false;
        while let Some(cmd) = next {
            match cmd {
                Cmd::Configure {
                    dir,
                    client_id,
                    block_nsfw,
                } => {
                    if let Some(s) = session.as_mut() {
                        s.clear().await;
                    }
                    session = None;
                    retry_at = 0;
                    settings = Some(Settings {
                        dir,
                        client_id,
                        block_nsfw,
                    });
                }
                Cmd::Screen { texts, descs } => {
                    reader.update(&texts, &descs);
                    publish = true;
                }
                Cmd::Pause | Cmd::Close => {
                    if matches!(cmd, Cmd::Close) {
                        reader.reset();
                    }
                    publish = false;
                    if let Some(s) = session.as_mut() {
                        s.clear().await;
                    }
                    set_reading_status("Not reading");
                }
            }
            next = rx.try_recv().ok();
        }

        if !publish {
            continue;
        }
        let Some(event) = reader.current().cloned() else {
            set_reading_status("In the reader. Tap the screen once so the title shows.");
            continue;
        };
        if now_secs() < retry_at {
            continue;
        }
        if session.is_none() {
            let Some(s) = settings.as_ref() else { continue };
            match open_session(s) {
                Ok(Some(new)) => session = Some(new),
                Ok(None) => {
                    set_reading_status("Log in with Discord first");
                    continue;
                }
                Err(err) => {
                    set_reading_status(format!("Setup error: {err}"));
                    continue;
                }
            }
        }
        let Some(s) = session.as_mut() else { continue };
        let title = event.title.clone();
        let result = match s.apply(event).await {
            Ok(Outcome::Hidden(reason)) => {
                set_reading_status(format!("Hidden: {reason}"));
                Ok(())
            }
            Ok(_) => {
                set_reading_status(format!("Sent to Discord: {title}"));
                s.keepalive().await
            }
            Err(err) => Err(err),
        };
        if let Err(err) = result {
            set_reading_status(format!("Discord error: {err}"));
            retry_at = now_secs() + RETRY_SECS;
        }
    }
}

pub fn has_tokens(dir: &Path) -> bool {
    matches!(
        load_tokens(&tokens_path(&dir.join("config.toml"))),
        Ok(Some(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn title_needs_toolbar_then_pages_follow() {
        let mut r = Reader::default();
        r.update(&v(&["3 / 20"]), &[]);
        assert!(r.current().is_none());

        r.update(
            &v(&["Chainsmoker Cat", "Chapter 30", "3", "20"]),
            &v(&["Navigate up", "Bookmark chapter"]),
        );
        assert_eq!(r.current().unwrap().title, "Chainsmoker Cat");
        assert_eq!(r.current().unwrap().chapter.as_deref(), Some("Chapter 30"));

        r.update(&v(&["4 / 20"]), &[]);
        assert_eq!(r.current().unwrap().page, Some(4));
    }

    #[test]
    fn transition_screen_does_not_replace_title() {
        let mut r = Reader::default();
        r.update(&v(&["Chainsmoker Cat", "Chapter 30"]), &v(&["Navigate up"]));
        r.update(&v(&["Finished:", "Chapter 30", "Next:", "Chapter 31"]), &[]);
        assert_eq!(r.current().unwrap().title, "Chainsmoker Cat");
    }

    #[test]
    fn odd_chapter_name_is_taken_from_line_under_title() {
        let mut r = Reader::default();
        r.update(&v(&["Chainsmoker Cat", "#30 Nap"]), &v(&["Navigate up"]));
        assert_eq!(r.current().unwrap().chapter.as_deref(), Some("#30 Nap"));
    }

    /// Full path with the dry-run transport, so nothing touches the network.
    #[tokio::test]
    async fn worker_publishes_hides_and_requires_login() {
        let dir = std::env::temp_dir().join(format!("mrpc-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[discord]\ntransport = \"dry-run\"\n[metadata]\nlookup_enabled = false\n",
        )
        .unwrap();
        let _ = std::fs::remove_file(dir.join("tokens.json"));

        async fn step(dir: &Path, descs: &[&str], end: Option<Cmd>) -> String {
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send(Cmd::Configure {
                dir: dir.into(),
                client_id: "1".into(),
                block_nsfw: true,
            })
            .ok();
            tx.send(Cmd::Screen {
                texts: v(&["Chainsmoker Cat", "Chapter 30"]),
                descs: v(descs),
            })
            .ok();
            if let Some(c) = end {
                tx.send(c).ok();
            }
            drop(tx);
            run(rx).await;
            status_text()
        }

        let out = step(&dir, &["Navigate up"], None).await;
        assert!(out.contains("Log in with Discord"), "{out}");

        std::fs::write(
            dir.join("tokens.json"),
            r#"{"access_token":"x","refresh_token":null,"expires_at":9999999999}"#,
        )
        .unwrap();
        let out = step(&dir, &["Navigate up"], None).await;
        assert!(out.contains("Sent to Discord: Chainsmoker Cat"), "{out}");

        let out = step(&dir, &["Navigate up"], Some(Cmd::Close)).await;
        assert!(out.contains("Not reading"), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
