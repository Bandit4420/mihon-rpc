use std::time::Duration;

use tokio::process::Command;
use tokio::sync::mpsc;

use crate::config::AdbConfig;

/// Signal emitted by the lightweight ADB watcher when Mihon enters or leaves its reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbEvent {
    ReaderExited,
}

/// Spawns a gentle background loop checking `adb shell dumpsys activity activities`
/// for Mihon's `ReaderActivity`. Sends `AdbEvent::ReaderExited` on transition out of the reader
/// so Discord presence clears promptly without heavy polling.
pub fn spawn_adb_watcher(cfg: AdbConfig, tx: mpsc::Sender<AdbEvent>) {
    let poll = Duration::from_secs(cfg.poll_secs.max(2));
    tokio::spawn(async move {
        let mut was_in_reader = false;
        loop {
            match check_in_reader(&cfg).await {
                Some(in_reader) => {
                    if was_in_reader && !in_reader {
                        let _ = tx.send(AdbEvent::ReaderExited).await;
                    }
                    was_in_reader = in_reader;
                }
                None => {
                    // adb unavailable or no device connected — stay quiet and retry later.
                }
            }
            tokio::time::sleep(poll).await;
        }
    });
}

async fn check_in_reader(cfg: &AdbConfig) -> Option<bool> {
    let mut cmd = Command::new("adb");
    if let Some(serial) = cfg.serial.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(serial);
    }
    cmd.args(["shell", "dumpsys", "activity", "activities"])
        .kill_on_drop(true)
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null());

    let output = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(is_mihon_reader_resumed(&text, &cfg.packages))
}

/// Parses `dumpsys activity activities` output to detect whether Mihon's ReaderActivity is active.
pub fn is_mihon_reader_resumed(dumpsys: &str, packages: &[String]) -> bool {
    matches!(
        crate::reader_source::parse_mihon_state(dumpsys, packages),
        crate::reader_source::MihonState::InReader(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reader_detection() {
        let pkgs = vec!["app.mihon".to_string(), "app.komikku".to_string()];
        let in_reader = "  topResumedActivity=ActivityRecord{abc u0 app.mihon/eu.kanade.tachiyomi.ui.reader.ReaderActivity t123}";
        assert!(is_mihon_reader_resumed(in_reader, &pkgs));

        let in_library = "  topResumedActivity=ActivityRecord{abc u0 app.mihon/eu.kanade.tachiyomi.ui.main.MainActivity t123}";
        assert!(!is_mihon_reader_resumed(in_library, &pkgs));

        let other_app = "  topResumedActivity=ActivityRecord{abc u0 com.example.other/.ReaderActivity t123}";
        assert!(!is_mihon_reader_resumed(other_app, &pkgs));
    }
}
