//! The core log (audit minor 3): `logs/core.log`, rotated at 5 MB with one
//! rotation (`core.log.1`), every line redacted. `set_log_level` sets the
//! level for the session. The app installs it as the global `tracing`
//! subscriber. It is a small subscriber of its own, so no formatting crate
//! is needed and the level can change while the app runs.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, RwLock};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, Subscriber};

use crate::app::diagnostics::Redactor;
use crate::harness::supervisor::RotatingLog;
use crate::secret::SecretString;

/// 5 MB, then one rotation.
pub const CORE_LOG_CAP: u64 = 5 * 1024 * 1024;

/// 0 warn, 1 info, 2 debug. Warn by default.
static LEVEL: AtomicU8 = AtomicU8::new(0);

/// `set_log_level`: `warn`, `info`, or `debug`. Anything else is ignored.
pub fn set_level(level: &str) {
    let value = match level {
        "warn" => 0,
        "info" => 1,
        "debug" => 2,
        _ => return,
    };
    LEVEL.store(value, Ordering::Relaxed);
}

pub fn level() -> &'static str {
    match LEVEL.load(Ordering::Relaxed) {
        0 => "warn",
        1 => "info",
        _ => "debug",
    }
}

fn level_on(level: &Level) -> bool {
    let set = LEVEL.load(Ordering::Relaxed);
    match *level {
        Level::ERROR | Level::WARN => true,
        Level::INFO => set >= 1,
        Level::DEBUG => set >= 2,
        Level::TRACE => false,
    }
}

/// Only the app's own crates log here.
fn ours(meta: &Metadata<'_>) -> bool {
    let target = meta.target();
    target.starts_with("ti_core") || target.starts_with("texas_inference")
}

pub struct CoreLog {
    file: Mutex<RotatingLog>,
    redactor: RwLock<Redactor>,
    home: Option<PathBuf>,
}

impl CoreLog {
    pub fn new(path: PathBuf, cap: u64, home: Option<PathBuf>) -> Self {
        Self {
            file: Mutex::new(RotatingLog::new(path, cap)),
            redactor: RwLock::new(Redactor::with_home(&[], home.as_deref())),
            home,
        }
    }

    /// The secrets to redact (the API key, the model token, MCP values),
    /// set once the core knows them.
    pub fn set_secrets(&self, secrets: &[SecretString]) {
        *self.redactor.write().unwrap_or_else(|p| p.into_inner()) =
            Redactor::with_home(secrets, self.home.as_deref());
    }

    fn write_line(&self, line: &str) {
        let line = if ti_break!("corelog-skip-redact") {
            line.to_string()
        } else {
            self.redactor
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .redact(line)
        };
        let mut file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        let _ = file.write(format!("{line}\n").as_bytes());
    }
}

/// A shared handle the app installs as the global subscriber while it
/// keeps a copy to set the secrets.
#[derive(Clone)]
pub struct CoreLogHandle(pub std::sync::Arc<CoreLog>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, " {value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            let _ = write!(self.0, " {value}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

impl Subscriber for CoreLogHandle {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        // The level can change at run time, so ask on each event.
        if ours(meta) {
            Interest::sometimes()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        ours(meta) && level_on(meta.level())
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        let mut line = Line(format!(
            "{} {} {}:",
            crate::clock::now_rfc3339(),
            meta.level(),
            meta.target()
        ));
        event.record(&mut line);
        self.0.write_line(&line.0);
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_redacted_filtered_by_level_and_rotated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/core.log");
        let log = CoreLogHandle(std::sync::Arc::new(CoreLog::new(
            path.clone(),
            400,
            Some(dir.path().join("home")),
        )));
        log.0
            .set_secrets(&[SecretString::new("tik_live_CANARYKEY1234567")]);
        set_level("warn");
        tracing::subscriber::with_default(log.clone(), || {
            tracing::info!(target: "ti_core::x", "hidden at warn");
            tracing::warn!(target: "ti_core::x", key = "tik_live_CANARYKEY1234567", "upstream Bearer abc.def.ghi failed");
            tracing::warn!(target: "other_crate", "not ours");
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("hidden at warn"));
        assert!(!text.contains("not ours"));
        assert!(text.contains("upstream Bearer [redacted] failed"), "{text}");
        assert!(!text.contains("CANARYKEY"), "{text}");
        set_level("info");
        tracing::subscriber::with_default(log, || {
            for i in 0..20 {
                tracing::info!(target: "ti_core::x", "line {i} {}", dir.path().join("home/p").display());
            }
        });
        set_level("warn");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("~/p"), "{text}");
        assert!(path.with_file_name("core.log.1").is_file(), "rotated");
        assert!(std::fs::metadata(&path).unwrap().len() <= 400);
    }
}
