use crate::media::Media;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};

const DIAG_FILE: &str = "diag.log";
const MAX_RETAINED_BYTES: usize = 96 * 1024;
const TRIMMED_WHILE_RUNNING_PAST_BYTES: usize = 2 * MAX_RETAINED_BYTES;
const KIB_PER_MIB: u64 = 1024;
const LONGEST_WAIT_FOR_THE_LINES_LOGGED_SO_FAR: Duration = Duration::from_secs(2);

struct LoggedLine {
    since_start: Duration,
    msg: String,
}

type AskedOfThePlatform = Box<dyn FnOnce() -> Option<String> + Send>;

enum ToTheWriter {
    Append(LoggedLine),
    AskThenAppend(Duration, AskedOfThePlatform),
    SayOnceWritten(Sender<()>),
}

struct DiagLog {
    path: PathBuf,
    started: Instant,
    to_the_writer: Sender<ToTheWriter>,
}

static LOG: OnceLock<DiagLog> = OnceLock::new();
static HOOK: Once = Once::new();

pub(crate) fn init(
    app_dir: Option<&Path>,
    platform_info: impl FnOnce() -> Option<String> + Send + 'static,
) {
    let Some(app_dir) = app_dir else {
        return;
    };
    let mut fresh = false;
    LOG.get_or_init(|| {
        fresh = true;
        DiagLog::writing_to(app_dir.join(DIAG_FILE))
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
    if let Some(log) = LOG.get() {
        log.log_what_is_asked_on_the_writer(platform_info);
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
            wait_for_the_lines_logged_so_far();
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

fn trim_if_larger_than(largest: usize, path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= largest as u64 {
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

fn parse_vm_rss_mb(status: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(kib / KIB_PER_MIB)
}

fn append(path: &Path, LoggedLine { since_start, msg }: &LoggedLine) {
    let rss = current_rss_mb()
        .map(|mb| format!("{mb}MB"))
        .unwrap_or_else(|| "?".to_string());
    let line = format!(
        "[+{}.{:03}s rss={}] {}\n",
        since_start.as_secs(),
        since_start.subsec_millis(),
        rss,
        msg
    );
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = file.write_all(line.as_bytes());
    drop(file);
    trim_if_larger_than(TRIMMED_WHILE_RUNNING_PAST_BYTES, path);
}

fn write_each_until_the_log_is_gone(path: &Path, logged: &Receiver<ToTheWriter>) {
    trim_if_larger_than(MAX_RETAINED_BYTES, path);
    for next in logged {
        match next {
            ToTheWriter::Append(line) => append(path, &line),
            ToTheWriter::AskThenAppend(since_start, ask) => {
                if let Some(msg) = ask() {
                    append(path, &LoggedLine { since_start, msg });
                }
            }
            ToTheWriter::SayOnceWritten(written) => {
                let _ = written.send(());
            }
        }
    }
}

impl DiagLog {
    fn writing_to(path: PathBuf) -> Self {
        let (to_the_writer, logged) = channel();
        let writers_path = path.clone();
        let spawned = crate::test_seam::spawn("prism-diag", move || {
            write_each_until_the_log_is_gone(&writers_path, &logged)
        });
        if let Err(e) = spawned {
            eprintln!("prism: no diagnostic log, its writer can't start: {e}");
        }
        Self {
            path,
            started: Instant::now(),
            to_the_writer,
        }
    }

    fn log(&self, msg: String) {
        let _ = self.to_the_writer.send(ToTheWriter::Append(LoggedLine {
            since_start: self.started.elapsed(),
            msg,
        }));
    }

    fn log_what_is_asked_on_the_writer(
        &self,
        ask: impl FnOnce() -> Option<String> + Send + 'static,
    ) {
        let _ = self.to_the_writer.send(ToTheWriter::AskThenAppend(
            self.started.elapsed(),
            Box::new(ask),
        ));
    }

    fn wait_for_the_lines_logged_so_far(&self) {
        let (say_written, written) = channel();
        if self
            .to_the_writer
            .send(ToTheWriter::SayOnceWritten(say_written))
            .is_ok()
        {
            let _ = written.recv_timeout(LONGEST_WAIT_FOR_THE_LINES_LOGGED_SO_FAR);
        }
    }
}

pub(crate) fn log(msg: impl Into<String>) {
    if let Some(log) = LOG.get() {
        log.log(msg.into());
    }
}

pub(crate) fn wait_for_the_lines_logged_so_far() {
    if let Some(log) = LOG.get() {
        log.wait_for_the_lines_logged_so_far();
    }
}

pub(crate) fn log_path() -> Option<PathBuf> {
    LOG.get().map(|log| log.path.clone())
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
    wait_for_the_lines_logged_so_far();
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
    fn what_the_platform_says_is_asked_on_the_log_writer_and_logged_in_order() {
        let dir = temp_dir("asked");
        let log = DiagLog::writing_to(dir.join(DIAG_FILE));
        log.log("before".into());
        log.log_what_is_asked_on_the_writer(|| {
            std::thread::current()
                .name()
                .map(|name| format!("asked on {name}"))
        });
        log.log("after".into());
        log.wait_for_the_lines_logged_so_far();
        let text = std::fs::read_to_string(dir.join(DIAG_FILE)).unwrap();
        let said: Vec<&str> = text
            .lines()
            .filter_map(|line| line.split_once("] ").map(|(_, msg)| msg))
            .collect();
        assert_eq!(said, ["before", "asked on prism-diag", "after"]);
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
        trim_if_larger_than(MAX_RETAINED_BYTES, &path);
        let kept = std::fs::read(&path).unwrap();
        assert!(kept.len() <= MAX_RETAINED_BYTES);
        assert_eq!(kept.first(), Some(&b'l'));
        assert_eq!(kept.last(), Some(&b'\n'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_that_grows_while_the_app_runs_stays_bounded_and_keeps_its_latest_lines() {
        const LINES: usize = 100;
        let dir = temp_dir("bounded");
        let path = dir.join(DIAG_FILE);
        let log = DiagLog::writing_to(path.clone());
        let long = "x".repeat(8 * 1024);
        for i in 0..LINES {
            log.log(format!("line-{i} {long}"));
        }
        log.log("the last line".into());
        log.wait_for_the_lines_logged_so_far();
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(
            kept.len() <= TRIMMED_WHILE_RUNNING_PAST_BYTES,
            "{} bytes",
            kept.len()
        );
        assert!(kept.starts_with("[+"), "it starts at a whole line");
        assert!(kept.ends_with("the last line\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_line_logged_before_a_wait_is_on_disk_after_it_in_the_order_logged() {
        const LINES: usize = 200;
        let dir = temp_dir("order");
        let path = dir.join(DIAG_FILE);
        let log = DiagLog::writing_to(path.clone());
        for i in 0..LINES {
            log.log(format!("line-{i}"));
        }
        log.wait_for_the_lines_logged_so_far();
        let text = std::fs::read_to_string(&path).unwrap();
        let logged: Vec<&str> = text
            .lines()
            .filter_map(|line| line.split_once("] ").map(|(_, msg)| msg))
            .collect();
        let expected: Vec<String> = (0..LINES).map(|i| format!("line-{i}")).collect();
        assert_eq!(logged, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_round_trips_through_a_snapshot() {
        let dir = temp_dir("roundtrip");
        let path = dir.join(DIAG_FILE);
        let log = DiagLog::writing_to(path.clone());
        log.log("first breadcrumb".into());
        log.log("second breadcrumb".into());
        log.wait_for_the_lines_logged_so_far();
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
