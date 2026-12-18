use crate::media::Media;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::Instant;

const DIAG_FILE: &str = "diag.log";
const MAX_RETAINED_BYTES: usize = 96 * 1024;
#[cfg(any(target_os = "linux", target_os = "android", test))]
const KIB_PER_MIB: u64 = 1024;

struct DiagWriter {
    path: PathBuf,
    started: Instant,
}

static WRITER: OnceLock<Mutex<DiagWriter>> = OnceLock::new();
static HOOK: Once = Once::new();

pub(crate) fn init(app_dir: Option<&Path>, platform_info: Option<String>) {
    let Some(app_dir) = app_dir else {
        return;
    };
    let path = app_dir.join(DIAG_FILE);
    let mut fresh = false;
    WRITER.get_or_init(|| {
        fresh = true;
        trim_to_fit(&path);
        Mutex::new(DiagWriter {
            path,
            started: Instant::now(),
        })
    });
    if !fresh {
        return;
    }
    install_panic_hook();
    log(format!(
        "--- session start version={} ---",
        env!("CARGO_PKG_VERSION")
    ));
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(info) = meminfo_summary() {
        log(info);
    }
    if let Some(info) = platform_info {
        log(info);
    }
}

fn install_panic_hook() {
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic".to_string());
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".to_string());
            log(format!("panic payload={payload} location={location}"));
            previous(info);
        }));
    });
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn meminfo_summary() -> Option<String> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let parts: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("MemTotal:") || line.starts_with("MemAvailable:"))
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!("meminfo {}", parts.join(" ")))
}

fn retained_tail(bytes: &[u8], max: usize) -> &[u8] {
    if bytes.len() <= max {
        return bytes;
    }
    let tail = &bytes[bytes.len() - max..];
    let Some(at) = tail
        .iter()
        .position(|&b| b == b'\n')
        .filter(|&at| at + 1 < tail.len())
    else {
        return tail;
    };
    &tail[at + 1..]
}

fn trim_to_fit(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= MAX_RETAINED_BYTES as u64 {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let kept = retained_tail(&bytes, MAX_RETAINED_BYTES);
    let _ = std::fs::write(path, kept);
}

fn current_rss_mb() -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        parse_vm_rss_mb(&status)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_vm_rss_mb(status: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(kib / KIB_PER_MIB)
}

impl DiagWriter {
    fn append(&self, msg: &str) {
        let elapsed = self.started.elapsed();
        let rss = current_rss_mb()
            .map(|mb| format!("{mb}MB"))
            .unwrap_or_else(|| "?".to_string());
        let line = format!(
            "[+{}.{:03}s rss={}] {}\n",
            elapsed.as_secs(),
            elapsed.subsec_millis(),
            rss,
            msg
        );
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        else {
            return;
        };
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

pub(crate) fn log(msg: impl AsRef<str>) {
    let Some(writer) = WRITER.get() else {
        return;
    };
    let writer = writer.lock().unwrap_or_else(|p| p.into_inner());
    writer.append(msg.as_ref());
}

pub(crate) fn log_path() -> Option<PathBuf> {
    let writer = WRITER.get()?;
    let writer = writer.lock().unwrap_or_else(|p| p.into_inner());
    Some(writer.path.clone())
}

fn sanitize_text(s: &str) -> String {
    s.chars()
        .filter(|&c| c == '\n' || c == '\t' || (!c.is_control() && c != '\u{FFFD}'))
        .collect()
}

fn snapshot_from(path: Option<&Path>, platform_info: Option<String>) -> String {
    let mut out = String::new();
    let rss = current_rss_mb()
        .map(|mb| format!("{mb}MB"))
        .unwrap_or_else(|| "?".to_string());
    out.push_str(&format!(
        "version={} rss={}\n",
        env!("CARGO_PKG_VERSION"),
        rss
    ));
    if let Some(info) = platform_info {
        let clean = sanitize_text(&info);
        out.push_str(&clean);
        if !clean.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str("--- diag.log ---\n");
    match path.and_then(|path| std::fs::read(path).ok()) {
        Some(bytes) => {
            let tail = retained_tail(&bytes, 16 * 1024);
            let clean = sanitize_text(&String::from_utf8_lossy(tail));
            out.push_str(&clean);
        }
        None => out.push_str("(no diag.log yet)\n"),
    }
    out
}

pub(crate) fn snapshot(media: &dyn Media) -> String {
    let path = log_path();
    snapshot_from(path.as_deref(), media.platform_diagnostics())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prism-diag-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn vm_rss_parses_kib_into_whole_mebibytes() {
        let status = "Name:\tprism\nVmHWM:\t  409600 kB\nVmRSS:\t  262144 kB\n";
        assert_eq!(parse_vm_rss_mb(status), Some(256));
        assert_eq!(parse_vm_rss_mb("Name:\tprism\n"), None);
        assert_eq!(parse_vm_rss_mb("VmRSS:\tnope kB\n"), None);
    }

    #[test]
    fn trimming_a_log_keeps_a_tail_starting_at_a_line_boundary() {
        let bytes = b"aaa\nbbb\nccc\nddd\n";
        assert_eq!(retained_tail(bytes, 11), b"ccc\nddd\n");
        assert_eq!(retained_tail(b"abcdefghij", 4), b"ghij");
        assert_eq!(retained_tail(bytes, bytes.len()), bytes);
    }

    #[test]
    fn an_overgrown_log_file_is_trimmed_to_a_line_boundary() {
        let dir = temp_dir("trim");
        let path = dir.join(DIAG_FILE);
        let long: String = (0..20_000).map(|i| format!("line-{i:05}\n")).collect();
        std::fs::write(&path, &long).unwrap();
        trim_to_fit(&path);
        let kept = std::fs::read(&path).unwrap();
        assert!(kept.len() <= MAX_RETAINED_BYTES);
        assert_eq!(kept.first(), Some(&b'l'));
        assert_eq!(kept.last(), Some(&b'\n'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_round_trips_through_a_snapshot() {
        let dir = temp_dir("roundtrip");
        let path = dir.join(DIAG_FILE);
        let writer = DiagWriter {
            path: path.clone(),
            started: Instant::now(),
        };
        writer.append("first breadcrumb");
        writer.append("second breadcrumb");
        let text = snapshot_from(Some(&path), Some("platform=test".into()));
        assert!(text.contains("version="));
        assert!(text.contains("platform=test\n"));
        assert!(text.contains("first breadcrumb\n"));
        assert!(text.contains("second breadcrumb\n"));
        assert!(
            text.lines()
                .any(|line| line.starts_with("[+") && line.contains("rss="))
        );
        let missing = snapshot_from(None, None);
        assert!(missing.contains("(no diag.log yet)"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
