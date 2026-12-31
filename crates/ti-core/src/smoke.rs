//! Smoke launch report (spec section 13.3).
//!
//! In `--smoke` mode the app writes this report to `TI_SMOKE_OUT` once the UI
//! has rendered, then exits. `tests/ci/assert_smoke.py` checks it in CI-05.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The smoke report. The harness fields stay `null` until delivery step 5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmokeReport {
    pub ui_rendered: bool,
    pub regions: Vec<String>,
    pub harness_initialized: Option<bool>,
    pub acp_protocol: Option<u32>,
    pub sandboxed: Option<bool>,
}

impl SmokeReport {
    /// Report for a smoke run without the harness: UI rendered with these
    /// regions, harness fields `null`.
    pub fn phase1(regions: Vec<String>) -> Self {
        Self {
            ui_rendered: true,
            regions,
            harness_initialized: None,
            acp_protocol: None,
            sandboxed: None,
        }
    }
}

/// Writes `report` to `path` atomically: the JSON goes to a temporary file in
/// the same folder, is flushed to disk, and is then renamed over `path`. A
/// reader never sees a half-written report.
pub fn write_report(path: &Path, report: &SmokeReport) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let file_name = path
        .file_name()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no file name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(file_name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dir.join(tmp_name);

    let result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        serde_json::to_writer_pretty(&mut file, report)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase1() -> SmokeReport {
        SmokeReport::phase1(vec!["sidebar".into(), "chat".into(), "rightPanel".into()])
    }

    #[test]
    fn report_round_trips() {
        let report = phase1();
        let json = serde_json::to_string(&report).unwrap();
        let back: SmokeReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back, report);
    }

    #[test]
    fn phase1_report_writes_null_harness_fields() {
        let json = serde_json::to_value(phase1()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "ui_rendered": true,
                "regions": ["sidebar", "chat", "rightPanel"],
                "harness_initialized": null,
                "acp_protocol": null,
                "sandboxed": null
            })
        );
    }

    #[test]
    fn write_report_is_atomic_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("smoke.json");
        std::fs::write(&out, "old content").unwrap();

        write_report(&out, &phase1()).unwrap();

        let text = std::fs::read_to_string(&out).unwrap();
        let back: SmokeReport = serde_json::from_str(&text).unwrap();
        assert_eq!(back, phase1());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("smoke.json")]);
    }

    #[test]
    fn write_report_fails_when_folder_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("missing").join("smoke.json");
        assert!(write_report(&out, &phase1()).is_err());
    }
}
