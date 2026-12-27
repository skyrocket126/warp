//! Appends a plain-text record of every completed command block to a file,
//! so terminal work can be read back (or followed with `tail -f`) outside
//! the app.
//!
//! Records go to `<dir>/<hostname>/<YYYY-MM-DD>.log`, one file per host and
//! day. A block is written once, when it completes; output of a command that
//! is still running is not in the log yet.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};

use chrono::{DateTime, Duration, Local};

/// Directory name used for blocks that carry no host metadata.
const UNKNOWN_HOST_DIR: &str = "unknown";

pub struct BlockLogEntry {
    /// Root directory of the log.
    pub dir: PathBuf,
    /// Host the command ran on, when known.
    pub hostname: Option<String>,
    pub completed_at: DateTime<Local>,
    pub duration: Option<Duration>,
    pub exit_code: i32,
    /// The prompt, command and output, as plain text.
    pub text: String,
}

impl BlockLogEntry {
    fn path(&self) -> PathBuf {
        let host = self
            .hostname
            .as_deref()
            .map(sanitize_file_name)
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| UNKNOWN_HOST_DIR.to_owned());
        self.dir
            .join(host)
            .join(format!("{}.log", self.completed_at.format("%Y-%m-%d")))
    }

    fn record(&self) -> String {
        let mut header = format!(
            "# {} exit={}",
            self.completed_at.format("%Y-%m-%d %H:%M:%S %:z"),
            self.exit_code
        );
        if let Some(duration) = self.duration {
            header.push_str(&format!(
                " {:.3}s",
                duration.num_milliseconds() as f64 / 1000.
            ));
        }
        format!("{header}\n{}\n\n", self.text.trim_end())
    }
}

/// Keeps a hostname usable as a single path component on every platform.
fn sanitize_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('.')
        .to_owned()
}

fn write(entry: &BlockLogEntry) -> std::io::Result<()> {
    let path = entry.path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(entry.record().as_bytes())
}

/// Queues `entry` to be appended to the log on a background thread, so slow
/// (e.g. network) log directories never block the UI.
pub fn append(entry: BlockLogEntry) {
    static SENDER: OnceLock<Option<Sender<BlockLogEntry>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<BlockLogEntry>();
        std::thread::Builder::new()
            .name("block-log".to_owned())
            .spawn(move || {
                for entry in receiver {
                    if let Err(err) = write(&entry) {
                        log::warn!("Failed to append to the block log: {err}");
                    }
                }
            })
            .map(|_| sender)
            .inspect_err(|err| log::warn!("Failed to start the block log writer: {err}"))
            .ok()
    });
    if let Some(sender) = sender {
        let _ = sender.send(entry);
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    fn entry(hostname: Option<&str>) -> BlockLogEntry {
        BlockLogEntry {
            dir: PathBuf::from("logs"),
            hostname: hostname.map(str::to_owned),
            completed_at: Local.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
            duration: Some(Duration::milliseconds(1234)),
            exit_code: 2,
            text: "user@host:~$ ls nope\nls: cannot access 'nope'\n".to_owned(),
        }
    }

    #[test]
    fn path_is_per_host_and_day() {
        assert_eq!(
            entry(Some("web1.example.com")).path(),
            PathBuf::from("logs")
                .join("web1.example.com")
                .join("2026-01-02.log")
        );
        assert_eq!(
            entry(Some("../a b")).path(),
            PathBuf::from("logs").join("_a_b").join("2026-01-02.log")
        );
        assert_eq!(
            entry(None).path(),
            PathBuf::from("logs").join("unknown").join("2026-01-02.log")
        );
    }

    #[test]
    fn record_has_header_and_trailing_blank_line() {
        let record = entry(Some("host")).record();
        assert!(record.starts_with("# 2026-01-02 03:04:05 "));
        assert!(record.contains(" exit=2 1.234s\nuser@host:~$ ls nope\n"));
        assert!(record.ends_with("'nope'\n\n"));
    }
}
