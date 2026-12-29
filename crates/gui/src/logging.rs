//! Diagnostics that survive a windowed build: a log file, the in-app log of `--debug`, and
//! a panic hook (ui spec §7).
//!
//! The release build on Windows has no console, so without a file a crash or a start-up
//! failure leaves no trace. `ScannerCraft.log` lives in the configuration folder; the
//! previous run's log is kept beside it as `ScannerCraft.prev.log`.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Lines kept for the in-app log window.
const RING_LINES: usize = 2000;
/// The log file stops growing here, so a repeating message cannot fill the disk.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
/// Console and file filter without `RUST_LOG`: our own messages, and only warnings from the
/// graphics libraries.
const DEFAULT_FILTER: &str = "info,wgpu_core=warn,wgpu_hal=warn,naga=warn,\
     winit::platform_impl::linux::wayland::window::state=error";

pub type RingLines = Arc<Mutex<Vec<String>>>;

/// Where this run's log is written.
pub fn log_path() -> PathBuf {
    crate::persist::config_dir().join("ScannerCraft.log")
}

struct LogFile {
    file: File,
    written: u64,
}

impl LogFile {
    /// Start a fresh log at `path`, keeping the previous one as `*.prev.log`.
    fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if path.exists() {
            // a failure here only costs the older log
            let _ = std::fs::rename(path, path.with_extension("prev.log"));
        }
        Ok(Self {
            file: File::create(path)?,
            written: 0,
        })
    }

    fn line(&mut self, text: &str) {
        if self.written >= MAX_LOG_BYTES {
            return;
        }
        self.written += text.len() as u64 + 1;
        // unbuffered on purpose: the last lines before a crash are the ones that matter
        let _ = writeln!(self.file, "{text}");
        if self.written >= MAX_LOG_BYTES {
            let _ = writeln!(self.file, "[log size limit reached]");
        }
    }
}

struct Logger {
    console: env_logger::Logger,
    file: Option<Mutex<LogFile>>,
    ring: Option<RingLines>,
    started: std::time::Instant,
}

impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        self.console.enabled(meta)
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.console.matches(record) {
            return;
        }
        self.console.log(record);
        let text = format!(
            "{:9.3} [{}] {}: {}",
            self.started.elapsed().as_secs_f64(),
            record.level(),
            record.target(),
            record.args()
        );
        if let Some(file) = &self.file
            && let Ok(mut f) = file.lock()
        {
            f.line(&text);
        }
        if let Some(ring) = &self.ring
            && let Ok(mut lines) = ring.lock()
        {
            lines.push(text);
            let extra = lines.len().saturating_sub(RING_LINES);
            lines.drain(0..extra);
        }
    }

    fn flush(&self) {}
}

/// Install the logger and the panic hook. Returns the in-app log's lines when `debug`.
pub fn init(debug: bool) -> Option<RingLines> {
    let ring = debug.then(|| Arc::new(Mutex::new(vec!["ScannerCraft debug log started.".into()])));
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(DEFAULT_FILTER));
    if debug {
        builder.parse_filters("debug,wgpu_core=warn,wgpu_hal=warn,naga=warn");
    }
    let console = builder.build();
    let level = console.filter();
    let path = log_path();
    let (file, failed) = match LogFile::create(&path) {
        Ok(f) => (Some(Mutex::new(f)), None),
        Err(e) => (None, Some(e)),
    };
    let logger = Logger {
        console,
        file,
        ring: ring.clone(),
        started: std::time::Instant::now(),
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
    log::info!(
        "ScannerCraft {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if let Some(e) = failed {
        log::warn!("no log file at {}: {e}", path.display());
    }
    // Keep the default hook (it prints to a console when there is one) and record the
    // message, place and call stack in the log as well.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(
            "panic: {info}\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        default_hook(info);
    }));
    ring
}

/// The text of a caught panic.
pub fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown cause".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_log_keeps_the_previous_one_and_stops_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("ScannerCraft.log");
        LogFile::create(&path).unwrap().line("first run");
        let mut second = LogFile::create(&path).unwrap();
        second.line("second run");
        let prev = std::fs::read_to_string(path.with_extension("prev.log")).unwrap();
        assert_eq!(prev, "first run\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second run\n");
        second.written = MAX_LOG_BYTES;
        second.line("dropped");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second run\n");
    }
}
