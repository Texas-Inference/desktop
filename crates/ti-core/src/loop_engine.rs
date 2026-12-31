//! Verified Queue and Automatic Follow-Up Chaining engine (RFC-1 L2).
//!
//! Persists per-project loop state atomically to
//! `<project>/.texas-inference/loop-queue.json` (0600 on Unix, symlink-safe)
//! and appends an immutable audit trail to
//! `<project>/.texas-inference/loop-events.<device>.jsonl`.
//!
//! Drives the 7-stage state machine:
//! `Audit -> Ticket -> Build -> ChaosFuzz -> AdversarialReAudit -> DocsSync -> ResearchNextBottleneck`
//! enforcing fresh ACP `session_id`s per stage, mechanical `StageArtifact`
//! validation before every transition, and hard `LoopLimits` caps.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use ts_rs::TS;

use crate::BoxFuture;
use crate::app::diagnostics::Redactor;
use crate::clock;
pub use crate::events::LoopStage;
use crate::events::{BillingMode, CoreEvent, EventSink};
use crate::quota_governor::{QuotaError, QuotaGovernor, QuotaRequest};
use crate::secret::SecretString;
use crate::store::atomic::write_atomic_0600;
use crate::store::chats::{APP_FOLDER, LINE_CAP, no_links, open_nofollow_read};
use crate::ulid;

macro_rules! types_gen {
    () => {
        "../../../ui/src/core/types.gen.ts"
    };
}

pub const LOOP_QUEUE_SCHEMA: u64 = 1;
pub const LOOP_QUEUE_FILE: &str = "loop-queue.json";
const QUEUE_JSON_CAP: usize = 4 * 1024 * 1024;
const MAX_EVENTS_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_EVENTS_RECORDS: usize = 50_000;
const MAX_TERMINAL_ITEMS: usize = 200;

pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_PROMPT_BYTES: usize = 32 * 1024;
pub const MAX_SOURCE_BYTES: usize = 64;

pub const DEFAULT_MAX_DAILY_STAGES: u32 = 40;
pub const DEFAULT_MAX_QUEUE_DEPTH: usize = 50;
pub const DEFAULT_MAX_TURNS_PER_STAGE: u32 = 25;
pub const DEFAULT_MAX_STAGE_WALL_CLOCK_MS: u64 = 900_000;
pub const DEFAULT_MAX_RESEARCH_FANOUT: u32 = 1;
pub const DEFAULT_MAX_STAGE_RETRIES: u32 = 2;
pub const DEFAULT_MAX_FIX_CYCLES: u32 = 3;

pub const HARD_MAX_DAILY_STAGES: u32 = 200;
pub const HARD_MAX_QUEUE_DEPTH: usize = 200;
pub const HARD_MAX_TURNS_PER_STAGE: u32 = 100;
pub const HARD_MIN_STAGE_WALL_CLOCK_MS: u64 = 1_000;
pub const HARD_MAX_STAGE_WALL_CLOCK_MS: u64 = 3_600_000;
pub const HARD_MAX_RESEARCH_FANOUT: u32 = 5;
pub const HARD_MAX_STAGE_RETRIES: u32 = 10;
pub const HARD_MAX_FIX_CYCLES: u32 = 10;

pub const DEFAULT_CHECK_TIMEOUT_MS: u64 = 60_000;
pub const MIN_CHECK_TIMEOUT_MS: u64 = 1_000;
pub const MAX_CHECK_TIMEOUT_MS: u64 = 300_000;
const MAX_CHECK_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_AUDITOR_FINDINGS: usize = 50;
const MAX_FINDING_SUMMARY_BYTES: usize = 512;
const MAX_FINDING_FILE_BYTES: usize = 256;

/// Safe environment variables forwarded to out-of-band check processes so
/// parent API keys and credentials never leak into child processes.
const CHECK_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "TMPDIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "LANG",
    "LC_ALL",
    "TERM",
    "NO_COLOR",
    "SystemRoot",
    "PATHEXT",
    "TEMP",
    "TMP",
];

/// Shell interpreters and general-purpose wrapper/scripting binaries refused
/// for out-of-band `CheckSpec::program` (normalized lowercase, `.exe` stripped).
const DISALLOWED_CHECK_BINARIES: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "csh",
    "tcsh",
    "cmd",
    "powershell",
    "pwsh",
    "env",
    "python",
    "python2",
    "python3",
    "node",
    "nodejs",
    "deno",
    "bun",
    "perl",
    "ruby",
    "php",
    "lua",
    "osascript",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "sed",
    "xargs",
    "find",
    "exec",
    "eval",
    "sudo",
    "su",
    "doas",
    "ssh",
    "curl",
    "wget",
];

fn default_check_timeout_ms() -> u64 {
    DEFAULT_CHECK_TIMEOUT_MS
}

/// Declared ticket `Check` command executed out-of-band by `LoopEngine`
/// directly (no shell interpolation), outside the auditor LLM's shell tool
/// (RFC-1 L3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct CheckSpec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_check_timeout_ms")]
    #[ts(type = "number")]
    pub timeout_ms: u64,
}

impl CheckSpec {
    pub fn validate(&self) -> Result<(), LoopError> {
        let prog = self.program.trim();
        if prog.is_empty()
            || prog.contains('\0')
            || prog.chars().any(char::is_whitespace)
            || prog.contains('/')
            || prog.contains('\\')
            || prog.contains("..")
        {
            return Err(LoopError::InvalidInput(
                "check program must be a bare executable name without paths, traversal, or whitespace".into(),
            ));
        }
        let lowered = prog.to_ascii_lowercase();
        let normalized = lowered.strip_suffix(".exe").unwrap_or(&lowered);
        if DISALLOWED_CHECK_BINARIES.contains(&normalized)
            || normalized.starts_with("python3.")
            || normalized.starts_with("python2.")
        {
            return Err(LoopError::InvalidInput(format!(
                "check program '{normalized}' is a disallowed shell/interpreter/wrapper"
            )));
        }
        for arg in &self.args {
            if arg.contains('\0') {
                return Err(LoopError::InvalidInput(
                    "check argument contains NUL byte".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn truncate_utf8(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

/// Trusted out-of-band `Check` result recorded by `LoopEngine` before invoking
/// the read-only Adversarial Auditor (RFC-1 L3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct CheckRunResult {
    pub command: String,
    pub exit_code: i32,
    pub redacted_output: String,
    pub output_hash: String,
    pub timed_out: bool,
}

/// Executes a declared [`CheckSpec`] directly in `project_root` outside any
/// LLM shell tool, with sanitized environment, process-group kill on timeout,
/// bounded stdout/stderr draining, secret/path redaction, and SHA-256 hashing.
pub async fn run_check_out_of_band(
    project_root: &Path,
    spec: &CheckSpec,
    secrets: &[SecretString],
) -> Result<CheckRunResult, LoopError> {
    spec.validate()?;
    let canonical_root = dunce::canonicalize(project_root)
        .map_err(|e| LoopError::StageFailed(format!("invalid project_root: {e}")))?;
    if !canonical_root.is_dir() {
        return Err(LoopError::StageFailed(
            "project_root is not a directory".into(),
        ));
    }

    let timeout_ms = spec
        .timeout_ms
        .clamp(MIN_CHECK_TIMEOUT_MS, MAX_CHECK_TIMEOUT_MS);

    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&canonical_root)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for key in CHECK_ENV_ALLOWLIST {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| LoopError::StageFailed(format!("failed to spawn check command: {e}")))?;
    #[cfg(unix)]
    let child_pid = child.id();

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let drain_stream = |mut pipe: Option<tokio::process::ChildStdout>| async move {
        let mut buf = Vec::new();
        if let Some(ref mut p) = pipe {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = p.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let room = MAX_CHECK_OUTPUT_BYTES.saturating_sub(buf.len());
                if room > 0 {
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
        buf
    };
    let drain_stderr = |mut pipe: Option<tokio::process::ChildStderr>| async move {
        let mut buf = Vec::new();
        if let Some(ref mut p) = pipe {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = p.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let room = MAX_CHECK_OUTPUT_BYTES.saturating_sub(buf.len());
                if room > 0 {
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
        buf
    };

    let mut timed_out = false;
    let (exit_code, out_bytes, err_bytes) =
        match tokio::time::timeout(Duration::from_millis(timeout_ms), async {
            let (status_res, out_b, err_b) = tokio::join!(
                child.wait(),
                drain_stream(stdout.take()),
                drain_stderr(stderr.take())
            );
            (status_res, out_b, err_b)
        })
        .await
        {
            Ok((Ok(status), out_b, err_b)) => (status.code().unwrap_or(-1), out_b, err_b),
            Ok((Err(e), out_b, err_b)) => {
                return Err(LoopError::StageFailed(format!(
                    "check wait failed ({e}); captured {} bytes",
                    out_b.len() + err_b.len()
                )));
            }
            Err(_) => {
                timed_out = true;
                #[cfg(unix)]
                if let Some(pid) = child_pid
                    && let Ok(pgid) = libc::pid_t::try_from(pid)
                    && pgid > 0
                {
                    // Kill entire process group so grandchildren cannot survive timeout.
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                }
                let _ = child.kill().await;
                let _ = child.wait().await;
                (-1, Vec::new(), b"check command timed out".to_vec())
            }
        };

    let mut combined = String::new();
    if !out_bytes.is_empty() {
        combined.push_str(&String::from_utf8_lossy(&out_bytes));
    }
    if !err_bytes.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&err_bytes));
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let redactor = Redactor::with_home(secrets, home.as_deref());
    let redacted_output = redactor.redact(&combined);
    let output_hash = sha256_hex(redacted_output.as_bytes());

    Ok(CheckRunResult {
        command: spec.display_command(),
        exit_code,
        redacted_output,
        output_hash,
        timed_out,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum FindingSeverity {
    Blocker,
    Major,
    Minor,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct AuditorFinding {
    pub severity: FindingSeverity,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<u32>,
}

/// Structured verdict emitted by a read-only Adversarial Auditor session
/// (RFC-1 L3). Defaults to `FAIL`; flipping to `PASS` requires diff citations,
/// `LoopEngine`-recorded `Check` exit code `0`, and zero `Blocker`/`Major`
/// findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct AuditorVerdict {
    pub verdict: String,
    #[serde(default)]
    pub diff_citations: Vec<String>,
    #[serde(default)]
    pub findings: Vec<AuditorFinding>,
}

/// Fail-closed parser for `AdversarialReAudit` verdicts (RFC-1 L3).
/// Returns `(passed, normalized_verdict)`. Missing/malformed JSON, missing diff
/// citations, non-zero trusted `Check` exit code, or any `Blocker`/`Major`
/// finding forces `FAIL`.
pub fn parse_auditor_verdict(
    raw: Option<&str>,
    trusted_check_exit_code: Option<i32>,
) -> (bool, AuditorVerdict) {
    let fail = |reason: &str| {
        (
            false,
            AuditorVerdict {
                verdict: "fail".into(),
                diff_citations: Vec::new(),
                findings: vec![AuditorFinding {
                    severity: FindingSeverity::Blocker,
                    summary: reason.into(),
                    file: None,
                    line: None,
                }],
            },
        )
    };

    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fail("missing auditor verdict output (default FAIL)");
    };
    let Ok(mut parsed) = serde_json::from_str::<AuditorVerdict>(text) else {
        return fail("malformed auditor verdict JSON (default FAIL)");
    };

    let claimed_pass = parsed.verdict.trim().eq_ignore_ascii_case("pass");
    let has_citation = parsed.diff_citations.iter().any(|c| !c.trim().is_empty());
    let has_blocking_finding = parsed.findings.iter().any(|f| {
        matches!(
            f.severity,
            FindingSeverity::Blocker | FindingSeverity::Major
        )
    });
    let check_ok = trusted_check_exit_code == Some(0);

    // Bound findings count and field lengths (M7) so oversized LLM output
    // cannot brick `loop-queue.json`'s `QUEUE_JSON_CAP`.
    parsed.findings.truncate(MAX_AUDITOR_FINDINGS);
    for finding in &mut parsed.findings {
        truncate_utf8(&mut finding.summary, MAX_FINDING_SUMMARY_BYTES);
        if let Some(ref mut file) = finding.file {
            truncate_utf8(file, MAX_FINDING_FILE_BYTES);
        }
    }

    if claimed_pass && has_citation && !has_blocking_finding && check_ok {
        parsed.verdict = "pass".into();
        (true, parsed)
    } else {
        if claimed_pass {
            if !has_citation && parsed.findings.len() < MAX_AUDITOR_FINDINGS {
                parsed.findings.push(AuditorFinding {
                    severity: FindingSeverity::Blocker,
                    summary: "auditor claimed PASS without citing inspected git diff lines".into(),
                    file: None,
                    line: None,
                });
            }
            if !check_ok && parsed.findings.len() < MAX_AUDITOR_FINDINGS {
                parsed.findings.push(AuditorFinding {
                    severity: FindingSeverity::Blocker,
                    summary: format!(
                        "auditor claimed PASS but LoopEngine Check exit_code was {:?}",
                        trusted_check_exit_code
                    ),
                    file: None,
                    line: None,
                });
            }
        }
        parsed.verdict = "fail".into();
        (false, parsed)
    }
}

impl LoopStage {
    /// The next forward stage in the 7-stage verified chain, or `None` after
    /// `ResearchNextBottleneck`.
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Audit => Some(Self::Ticket),
            Self::Ticket => Some(Self::Build),
            Self::Build => Some(Self::ChaosFuzz),
            Self::ChaosFuzz => Some(Self::AdversarialReAudit),
            Self::AdversarialReAudit => Some(Self::DocsSync),
            Self::DocsSync => Some(Self::ResearchNextBottleneck),
            Self::ResearchNextBottleneck => None,
        }
    }

    /// True when this stage may overflow to local Ollama slots during frontier
    /// 429 cooldowns or window exhaustion (RFC 6.2.5).
    pub fn is_local_eligible(self) -> bool {
        matches!(
            self,
            Self::Audit | Self::ChaosFuzz | Self::DocsSync | Self::ResearchNextBottleneck
        )
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "audit" => Some(Self::Audit),
            "ticket" => Some(Self::Ticket),
            "build" => Some(Self::Build),
            "chaos_fuzz" | "chaosfuzz" => Some(Self::ChaosFuzz),
            "adversarial_re_audit" | "adversarialreaudit" => Some(Self::AdversarialReAudit),
            "docs_sync" | "docssync" => Some(Self::DocsSync),
            "research_next_bottleneck" | "researchnextbottleneck" => {
                Some(Self::ResearchNextBottleneck)
            }
            _ => None,
        }
    }
}

/// Hard per-project caps persisted in `loop-queue.json` (RFC 6.1, 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopLimits {
    pub max_daily_stages: u32,
    pub max_queue_depth: usize,
    pub max_turns_per_stage: u32,
    #[ts(type = "number")]
    pub max_stage_wall_clock_ms: u64,
    pub max_research_fanout: u32,
    pub max_stage_retries: u32,
    pub max_fix_cycles: u32,
}

impl Default for LoopLimits {
    fn default() -> Self {
        Self {
            max_daily_stages: DEFAULT_MAX_DAILY_STAGES,
            max_queue_depth: DEFAULT_MAX_QUEUE_DEPTH,
            max_turns_per_stage: DEFAULT_MAX_TURNS_PER_STAGE,
            max_stage_wall_clock_ms: DEFAULT_MAX_STAGE_WALL_CLOCK_MS,
            max_research_fanout: DEFAULT_MAX_RESEARCH_FANOUT,
            max_stage_retries: DEFAULT_MAX_STAGE_RETRIES,
            max_fix_cycles: DEFAULT_MAX_FIX_CYCLES,
        }
    }
}

impl LoopLimits {
    /// Clamps every field to safe hard bounds so untrusted or hand-edited
    /// `loop-queue.json` files cannot disable caps or cause unbounded work.
    pub fn clamped(self) -> Self {
        Self {
            max_daily_stages: self.max_daily_stages.clamp(1, HARD_MAX_DAILY_STAGES),
            max_queue_depth: self.max_queue_depth.clamp(1, HARD_MAX_QUEUE_DEPTH),
            max_turns_per_stage: self.max_turns_per_stage.clamp(1, HARD_MAX_TURNS_PER_STAGE),
            max_stage_wall_clock_ms: self
                .max_stage_wall_clock_ms
                .clamp(HARD_MIN_STAGE_WALL_CLOCK_MS, HARD_MAX_STAGE_WALL_CLOCK_MS),
            max_research_fanout: self.max_research_fanout.min(HARD_MAX_RESEARCH_FANOUT),
            max_stage_retries: self.max_stage_retries.clamp(1, HARD_MAX_STAGE_RETRIES),
            max_fix_cycles: self.max_fix_cycles.clamp(1, HARD_MAX_FIX_CYCLES),
        }
    }
}

/// Lifecycle state of one queue item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum LoopItemStatus {
    Queued,
    Running,
    Verified,
    Escalated,
    Completed,
    Cancelled,
}

/// Control state of a project's 24/7 loop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum LoopRunState {
    #[default]
    Idle,
    Running,
    Paused,
    Stopped,
}

/// Action sent to `loop_control` (RFC 8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum LoopControlAction {
    Start,
    Pause,
    Resume,
    Stop,
}

/// Mechanically validated proof emitted by a completed stage before the engine
/// allows any transition (RFC 6.1, L2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct StageArtifact {
    pub stage: LoopStage,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub report_path: Option<String>,
    #[serde(default)]
    pub touched_files: Vec<String>,
    pub check_command: String,
    pub exit_code: i32,
    pub output_hash: String,
    /// `"pass"` or `"fail"`.
    pub verdict: String,
    #[ts(type = "number")]
    pub completed_at_ms: u64,
}

impl StageArtifact {
    /// Mechanically validates the artifact invariants before any transition.
    pub fn validate(&self, expected_stage: LoopStage) -> Result<String, LoopError> {
        if self.stage != expected_stage {
            return Err(LoopError::InvalidArtifact(format!(
                "artifact stage {:?} does not match expected {:?}",
                self.stage, expected_stage
            )));
        }
        if self.session_id.trim().is_empty() {
            return Err(LoopError::InvalidArtifact(
                "artifact session_id must be non-empty".into(),
            ));
        }
        let has_commit = self
            .commit_sha
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty() && !s.chars().any(char::is_whitespace));
        let has_report = match self.report_path.as_deref() {
            Some(path) if !path.trim().is_empty() => {
                validate_relative_path(path)?;
                true
            }
            Some(_) => false,
            None => false,
        };
        if !has_commit && !has_report {
            return Err(LoopError::InvalidArtifact(
                "artifact must include a non-empty commit_sha or relative report_path".into(),
            ));
        }
        if self.check_command.trim().is_empty() {
            return Err(LoopError::InvalidArtifact(
                "artifact check_command must be non-empty".into(),
            ));
        }
        if self.output_hash.trim().is_empty() {
            return Err(LoopError::InvalidArtifact(
                "artifact output_hash must be non-empty".into(),
            ));
        }
        let verdict = self.verdict.trim().to_ascii_lowercase();
        if verdict != "pass" && verdict != "fail" {
            return Err(LoopError::InvalidArtifact(format!(
                "artifact verdict must be 'pass' or 'fail', got '{}'",
                self.verdict
            )));
        }
        if verdict == "pass" && self.exit_code != 0 {
            return Err(LoopError::InvalidArtifact(format!(
                "artifact cannot pass with non-zero check exit_code {}",
                self.exit_code
            )));
        }
        Ok(verdict)
    }
}

fn validate_relative_path(raw: &str) -> Result<(), LoopError> {
    if raw.contains('\0') || raw.contains('\\') {
        return Err(LoopError::InvalidArtifact(
            "report_path contains NUL or backslash".into(),
        ));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(LoopError::InvalidArtifact(
            "report_path must be relative to the project root".into(),
        ));
    }
    for comp in path.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(LoopError::InvalidArtifact(
                    "report_path must not escape the project root".into(),
                ));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

fn validate_item_fields(title: &str, prompt: &str, source: &str) -> Result<(), LoopError> {
    if title.trim().is_empty() {
        return Err(LoopError::InvalidInput("title must not be empty".into()));
    }
    if title.len() > MAX_TITLE_BYTES {
        return Err(LoopError::InvalidInput(format!(
            "title exceeds {MAX_TITLE_BYTES} bytes"
        )));
    }
    if prompt.trim().is_empty() {
        return Err(LoopError::InvalidInput("prompt must not be empty".into()));
    }
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(LoopError::InvalidInput(format!(
            "prompt exceeds {MAX_PROMPT_BYTES} bytes"
        )));
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(LoopError::InvalidInput(format!(
            "source exceeds {MAX_SOURCE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// One queued or completed work item in `<project>/.texas-inference/loop-queue.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopQueueItem {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub prompt: String,
    pub stage: LoopStage,
    pub status: LoopItemStatus,
    pub source: String,
    pub priority: u32,
    #[serde(default)]
    pub stage_retries: u32,
    #[serde(default)]
    pub fix_cycles: u32,
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_artifact: Option<StageArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub escalation_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub check_spec: Option<CheckSpec>,
    #[serde(default)]
    pub last_findings: Vec<AuditorFinding>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

impl LoopQueueItem {
    fn is_active_in_queue(&self) -> bool {
        matches!(
            self.status,
            LoopItemStatus::Queued | LoopItemStatus::Running
        )
    }
}

/// Persisted queue file `<project>/.texas-inference/loop-queue.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopQueueFile {
    pub schema: u64,
    pub state: LoopRunState,
    pub limits: LoopLimits,
    pub daily_stage_count: u32,
    pub daily_window_day: String,
    pub items: Vec<LoopQueueItem>,
}

impl LoopQueueFile {
    fn new(now_ms: u64) -> Self {
        Self {
            schema: LOOP_QUEUE_SCHEMA,
            state: LoopRunState::Idle,
            limits: LoopLimits::default(),
            daily_stage_count: 0,
            daily_window_day: utc_day(now_ms),
            items: Vec::new(),
        }
    }

    fn refresh_day(&mut self, now_ms: u64) {
        let today = utc_day(now_ms);
        if self.daily_window_day != today {
            self.daily_window_day = today;
            self.daily_stage_count = 0;
        }
    }

    fn active_depth(&self) -> usize {
        self.items.iter().filter(|i| i.is_active_in_queue()).count()
    }
}

/// One append-only NDJSON record in `loop-events.<device>.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopEventRecord {
    pub ts_ms: u64,
    pub device: String,
    pub seq: u64,
    pub project_id: String,
    pub item_id: String,
    pub from: LoopStage,
    pub to: LoopStage,
    pub verdict: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    pub session_id: String,
}

/// IPC response for `loop_enqueue` (RFC 8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopEnqueueResponse {
    pub item_id: String,
    pub stage: LoopStage,
}

/// IPC response for `loop_control` (RFC 8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopControlResponse {
    pub state: LoopRunState,
    pub active_slots: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub frontier_paused_until_ms: Option<u64>,
}

/// Quota summary embedded in `LoopStatusResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopQuotaSummary {
    pub billing_mode: BillingMode,
    pub frontier_slots_active: u32,
    pub frontier_slots_max: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub frontier_paused_until_ms: Option<u64>,
    pub local_slots_active: u32,
    pub local_slots_max: u32,
    pub daily_pct: u8,
    pub weekly_pct: u8,
    pub monthly_pct: u8,
}

/// IPC response for `loop_status` (RFC 8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LoopStatusResponse {
    pub state: LoopRunState,
    pub queue: Vec<LoopQueueItem>,
    pub limits: LoopLimits,
    pub active_workers: u32,
    pub quota: LoopQuotaSummary,
}

/// Scoped `Audit` follow-up proposed by `ResearchNextBottleneck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowupProposal {
    pub title: String,
    pub prompt: String,
    pub priority: u32,
}

/// Fresh-context input passed to a [`StageRunner`] for one isolated stage turn.
/// Carries only disk artifacts and git HEAD, never prior chat transcripts.
#[derive(Debug, Clone)]
pub struct StageContext {
    pub project_id: String,
    pub project_root: PathBuf,
    pub item_id: String,
    pub title: String,
    pub prompt: String,
    pub stage: LoopStage,
    /// True for `LoopStage::AdversarialReAudit`: session runs under `Broker`'s
    /// strict pre-auto/pre-consent read-only allowlist (RFC-1 L3).
    pub read_only_auditor: bool,
    pub previous_artifact: Option<StageArtifact>,
    /// Trusted `Check` output executed out-of-band by `LoopEngine` before
    /// invoking the read-only Adversarial Auditor (RFC-1 L3).
    pub check_result: Option<CheckRunResult>,
    /// Findings from the previous `AdversarialReAudit` FAIL routed back to `Build`.
    pub prior_findings: Vec<AuditorFinding>,
    pub git_head: Option<String>,
    pub max_turns: u32,
    pub max_wall_clock_ms: u64,
}

/// Output returned by a [`StageRunner`] for one stage execution.
#[derive(Debug, Clone)]
pub struct StageExecution {
    pub artifact: StageArtifact,
    pub proposed_followups: Vec<FollowupProposal>,
    /// Raw JSON `AuditorVerdict` emitted by `LoopStage::AdversarialReAudit`.
    /// Parsed fail-closed by `LoopEngine::settle_stage` (default `FAIL`).
    pub auditor_raw_verdict: Option<String>,
}

/// Executes one fresh-context stage turn (over the single supervised `ti-agent`
/// sidecar in production, or a scripted runner in tests).
pub trait StageRunner: Send + Sync {
    fn run_stage<'a>(
        &'a self,
        ctx: StageContext,
    ) -> BoxFuture<'a, Result<StageExecution, LoopError>>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoopError {
    #[error("project not found: {0}")]
    ProjectNotFound(String),
    #[error("invalid stage: {0}")]
    InvalidStage(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("queue is full (max_queue_depth = {0})")]
    QueueFull(usize),
    #[error("daily stage limit reached (max_daily_stages = {0})")]
    DailyLimitReached(u32),
    #[error("billing mode refused: {0}")]
    BillingModeRefused(String),
    #[error("invalid stage artifact: {0}")]
    InvalidArtifact(String),
    #[error("fresh-context invariant violated: duplicate session_id '{0}'")]
    DuplicateSessionId(String),
    #[error("loop is not running (state: {0:?})")]
    NotRunning(LoopRunState),
    #[error("stage execution timed out after {0} ms")]
    StageTimeout(u64),
    #[error("stage execution failed: {0}")]
    StageFailed(String),
    #[error("storage error: {0}")]
    Storage(String),
}

impl LoopError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ProjectNotFound(_) => "project_not_found",
            Self::InvalidStage(_) => "invalid_stage",
            Self::InvalidInput(_) => "invalid_input",
            Self::QueueFull(_) => "queue_full",
            Self::DailyLimitReached(_) => "daily_limit_reached",
            Self::BillingModeRefused(_) => "billing_mode_refused",
            Self::InvalidArtifact(_) => "invalid_artifact",
            Self::DuplicateSessionId(_) => "duplicate_session_id",
            Self::NotRunning(_) => "loop_not_running",
            Self::StageTimeout(_) => "stage_timeout",
            Self::StageFailed(_) => "stage_failed",
            Self::Storage(_) => "loop_storage_error",
        }
    }
}

/// Outcome of one `step_once` tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// No queued item was eligible (queue empty or paused/stopped).
    Idle,
    /// Item advanced to `next_stage`.
    Advanced {
        item_id: String,
        from: LoopStage,
        to: LoopStage,
        session_id: String,
    },
    /// Item completed `ResearchNextBottleneck` and spawned `spawned_followups`
    /// new `Audit` items (bounded by `max_research_fanout`).
    Completed {
        item_id: String,
        session_id: String,
        spawned_followups: Vec<String>,
    },
    /// Stage failed or auditor returned `FAIL` and item is queued for retry/fix.
    RetryScheduled {
        item_id: String,
        stage: LoopStage,
        retries: u32,
        fix_cycles: u32,
    },
    /// Item exhausted retries or fix cycles and escalated for Morning Digest.
    Escalated {
        item_id: String,
        stage: LoopStage,
        reason: String,
    },
}

struct ProjectLoopState {
    root: PathBuf,
    file: LoopQueueFile,
    event_seq: u64,
    active_workers: u32,
    generation: u64,
    used_session_ids: HashSet<String>,
}

/// RAII guard for a claimed item (`Queued -> Running`, `active_workers += 1`).
/// If the caller exits early via error, timeout, or future cancellation before
/// `disarm()`, `Drop` automatically decrements `active_workers` and reverts
/// `Running -> Queued`.
struct ClaimGuard<'a> {
    engine: &'a LoopEngine,
    project_id: String,
    project_root: PathBuf,
    item_id: String,
    armed: bool,
}

impl<'a> ClaimGuard<'a> {
    fn new(engine: &'a LoopEngine, project_id: &str, project_root: &Path, item_id: String) -> Self {
        Self {
            engine,
            project_id: project_id.to_string(),
            project_root: project_root.to_path_buf(),
            item_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ClaimGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.engine.release_claim_back_to_queued(
                &self.project_id,
                &self.project_root,
                &self.item_id,
            );
        }
    }
}

/// Per-core 24/7 Verified Queue and Follow-Up Chaining engine.
pub struct LoopEngine {
    device_id: String,
    quota: Arc<QuotaGovernor>,
    events: Arc<dyn EventSink>,
    projects: Mutex<HashMap<String, ProjectLoopState>>,
    /// Serializes disk persistence and tracks per-project highest persisted
    /// generation so out-of-order snapshots can never overwrite newer state.
    io_lock: Mutex<HashMap<String, u64>>,
    /// Known secrets scrubbed from out-of-band `Check` command output (M4).
    secrets: Mutex<Vec<SecretString>>,
}

impl LoopEngine {
    pub fn new(
        device_id: impl Into<String>,
        quota: Arc<QuotaGovernor>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        let clean_device = sanitize_device_id(&device_id.into());
        Self {
            device_id: clean_device,
            quota,
            events,
            projects: Mutex::new(HashMap::new()),
            io_lock: Mutex::new(HashMap::new()),
            secrets: Mutex::new(Vec::new()),
        }
    }

    /// Current live quota snapshot from the attached [`QuotaGovernor`].
    pub fn quota_snapshot(&self) -> crate::quota_governor::QuotaSnapshot {
        self.quota.snapshot()
    }

    /// Registers known secrets to scrub from out-of-band `Check` output (M4).
    pub fn set_redaction_secrets(&self, secrets: Vec<SecretString>) {
        *crate::lock(&self.secrets) = secrets;
    }

    fn persist_snapshot(
        &self,
        project_id: &str,
        project_root: &Path,
        generation: u64,
        snapshot: &LoopQueueFile,
        event_record: Option<&LoopEventRecord>,
    ) -> Result<(), LoopError> {
        let mut last_gens = crate::lock(&self.io_lock);
        let last = last_gens.entry(project_id.to_string()).or_insert(0);
        if generation > *last {
            save_queue_file(project_root, &queue_file_path(project_root), snapshot)?;
            *last = generation;
        }
        if let Some(record) = event_record {
            append_loop_event(project_root, &self.device_id, record)?;
        }
        Ok(())
    }

    /// Loads (or initializes) a project's persisted queue from
    /// `<project>/.texas-inference/loop-queue.json`. Any items left `Running`
    /// from an unclean crash are recovered to `Queued` so they restart cleanly
    /// from their last persisted `StageArtifact` and git HEAD.
    fn ensure_loaded<'a>(
        &self,
        map: &'a mut HashMap<String, ProjectLoopState>,
        project_id: &str,
        project_root: &Path,
        now_ms: u64,
    ) -> Result<&'a mut ProjectLoopState, LoopError> {
        if !map.contains_key(project_id) {
            let queue_path = queue_file_path(project_root);
            let mut file = load_queue_file(project_root, &queue_path, now_ms)?;
            file.limits = file.limits.clamped();
            let mut recovered = false;
            for item in &mut file.items {
                if item.status == LoopItemStatus::Running {
                    item.status = LoopItemStatus::Queued;
                    item.updated_at_ms = now_ms;
                    recovered = true;
                }
            }
            file.refresh_day(now_ms);
            let mut used_session_ids: HashSet<String> = HashSet::new();
            for item in &file.items {
                for sid in &item.session_ids {
                    if !sid.trim().is_empty() {
                        used_session_ids.insert(sid.clone());
                    }
                }
            }
            let existing_events = read_loop_events(project_root);
            let mut event_seq = 0u64;
            for rec in &existing_events {
                if !rec.session_id.trim().is_empty() {
                    used_session_ids.insert(rec.session_id.clone());
                }
                if rec.device == self.device_id {
                    event_seq = event_seq.max(rec.seq);
                }
            }
            let initial_gen = if recovered { 1 } else { 0 };
            if recovered {
                self.persist_snapshot(project_id, project_root, initial_gen, &file, None)?;
            }
            map.insert(
                project_id.to_string(),
                ProjectLoopState {
                    root: project_root.to_path_buf(),
                    file,
                    event_seq,
                    active_workers: 0,
                    generation: initial_gen,
                    used_session_ids,
                },
            );
        }
        Ok(map.get_mut(project_id).expect("inserted above"))
    }

    /// Enqueues a new item into `<project>/.texas-inference/loop-queue.json`.
    /// Enforces `max_queue_depth` (`queue_full`) and field length bounds.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue(
        &self,
        project_id: &str,
        project_root: &Path,
        title: String,
        prompt: String,
        start_stage: LoopStage,
        source: String,
        priority: u32,
    ) -> Result<LoopEnqueueResponse, LoopError> {
        validate_item_fields(&title, &prompt, &source)?;
        let now_ms = clock::now_millis();
        let (item_id, generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            if state.file.active_depth() >= state.file.limits.max_queue_depth {
                return Err(LoopError::QueueFull(state.file.limits.max_queue_depth));
            }
            let item_id = ulid::new();
            let item = LoopQueueItem {
                id: item_id.clone(),
                project_id: project_id.to_string(),
                title,
                prompt,
                stage: start_stage,
                status: LoopItemStatus::Queued,
                source,
                priority,
                stage_retries: 0,
                fix_cycles: 0,
                session_ids: Vec::new(),
                last_artifact: None,
                escalation_reason: None,
                check_spec: None,
                last_findings: Vec::new(),
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            };
            state.file.items.push(item);
            prune_terminal_items(&mut state.file.items);
            state.generation = state.generation.saturating_add(1);
            (item_id, state.generation, state.file.clone())
        };

        self.persist_snapshot(project_id, project_root, generation, &snapshot, None)?;

        Ok(LoopEnqueueResponse {
            item_id,
            stage: start_stage,
        })
    }

    /// Overrides limits for a project (clamped to hard bounds and persisted atomically).
    pub fn set_limits(
        &self,
        project_id: &str,
        project_root: &Path,
        limits: LoopLimits,
    ) -> Result<(), LoopError> {
        let clamped = limits.clamped();
        let now_ms = clock::now_millis();
        let (generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            state.file.limits = clamped;
            state.generation = state.generation.saturating_add(1);
            (state.generation, state.file.clone())
        };

        self.persist_snapshot(project_id, project_root, generation, &snapshot, None)
    }

    /// Attaches a declared out-of-band [`CheckSpec`] to a queued item (RFC-1 L3).
    pub fn set_item_check(
        &self,
        project_id: &str,
        project_root: &Path,
        item_id: &str,
        check_spec: CheckSpec,
    ) -> Result<(), LoopError> {
        check_spec.validate()?;
        let now_ms = clock::now_millis();
        let (generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            let item = state
                .file
                .items
                .iter_mut()
                .find(|i| i.id == item_id)
                .ok_or_else(|| LoopError::InvalidInput(format!("item not found: {item_id}")))?;
            item.check_spec = Some(check_spec);
            item.updated_at_ms = now_ms;
            state.generation = state.generation.saturating_add(1);
            (state.generation, state.file.clone())
        };
        self.persist_snapshot(project_id, project_root, generation, &snapshot, None)
    }

    /// Applies `start`, `pause`, `resume`, or `stop` to a project's loop.
    pub fn control(
        &self,
        project_id: &str,
        project_root: &Path,
        action: LoopControlAction,
    ) -> Result<LoopControlResponse, LoopError> {
        let snap = self.quota.snapshot();
        if matches!(action, LoopControlAction::Start | LoopControlAction::Resume)
            && snap.billing_mode == BillingMode::PayPerToken
        {
            return Err(LoopError::BillingModeRefused(
                "autonomous loop cannot start in pay_per_token billing mode without explicit opt-in"
                    .into(),
            ));
        }

        let now_ms = clock::now_millis();
        let (new_state, active_slots, generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            state.file.state = match action {
                LoopControlAction::Start | LoopControlAction::Resume => LoopRunState::Running,
                LoopControlAction::Pause => LoopRunState::Paused,
                LoopControlAction::Stop => LoopRunState::Stopped,
            };
            state.generation = state.generation.saturating_add(1);
            (
                state.file.state,
                state.active_workers,
                state.generation,
                state.file.clone(),
            )
        };

        self.persist_snapshot(project_id, project_root, generation, &snapshot, None)?;

        Ok(LoopControlResponse {
            state: new_state,
            active_slots,
            frontier_paused_until_ms: snap.frontier_paused_until_ms,
        })
    }

    /// Returns the live loop status for a specific project (or aggregated across
    /// all loaded projects when `project` is `None`).
    pub fn status(&self, project: Option<(&str, &Path)>) -> Result<LoopStatusResponse, LoopError> {
        let now_ms = clock::now_millis();
        let snap = self.quota.snapshot();
        let quota = LoopQuotaSummary {
            billing_mode: snap.billing_mode,
            frontier_slots_active: snap.frontier_slots_active,
            frontier_slots_max: snap.frontier_slots_max,
            frontier_paused_until_ms: snap.frontier_paused_until_ms,
            local_slots_active: snap.local_slots_active,
            local_slots_max: snap.local_slots_max,
            daily_pct: snap.daily_pct,
            weekly_pct: snap.weekly_pct,
            monthly_pct: snap.monthly_pct,
        };

        let mut map = crate::lock(&self.projects);
        if let Some((project_id, project_root)) = project {
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            state.file.refresh_day(now_ms);
            return Ok(LoopStatusResponse {
                state: state.file.state,
                queue: state.file.items.clone(),
                limits: state.file.limits.clone(),
                active_workers: state.active_workers,
                quota,
            });
        }

        let mut all_items = Vec::new();
        let mut active_workers = 0u32;
        let mut combined_state = LoopRunState::Idle;
        let mut limits = LoopLimits::default();
        for st in map.values_mut() {
            st.file.refresh_day(now_ms);
            all_items.extend(st.file.items.iter().cloned());
            active_workers = active_workers.saturating_add(st.active_workers);
            limits = st.file.limits.clone();
            if st.file.state == LoopRunState::Running {
                combined_state = LoopRunState::Running;
            } else if st.file.state == LoopRunState::Paused
                && combined_state != LoopRunState::Running
            {
                combined_state = LoopRunState::Paused;
            }
        }
        Ok(LoopStatusResponse {
            state: combined_state,
            queue: all_items,
            limits,
            active_workers,
            quota,
        })
    }

    /// Claims the highest-priority `Queued` item for `project_id`, executes its
    /// current stage in a fresh context via `runner`, mechanically validates
    /// the resulting [`StageArtifact`], persists the transition atomically,
    /// appends to `loop-events.<device>.jsonl`, and emits
    /// `CoreEvent::LoopStageChanged`.
    pub async fn step_once(
        &self,
        project_id: &str,
        project_root: &Path,
        runner: &dyn StageRunner,
        has_local_transport: bool,
    ) -> Result<StepOutcome, LoopError> {
        let now_ms = clock::now_millis();
        // 1. Claim the next eligible queued item if loop is Running.
        let (mut ctx, check_spec, claim_gen, snapshot_after_claim) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            state.file.refresh_day(now_ms);
            if state.file.state != LoopRunState::Running {
                return Ok(StepOutcome::Idle);
            }
            if state
                .file
                .daily_stage_count
                .saturating_add(state.active_workers)
                >= state.file.limits.max_daily_stages
            {
                return Err(LoopError::DailyLimitReached(
                    state.file.limits.max_daily_stages,
                ));
            }
            let next_idx = state
                .file
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.status == LoopItemStatus::Queued)
                .max_by(|(_, a), (_, b)| {
                    a.priority
                        .cmp(&b.priority)
                        .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                })
                .map(|(idx, _)| idx);
            let Some(idx) = next_idx else {
                return Ok(StepOutcome::Idle);
            };
            let limits = state.file.limits.clone();
            let item = &mut state.file.items[idx];
            item.status = LoopItemStatus::Running;
            item.updated_at_ms = now_ms;
            state.active_workers = state.active_workers.saturating_add(1);
            state.generation = state.generation.saturating_add(1);
            let check_spec = item.check_spec.clone();
            let ctx = StageContext {
                project_id: project_id.to_string(),
                project_root: state.root.clone(),
                item_id: item.id.clone(),
                title: item.title.clone(),
                prompt: item.prompt.clone(),
                stage: item.stage,
                read_only_auditor: item.stage == LoopStage::AdversarialReAudit,
                previous_artifact: item.last_artifact.clone(),
                check_result: None,
                prior_findings: item.last_findings.clone(),
                git_head: None,
                max_turns: limits.max_turns_per_stage,
                max_wall_clock_ms: limits.max_stage_wall_clock_ms,
            };
            (ctx, check_spec, state.generation, state.file.clone())
        };

        // RAII guard reverts Running -> Queued and decrements active_workers on
        // any early error, save failure, or async cancellation.
        let mut claim_guard = ClaimGuard::new(self, project_id, project_root, ctx.item_id.clone());

        self.persist_snapshot(
            project_id,
            project_root,
            claim_gen,
            &snapshot_after_claim,
            None,
        )?;

        // Offload blocking `git rev-parse HEAD` off the async runtime after
        // releasing `self.projects`.
        let root_for_git = ctx.project_root.clone();
        ctx.git_head = tokio::task::spawn_blocking(move || read_git_head(&root_for_git))
            .await
            .ok()
            .flatten();

        // RFC-1 L3: For `AdversarialReAudit`, run the ticket's declared `Check`
        // command out-of-band from `LoopEngine` outside the auditor LLM's shell
        // tool BEFORE invoking the auditor session. Spawn/runtime errors record
        // a failed `CheckRunResult` (`exit_code: -1`) instead of bailing out
        // before `settle_stage`, so `fix_cycles` advances and escalates cleanly (M5).
        if ctx.stage == LoopStage::AdversarialReAudit
            && let Some(ref spec) = check_spec
        {
            let secrets = crate::lock(&self.secrets).clone();
            let check_res = match run_check_out_of_band(&ctx.project_root, spec, &secrets).await {
                Ok(res) => res,
                Err(err) => {
                    let home = std::env::var_os("HOME").map(PathBuf::from);
                    let redactor = Redactor::with_home(&secrets, home.as_deref());
                    let redacted_output = redactor.redact(&err.to_string());
                    let output_hash = sha256_hex(redacted_output.as_bytes());
                    CheckRunResult {
                        command: spec.display_command(),
                        exit_code: -1,
                        redacted_output,
                        output_hash,
                        timed_out: false,
                    }
                }
            };
            ctx.check_result = Some(check_res);
        }

        // 2. Acquire a QuotaGovernor slot (frontier or local overflow).
        let permit = match self
            .quota
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: ctx.stage.is_local_eligible(),
                has_local_transport,
            })
            .await
        {
            Ok(grant) => grant,
            Err(QuotaError::BillingModeRefused(msg)) => {
                return Err(LoopError::BillingModeRefused(msg));
            }
        };

        // 3. Execute the fresh-context stage bounded by max_stage_wall_clock_ms.
        let stage_result = match tokio::time::timeout(
            Duration::from_millis(ctx.max_wall_clock_ms),
            runner.run_stage(ctx.clone()),
        )
        .await
        {
            Ok(res) => res,
            Err(_) => Err(LoopError::StageTimeout(ctx.max_wall_clock_ms)),
        };
        drop(permit);

        // 4. Disarm rollback guard and settle state transition atomically.
        claim_guard.disarm();
        self.settle_stage(project_id, project_root, &ctx, stage_result)
    }

    fn release_claim_back_to_queued(
        &self,
        project_id: &str,
        project_root: &Path,
        item_id: &str,
    ) -> Result<(), LoopError> {
        let now_ms = clock::now_millis();
        let (generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let Some(state) = map.get_mut(project_id) else {
                return Ok(());
            };
            state.active_workers = state.active_workers.saturating_sub(1);
            if let Some(item) = state.file.items.iter_mut().find(|i| i.id == item_id)
                && item.status == LoopItemStatus::Running
            {
                item.status = LoopItemStatus::Queued;
                item.updated_at_ms = now_ms;
            }
            state.generation = state.generation.saturating_add(1);
            (state.generation, state.file.clone())
        };
        self.persist_snapshot(project_id, project_root, generation, &snapshot, None)
    }

    fn settle_stage(
        &self,
        project_id: &str,
        project_root: &Path,
        ctx: &StageContext,
        result: Result<StageExecution, LoopError>,
    ) -> Result<StepOutcome, LoopError> {
        let now_ms = clock::now_millis();
        let mut core_event: Option<CoreEvent> = None;
        let mut log_record: Option<LoopEventRecord> = None;

        let (outcome, generation, snapshot) = {
            let mut map = crate::lock(&self.projects);
            let state = self.ensure_loaded(&mut map, project_id, project_root, now_ms)?;
            state.active_workers = state.active_workers.saturating_sub(1);
            state.file.refresh_day(now_ms);
            state.file.daily_stage_count = state.file.daily_stage_count.saturating_add(1);
            let limits = state.file.limits.clone();

            let idx = state
                .file
                .items
                .iter()
                .position(|i| i.id == ctx.item_id)
                .ok_or_else(|| {
                    LoopError::Storage(format!("claimed item {} vanished", ctx.item_id))
                })?;

            // Validate execution result + artifact + symlink containment + project-wide fresh-session invariant.
            let mut parsed_auditor_findings: Vec<AuditorFinding> = Vec::new();
            let validated = match result {
                Ok(mut exec) => {
                    if let Some(ref cr) = ctx.check_result {
                        exec.artifact.check_command = cr.command.clone();
                        exec.artifact.exit_code = cr.exit_code;
                        exec.artifact.output_hash = cr.output_hash.clone();
                    }
                    if ctx.stage == LoopStage::AdversarialReAudit {
                        // H2: Trust ONLY `LoopEngine`'s out-of-band `CheckRunResult`,
                        // never `exec.artifact.exit_code`. Missing `check_result`
                        // fails closed (`FAIL`).
                        let trusted_exit = ctx.check_result.as_ref().map(|cr| cr.exit_code);
                        let (passed, parsed) = parse_auditor_verdict(
                            exec.auditor_raw_verdict.as_deref(),
                            trusted_exit,
                        );
                        parsed_auditor_findings = parsed.findings;
                        exec.artifact.verdict = if passed { "pass".into() } else { "fail".into() };
                    }
                    match exec.artifact.validate(ctx.stage) {
                        Ok(verdict) => {
                            let symlink_bad = exec
                                .artifact
                                .report_path
                                .as_deref()
                                .filter(|p| !p.trim().is_empty())
                                .is_some_and(|rel| {
                                    !no_links(project_root, &project_root.join(rel))
                                });
                            if symlink_bad {
                                Err(LoopError::InvalidArtifact(
                                    "report_path traverses a symlink".into(),
                                ))
                            } else if state
                                .used_session_ids
                                .contains(exec.artifact.session_id.as_str())
                            {
                                Err(LoopError::DuplicateSessionId(
                                    exec.artifact.session_id.clone(),
                                ))
                            } else {
                                Ok((exec, verdict))
                            }
                        }
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            };

            let outcome = match validated {
                Ok((exec, verdict)) if verdict == "pass" => {
                    let from = ctx.stage;
                    let session_id = exec.artifact.session_id.clone();
                    let commit_sha = exec.artifact.commit_sha.clone();
                    state.used_session_ids.insert(session_id.clone());
                    let item = &mut state.file.items[idx];
                    item.session_ids.push(session_id.clone());
                    item.last_artifact = Some(exec.artifact);
                    item.last_findings.clear();
                    item.stage_retries = 0;
                    item.updated_at_ms = now_ms;

                    if let Some(next_stage) = from.next() {
                        item.stage = next_stage;
                        item.status = LoopItemStatus::Queued;
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from,
                            to: next_stage,
                            verdict: "pass".into(),
                            commit_sha: commit_sha.clone(),
                            session_id: session_id.clone(),
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from,
                            to: next_stage,
                            verdict: "pass".into(),
                            commit_sha,
                        });
                        StepOutcome::Advanced {
                            item_id: ctx.item_id.clone(),
                            from,
                            to: next_stage,
                            session_id,
                        }
                    } else {
                        // Terminal stage (`ResearchNextBottleneck`) finished.
                        item.status = LoopItemStatus::Completed;
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from,
                            to: from,
                            verdict: "pass".into(),
                            commit_sha: commit_sha.clone(),
                            session_id: session_id.clone(),
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from,
                            to: from,
                            verdict: "pass".into(),
                            commit_sha,
                        });

                        // Spawn at most `max_research_fanout` follow-up Audit items
                        // while respecting `max_queue_depth` and field length bounds.
                        let mut spawned = Vec::new();
                        let fanout_cap = limits.max_research_fanout as usize;
                        for proposal in exec.proposed_followups.into_iter() {
                            if spawned.len() >= fanout_cap {
                                break;
                            }
                            if state.file.active_depth() >= limits.max_queue_depth {
                                break;
                            }
                            if validate_item_fields(
                                &proposal.title,
                                &proposal.prompt,
                                "research_next_bottleneck",
                            )
                            .is_err()
                            {
                                continue;
                            }
                            let new_id = ulid::new();
                            state.file.items.push(LoopQueueItem {
                                id: new_id.clone(),
                                project_id: project_id.to_string(),
                                title: proposal.title,
                                prompt: proposal.prompt,
                                stage: LoopStage::Audit,
                                status: LoopItemStatus::Queued,
                                source: "research_next_bottleneck".into(),
                                priority: proposal.priority,
                                stage_retries: 0,
                                fix_cycles: 0,
                                session_ids: Vec::new(),
                                last_artifact: None,
                                escalation_reason: None,
                                check_spec: None,
                                last_findings: Vec::new(),
                                created_at_ms: now_ms,
                                updated_at_ms: now_ms,
                            });
                            spawned.push(new_id);
                        }
                        StepOutcome::Completed {
                            item_id: ctx.item_id.clone(),
                            session_id,
                            spawned_followups: spawned,
                        }
                    }
                }
                Ok((exec, _fail_verdict)) if ctx.stage == LoopStage::AdversarialReAudit => {
                    // Adversarial Re-Audit FAIL routes back to Build (max_fix_cycles = 3)
                    // with structured findings attached.
                    let session_id = exec.artifact.session_id.clone();
                    let commit_sha = exec.artifact.commit_sha.clone();
                    state.used_session_ids.insert(session_id.clone());
                    let item = &mut state.file.items[idx];
                    item.session_ids.push(session_id.clone());
                    item.last_artifact = Some(exec.artifact);
                    item.last_findings = parsed_auditor_findings;
                    item.fix_cycles = item.fix_cycles.saturating_add(1);
                    item.updated_at_ms = now_ms;
                    let fix_cycles = item.fix_cycles;

                    if fix_cycles >= limits.max_fix_cycles {
                        let reason = format!(
                            "adversarial re-audit failed after {} fix cycles",
                            fix_cycles
                        );
                        item.status = LoopItemStatus::Escalated;
                        item.escalation_reason = Some(reason.clone());
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: LoopStage::AdversarialReAudit,
                            to: LoopStage::AdversarialReAudit,
                            verdict: "escalated".into(),
                            commit_sha: commit_sha.clone(),
                            session_id,
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: LoopStage::AdversarialReAudit,
                            to: LoopStage::AdversarialReAudit,
                            verdict: "escalated".into(),
                            commit_sha,
                        });
                        StepOutcome::Escalated {
                            item_id: ctx.item_id.clone(),
                            stage: LoopStage::AdversarialReAudit,
                            reason,
                        }
                    } else {
                        item.stage = LoopStage::Build;
                        item.stage_retries = 0;
                        item.status = LoopItemStatus::Queued;
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: LoopStage::AdversarialReAudit,
                            to: LoopStage::Build,
                            verdict: "fail".into(),
                            commit_sha: commit_sha.clone(),
                            session_id,
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: LoopStage::AdversarialReAudit,
                            to: LoopStage::Build,
                            verdict: "fail".into(),
                            commit_sha,
                        });
                        StepOutcome::RetryScheduled {
                            item_id: ctx.item_id.clone(),
                            stage: LoopStage::Build,
                            retries: 0,
                            fix_cycles,
                        }
                    }
                }
                Ok((exec, _fail_verdict)) => {
                    let reason = format!(
                        "stage {:?} returned fail verdict (exit_code={})",
                        ctx.stage, exec.artifact.exit_code
                    );
                    let session_id = exec.artifact.session_id.clone();
                    state.used_session_ids.insert(session_id.clone());
                    let item = &mut state.file.items[idx];
                    item.session_ids.push(session_id.clone());
                    item.last_artifact = Some(exec.artifact);
                    item.stage_retries = item.stage_retries.saturating_add(1);
                    item.updated_at_ms = now_ms;
                    let retries = item.stage_retries;
                    let fix_cycles = item.fix_cycles;

                    if retries >= limits.max_stage_retries {
                        let esc_reason = format!(
                            "stage {:?} exhausted {} retries: {}",
                            ctx.stage, retries, reason
                        );
                        item.status = LoopItemStatus::Escalated;
                        item.escalation_reason = Some(esc_reason.clone());
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: ctx.stage,
                            to: ctx.stage,
                            verdict: "escalated".into(),
                            commit_sha: None,
                            session_id,
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: ctx.stage,
                            to: ctx.stage,
                            verdict: "escalated".into(),
                            commit_sha: None,
                        });
                        StepOutcome::Escalated {
                            item_id: ctx.item_id.clone(),
                            stage: ctx.stage,
                            reason: esc_reason,
                        }
                    } else {
                        item.status = LoopItemStatus::Queued;
                        StepOutcome::RetryScheduled {
                            item_id: ctx.item_id.clone(),
                            stage: ctx.stage,
                            retries,
                            fix_cycles,
                        }
                    }
                }
                Err(err) => {
                    let item = &mut state.file.items[idx];
                    item.stage_retries = item.stage_retries.saturating_add(1);
                    item.updated_at_ms = now_ms;
                    let retries = item.stage_retries;
                    let fix_cycles = item.fix_cycles;

                    if retries >= limits.max_stage_retries {
                        let esc_reason = format!(
                            "stage {:?} exhausted {} retries: {}",
                            ctx.stage, retries, err
                        );
                        item.status = LoopItemStatus::Escalated;
                        item.escalation_reason = Some(esc_reason.clone());
                        state.event_seq = state.event_seq.saturating_add(1);
                        log_record = Some(LoopEventRecord {
                            ts_ms: now_ms,
                            device: self.device_id.clone(),
                            seq: state.event_seq,
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: ctx.stage,
                            to: ctx.stage,
                            verdict: "escalated".into(),
                            commit_sha: None,
                            session_id: String::new(),
                        });
                        core_event = Some(CoreEvent::LoopStageChanged {
                            project_id: project_id.to_string(),
                            item_id: ctx.item_id.clone(),
                            from: ctx.stage,
                            to: ctx.stage,
                            verdict: "escalated".into(),
                            commit_sha: None,
                        });
                        StepOutcome::Escalated {
                            item_id: ctx.item_id.clone(),
                            stage: ctx.stage,
                            reason: esc_reason,
                        }
                    } else {
                        item.status = LoopItemStatus::Queued;
                        StepOutcome::RetryScheduled {
                            item_id: ctx.item_id.clone(),
                            stage: ctx.stage,
                            retries,
                            fix_cycles,
                        }
                    }
                }
            };

            prune_terminal_items(&mut state.file.items);
            state.generation = state.generation.saturating_add(1);
            (outcome, state.generation, state.file.clone())
        };

        self.persist_snapshot(
            project_id,
            project_root,
            generation,
            &snapshot,
            log_record.as_ref(),
        )?;
        if let Some(event) = core_event {
            self.events.emit(event);
        }
        Ok(outcome)
    }
}

fn is_terminal_status(status: LoopItemStatus) -> bool {
    matches!(
        status,
        LoopItemStatus::Completed
            | LoopItemStatus::Escalated
            | LoopItemStatus::Cancelled
            | LoopItemStatus::Verified
    )
}

/// Retains at most `MAX_TERMINAL_ITEMS` newest terminal items so
/// `loop-queue.json` cannot grow without bound.
fn prune_terminal_items(items: &mut Vec<LoopQueueItem>) {
    let terminal_count = items
        .iter()
        .filter(|i| is_terminal_status(i.status))
        .count();
    if terminal_count <= MAX_TERMINAL_ITEMS {
        return;
    }
    let mut to_drop = terminal_count - MAX_TERMINAL_ITEMS;
    items.retain(|i| {
        if to_drop > 0 && is_terminal_status(i.status) {
            to_drop -= 1;
            false
        } else {
            true
        }
    });
}

pub fn queue_file_path(project_root: &Path) -> PathBuf {
    project_root.join(APP_FOLDER).join(LOOP_QUEUE_FILE)
}

pub fn events_file_path(project_root: &Path, device_id: &str) -> PathBuf {
    project_root.join(APP_FOLDER).join(format!(
        "loop-events.{}.jsonl",
        sanitize_device_id(device_id)
    ))
}

fn sanitize_device_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "local".to_string()
    } else {
        cleaned
    }
}

fn load_queue_file(
    project_root: &Path,
    path: &Path,
    now_ms: u64,
) -> Result<LoopQueueFile, LoopError> {
    if !no_links(project_root, path) {
        return Err(LoopError::Storage(
            "refused symlink in loop-queue.json path".into(),
        ));
    }
    if !path.exists() {
        return Ok(LoopQueueFile::new(now_ms));
    }
    use std::io::Read;
    let file = open_nofollow_read(path).map_err(|e| LoopError::Storage(e.to_string()))?;
    let mut bytes = Vec::new();
    file.take(QUEUE_JSON_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| LoopError::Storage(e.to_string()))?;
    if bytes.len() > QUEUE_JSON_CAP {
        return Err(LoopError::Storage(
            "loop-queue.json exceeds size cap".into(),
        ));
    }
    let mut parsed: LoopQueueFile =
        serde_json::from_slice(&bytes).map_err(|e| LoopError::Storage(e.to_string()))?;
    parsed.limits = parsed.limits.clamped();
    // H3: Never trust `check_spec` deserialized from untrusted project JSON.
    // `check_spec` must be registered explicitly in-memory via `set_item_check`.
    for item in &mut parsed.items {
        item.check_spec = None;
    }
    Ok(parsed)
}

fn save_queue_file(
    project_root: &Path,
    path: &Path,
    file: &LoopQueueFile,
) -> Result<(), LoopError> {
    if !no_links(project_root, path) {
        return Err(LoopError::Storage(
            "refused symlink in loop-queue.json path".into(),
        ));
    }
    let mut bytes =
        serde_json::to_vec_pretty(file).map_err(|e| LoopError::Storage(e.to_string()))?;
    if bytes.len() > QUEUE_JSON_CAP {
        let mut trimmed = file.clone();
        while bytes.len() > QUEUE_JSON_CAP {
            if let Some(pos) = trimmed
                .items
                .iter()
                .position(|i| is_terminal_status(i.status))
            {
                trimmed.items.remove(pos);
                bytes = serde_json::to_vec_pretty(&trimmed)
                    .map_err(|e| LoopError::Storage(e.to_string()))?;
            } else {
                return Err(LoopError::Storage(
                    "loop-queue.json exceeds size cap".into(),
                ));
            }
        }
    }
    write_atomic_0600(path, &bytes).map_err(|e| LoopError::Storage(e.to_string()))
}

fn append_loop_event(
    project_root: &Path,
    device_id: &str,
    record: &LoopEventRecord,
) -> Result<(), LoopError> {
    let path = events_file_path(project_root, device_id);
    if !no_links(project_root, &path) {
        return Err(LoopError::Storage(
            "refused symlink in loop-events.jsonl path".into(),
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LoopError::Storage(e.to_string()))?;
    }
    let mut line = serde_json::to_vec(record).map_err(|e| LoopError::Storage(e.to_string()))?;
    if line.len() > LINE_CAP {
        return Err(LoopError::Storage(
            "loop event line exceeds LINE_CAP".into(),
        ));
    }
    line.push(b'\n');

    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts
        .open(&path)
        .map_err(|e| LoopError::Storage(e.to_string()))?;
    file.write_all(&line)
        .and_then(|()| file.sync_all())
        .map_err(|e| LoopError::Storage(e.to_string()))
}

/// Reads and merges all `loop-events.*.jsonl` files for a project ordered by
/// `(ts_ms, device, seq)`, skipping malformed or oversized lines, enforcing
/// total byte and record caps, and refusing symlinks.
pub fn read_loop_events(project_root: &Path) -> Vec<LoopEventRecord> {
    use std::io::{BufRead, Read};

    let dir = project_root.join(APP_FOLDER);
    if !no_links(project_root, &dir) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut total_bytes_read = 0usize;

    for entry in entries.flatten() {
        if total_bytes_read >= MAX_EVENTS_TOTAL_BYTES || records.len() >= MAX_EVENTS_RECORDS {
            break;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("loop-events.") || !name.ends_with(".jsonl") {
            continue;
        }
        if !no_links(project_root, &path) {
            continue;
        }
        let Ok(file) = open_nofollow_read(&path) else {
            continue;
        };
        let remaining_budget = MAX_EVENTS_TOTAL_BYTES.saturating_sub(total_bytes_read);
        let mut reader = io::BufReader::new(file.take(remaining_budget as u64));
        let mut line_buf = Vec::new();
        let mut skipping_oversized = false;

        loop {
            if records.len() >= MAX_EVENTS_RECORDS {
                break;
            }
            let Ok(available) = reader.fill_buf() else {
                break;
            };
            if available.is_empty() {
                if !skipping_oversized
                    && !line_buf.is_empty()
                    && let Ok(rec) = serde_json::from_slice::<LoopEventRecord>(&line_buf)
                    && seen.insert((rec.device.clone(), rec.seq))
                {
                    records.push(rec);
                }
                break;
            }
            let (consume, found_nl) = match available.iter().position(|&b| b == b'\n') {
                Some(pos) => (pos + 1, true),
                None => (available.len(), false),
            };
            let chunk = &available[..if found_nl { consume - 1 } else { consume }];
            if !skipping_oversized {
                if line_buf.len().saturating_add(chunk.len()) > LINE_CAP {
                    line_buf.clear();
                    skipping_oversized = true;
                } else {
                    line_buf.extend_from_slice(chunk);
                }
            }
            reader.consume(consume);
            total_bytes_read = total_bytes_read.saturating_add(consume);
            if found_nl {
                if !skipping_oversized
                    && !line_buf.is_empty()
                    && let Ok(rec) = serde_json::from_slice::<LoopEventRecord>(&line_buf)
                    && seen.insert((rec.device.clone(), rec.seq))
                {
                    records.push(rec);
                }
                line_buf.clear();
                skipping_oversized = false;
            }
        }
    }
    records.sort_by(|a, b| {
        a.ts_ms
            .cmp(&b.ts_ms)
            .then_with(|| a.device.cmp(&b.device))
            .then_with(|| a.seq.cmp(&b.seq))
    });
    records
}

fn utc_day(millis: u64) -> String {
    clock::rfc3339(millis)[..10].to_string()
}

fn read_git_head(project_root: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(project_root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::testutil::CaptureSink;

    struct ScriptedRunner {
        counter: AtomicUsize,
        mode: Mutex<ScriptMode>,
    }

    #[derive(Clone)]
    enum ScriptMode {
        AlwaysPass { followups: Vec<FollowupProposal> },
        ReuseSessionId(String),
        InvalidArtifactMissingProof,
        AlwaysFailCheck,
        AdversarialFailCount(usize),
    }

    impl ScriptedRunner {
        fn always_pass(followups: Vec<FollowupProposal>) -> Self {
            Self {
                counter: AtomicUsize::new(0),
                mode: Mutex::new(ScriptMode::AlwaysPass { followups }),
            }
        }

        fn new(mode: ScriptMode) -> Self {
            Self {
                counter: AtomicUsize::new(0),
                mode: Mutex::new(mode),
            }
        }
    }

    impl StageRunner for ScriptedRunner {
        fn run_stage<'a>(
            &'a self,
            ctx: StageContext,
        ) -> BoxFuture<'a, Result<StageExecution, LoopError>> {
            let n = self.counter.fetch_add(1, Ordering::SeqCst);
            let mode = crate::lock(&self.mode).clone();
            Box::pin(async move {
                let now = clock::now_millis();
                match mode {
                    ScriptMode::AlwaysPass { followups } => Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: ctx.stage,
                            session_id: format!("sess-{n}"),
                            commit_sha: Some(format!("deadbeef{n:04}")),
                            report_path: None,
                            touched_files: vec!["src/lib.rs".into()],
                            check_command: "cargo test".into(),
                            exit_code: 0,
                            output_hash: format!("sha256-{n}"),
                            verdict: "pass".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: if ctx.stage == LoopStage::ResearchNextBottleneck {
                            followups
                        } else {
                            Vec::new()
                        },
                        auditor_raw_verdict: (ctx.stage == LoopStage::AdversarialReAudit).then(
                            || {
                                serde_json::json!({
                                    "verdict": "pass",
                                    "diffCitations": ["src/lib.rs:1-10"],
                                    "findings": []
                                })
                                .to_string()
                            },
                        ),
                    }),
                    ScriptMode::ReuseSessionId(fixed) => Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: ctx.stage,
                            session_id: fixed,
                            commit_sha: Some("abc1234".into()),
                            report_path: None,
                            touched_files: vec![],
                            check_command: "cargo test".into(),
                            exit_code: 0,
                            output_hash: "h".into(),
                            verdict: "pass".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: Vec::new(),
                        auditor_raw_verdict: None,
                    }),
                    ScriptMode::InvalidArtifactMissingProof => Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: ctx.stage,
                            session_id: format!("sess-{n}"),
                            commit_sha: None,
                            report_path: None,
                            touched_files: vec![],
                            check_command: "cargo test".into(),
                            exit_code: 0,
                            output_hash: "h".into(),
                            verdict: "pass".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: Vec::new(),
                        auditor_raw_verdict: None,
                    }),
                    ScriptMode::AlwaysFailCheck => Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: ctx.stage,
                            session_id: format!("sess-{n}"),
                            commit_sha: None,
                            report_path: Some("docs/audit.md".into()),
                            touched_files: vec![],
                            check_command: "cargo test".into(),
                            exit_code: 1,
                            output_hash: "h".into(),
                            verdict: "fail".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: Vec::new(),
                        auditor_raw_verdict: None,
                    }),
                    ScriptMode::AdversarialFailCount(max_fails) => {
                        let fail = ctx.stage == LoopStage::AdversarialReAudit && n < max_fails;
                        Ok(StageExecution {
                            artifact: StageArtifact {
                                stage: ctx.stage,
                                session_id: format!("sess-{n}"),
                                commit_sha: Some(format!("cafe{n:04}")),
                                report_path: None,
                                touched_files: vec![],
                                check_command: "cargo test".into(),
                                exit_code: if fail { 1 } else { 0 },
                                output_hash: format!("h-{n}"),
                                verdict: if fail { "fail".into() } else { "pass".into() },
                                completed_at_ms: now,
                            },
                            proposed_followups: Vec::new(),
                            auditor_raw_verdict: (ctx.stage == LoopStage::AdversarialReAudit).then(
                                || {
                                    if fail {
                                        serde_json::json!({
                                            "verdict": "fail",
                                            "diffCitations": ["src/lib.rs:42"],
                                            "findings": [{
                                                "severity": "blocker",
                                                "summary": "deliberate bug caught"
                                            }]
                                        })
                                        .to_string()
                                    } else {
                                        serde_json::json!({
                                            "verdict": "pass",
                                            "diffCitations": ["src/lib.rs:42"],
                                            "findings": []
                                        })
                                        .to_string()
                                    }
                                },
                            ),
                        })
                    }
                }
            })
        }
    }

    fn make_engine() -> (LoopEngine, CaptureSink, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let sink = CaptureSink::default();
        let gov = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink.clone()), 0));
        let engine = LoopEngine::new("dev-test", gov, Arc::new(sink.clone()));
        (engine, sink, dir)
    }

    #[test]
    fn stage_artifact_validation_rejects_bad_proofs_and_paths() {
        let valid = StageArtifact {
            stage: LoopStage::Audit,
            session_id: "s1".into(),
            commit_sha: None,
            report_path: Some("reports/audit.md".into()),
            touched_files: vec![],
            check_command: "cargo test".into(),
            exit_code: 0,
            output_hash: "abc".into(),
            verdict: "pass".into(),
            completed_at_ms: 1,
        };
        assert_eq!(valid.validate(LoopStage::Audit).unwrap(), "pass");

        let mut traversal = valid.clone();
        traversal.report_path = Some("../secret.txt".into());
        assert!(matches!(
            traversal.validate(LoopStage::Audit),
            Err(LoopError::InvalidArtifact(_))
        ));

        let mut bad_exit = valid.clone();
        bad_exit.exit_code = 1;
        assert!(matches!(
            bad_exit.validate(LoopStage::Audit),
            Err(LoopError::InvalidArtifact(_))
        ));

        let mut wrong_stage = valid.clone();
        wrong_stage.stage = LoopStage::Build;
        assert!(matches!(
            wrong_stage.validate(LoopStage::Audit),
            Err(LoopError::InvalidArtifact(_))
        ));
    }

    #[tokio::test]
    async fn full_7_stage_chain_uses_fresh_sessions_and_caps_research_fanout() {
        let (engine, sink, dir) = make_engine();
        let enq = engine
            .enqueue(
                "p1",
                dir.path(),
                "Audit loop".into(),
                "Check edge cases".into(),
                LoopStage::Audit,
                "user".into(),
                10,
            )
            .unwrap();
        assert_eq!(enq.stage, LoopStage::Audit);
        engine
            .set_item_check(
                "p1",
                dir.path(),
                &enq.item_id,
                CheckSpec {
                    program: "true".into(),
                    args: vec![],
                    timeout_ms: 5_000,
                },
            )
            .unwrap();
        engine
            .control("p1", dir.path(), LoopControlAction::Start)
            .unwrap();

        let runner = ScriptedRunner::always_pass(vec![
            FollowupProposal {
                title: "Followup 1".into(),
                prompt: "Investigate hotspot 1".into(),
                priority: 5,
            },
            FollowupProposal {
                title: "Followup 2 (must be dropped by max_research_fanout=1)".into(),
                prompt: "Investigate hotspot 2".into(),
                priority: 5,
            },
        ]);

        let expected_edges = [
            (LoopStage::Audit, LoopStage::Ticket),
            (LoopStage::Ticket, LoopStage::Build),
            (LoopStage::Build, LoopStage::ChaosFuzz),
            (LoopStage::ChaosFuzz, LoopStage::AdversarialReAudit),
            (LoopStage::AdversarialReAudit, LoopStage::DocsSync),
            (LoopStage::DocsSync, LoopStage::ResearchNextBottleneck),
        ];
        for (from, to) in expected_edges {
            let out = engine
                .step_once("p1", dir.path(), &runner, false)
                .await
                .unwrap();
            assert!(
                matches!(out, StepOutcome::Advanced { from: f, to: t, .. } if f == from && t == to),
                "expected {from:?}->{to:?}, got {out:?}"
            );
        }

        let final_out = engine
            .step_once("p1", dir.path(), &runner, false)
            .await
            .unwrap();
        match final_out {
            StepOutcome::Completed {
                spawned_followups, ..
            } => {
                assert_eq!(
                    spawned_followups.len(),
                    1,
                    "max_research_fanout = 1 must cap follow-ups"
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        let status = engine.status(Some(("p1", dir.path()))).unwrap();
        let orig = status.queue.iter().find(|i| i.id == enq.item_id).unwrap();
        assert_eq!(orig.status, LoopItemStatus::Completed);
        assert_eq!(orig.session_ids.len(), 7);
        let unique: HashSet<&str> = orig.session_ids.iter().map(String::as_str).collect();
        assert_eq!(
            unique.len(),
            7,
            "every stage must use a distinct session_id"
        );

        let events = read_loop_events(dir.path());
        assert_eq!(events.len(), 7);
        assert!(
            sink.events()
                .iter()
                .any(|e| matches!(e, CoreEvent::LoopStageChanged { .. }))
        );
    }

    #[tokio::test]
    async fn enforces_max_queue_depth_retries_duplicate_session_and_daily_limit() {
        let (engine, _sink, dir) = make_engine();

        // 1. max_queue_depth = 50
        for i in 0..DEFAULT_MAX_QUEUE_DEPTH {
            engine
                .enqueue(
                    "p-depth",
                    dir.path(),
                    format!("item {i}"),
                    "p".into(),
                    LoopStage::Audit,
                    "user".into(),
                    1,
                )
                .unwrap();
        }
        let err = engine
            .enqueue(
                "p-depth",
                dir.path(),
                "overflow".into(),
                "p".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap_err();
        assert_eq!(err, LoopError::QueueFull(DEFAULT_MAX_QUEUE_DEPTH));

        // 2. Duplicate session_id and invalid artifact escalate after max_stage_retries = 2.
        let dir2 = tempfile::tempdir().unwrap();
        engine
            .enqueue(
                "p-dup",
                dir2.path(),
                "dup test".into(),
                "p".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-dup", dir2.path(), LoopControlAction::Start)
            .unwrap();
        let dup_runner = ScriptedRunner::new(ScriptMode::ReuseSessionId("same-sess".into()));
        // Stage 1 (Audit -> Ticket) uses "same-sess".
        assert!(matches!(
            engine
                .step_once("p-dup", dir2.path(), &dup_runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::Ticket,
                ..
            }
        ));
        // Stage 2 (Ticket) reuses "same-sess" -> refused retry #1, then retry #2 -> Escalated!
        assert!(matches!(
            engine
                .step_once("p-dup", dir2.path(), &dup_runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled { retries: 1, .. }
        ));
        assert!(matches!(
            engine
                .step_once("p-dup", dir2.path(), &dup_runner, false)
                .await
                .unwrap(),
            StepOutcome::Escalated {
                stage: LoopStage::Ticket,
                ..
            }
        ));

        // 3. Missing proof artifact cannot advance and escalates after max_stage_retries = 2.
        let dir3 = tempfile::tempdir().unwrap();
        engine
            .enqueue(
                "p-bad",
                dir3.path(),
                "bad artifact".into(),
                "p".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-bad", dir3.path(), LoopControlAction::Start)
            .unwrap();
        let bad_runner = ScriptedRunner::new(ScriptMode::InvalidArtifactMissingProof);
        assert!(matches!(
            engine
                .step_once("p-bad", dir3.path(), &bad_runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled { retries: 1, .. }
        ));
        assert!(matches!(
            engine
                .step_once("p-bad", dir3.path(), &bad_runner, false)
                .await
                .unwrap(),
            StepOutcome::Escalated { .. }
        ));

        // 4. max_daily_stages cap enforced.
        let dir4 = tempfile::tempdir().unwrap();
        engine
            .set_limits(
                "p-daily",
                dir4.path(),
                LoopLimits {
                    max_daily_stages: 1,
                    ..LoopLimits::default()
                },
            )
            .unwrap();
        engine
            .enqueue(
                "p-daily",
                dir4.path(),
                "daily cap".into(),
                "p".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-daily", dir4.path(), LoopControlAction::Start)
            .unwrap();
        let ok_runner = ScriptedRunner::always_pass(vec![]);
        assert!(matches!(
            engine
                .step_once("p-daily", dir4.path(), &ok_runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced { .. }
        ));
        let err = engine
            .step_once("p-daily", dir4.path(), &ok_runner, false)
            .await
            .unwrap_err();
        assert_eq!(err, LoopError::DailyLimitReached(1));
    }

    #[tokio::test]
    async fn adversarial_fail_routes_to_build_and_escalates_at_max_fix_cycles() {
        let (engine, _sink, dir) = make_engine();
        engine
            .enqueue(
                "p-fix",
                dir.path(),
                "fix cycle".into(),
                "p".into(),
                LoopStage::AdversarialReAudit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-fix", dir.path(), LoopControlAction::Start)
            .unwrap();

        let runner = ScriptedRunner::new(ScriptMode::AdversarialFailCount(100));
        // Fix cycle 1: AdversarialReAudit FAIL -> Build -> ChaosFuzz -> AdversarialReAudit
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled {
                stage: LoopStage::Build,
                fix_cycles: 1,
                ..
            }
        ));
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::ChaosFuzz,
                ..
            }
        ));
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::AdversarialReAudit,
                ..
            }
        ));
        // Fix cycle 2 -> Build -> ChaosFuzz -> AdversarialReAudit
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled {
                stage: LoopStage::Build,
                fix_cycles: 2,
                ..
            }
        ));
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::ChaosFuzz,
                ..
            }
        ));
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::AdversarialReAudit,
                ..
            }
        ));
        // Fix cycle 3 -> Escalated!
        assert!(matches!(
            engine
                .step_once("p-fix", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Escalated {
                stage: LoopStage::AdversarialReAudit,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn atomic_crash_recovery_and_pause_resume_preserve_queue_state() {
        let (engine, _sink, dir) = make_engine();
        let enq = engine
            .enqueue(
                "p-rec",
                dir.path(),
                "crash test".into(),
                "p".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-rec", dir.path(), LoopControlAction::Start)
            .unwrap();
        // Pause blocks dispatch while preserving queued items.
        engine
            .control("p-rec", dir.path(), LoopControlAction::Pause)
            .unwrap();
        let runner = ScriptedRunner::always_pass(vec![]);
        assert_eq!(
            engine
                .step_once("p-rec", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Idle
        );

        // Simulate unclean crash leaving item in Running state on disk.
        let qpath = queue_file_path(dir.path());
        let mut on_disk: LoopQueueFile =
            serde_json::from_slice(&std::fs::read(&qpath).unwrap()).unwrap();
        on_disk.items[0].status = LoopItemStatus::Running;
        write_atomic_0600(&qpath, &serde_json::to_vec(&on_disk).unwrap()).unwrap();

        // Fresh engine instance recovers Running -> Queued automatically.
        let sink2 = CaptureSink::default();
        let gov2 = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink2.clone()), 0));
        let engine2 = LoopEngine::new("dev-test", gov2, Arc::new(sink2));
        let st = engine2.status(Some(("p-rec", dir.path()))).unwrap();
        assert_eq!(st.queue[0].id, enq.item_id);
        assert_eq!(st.queue[0].status, LoopItemStatus::Queued);

        // Resume advances cleanly.
        engine2
            .control("p-rec", dir.path(), LoopControlAction::Resume)
            .unwrap();
        assert!(matches!(
            engine2
                .step_once("p-rec", dir.path(), &runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::Ticket,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn check_failure_verdict_escalates_after_max_stage_retries() {
        let (engine, _sink, dir) = make_engine();
        engine
            .enqueue(
                "p-fail",
                dir.path(),
                "failing stage".into(),
                "p".into(),
                LoopStage::Build,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-fail", dir.path(), LoopControlAction::Start)
            .unwrap();
        let fail_runner = ScriptedRunner::new(ScriptMode::AlwaysFailCheck);
        assert!(matches!(
            engine
                .step_once("p-fail", dir.path(), &fail_runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled { retries: 1, .. }
        ));
        assert!(matches!(
            engine
                .step_once("p-fail", dir.path(), &fail_runner, false)
                .await
                .unwrap(),
            StepOutcome::Escalated {
                stage: LoopStage::Build,
                ..
            }
        ));
    }

    #[test]
    fn h1_clamps_untrusted_loop_limits_from_disk_and_set_limits() {
        let (engine, _sink, dir) = make_engine();
        let qpath = queue_file_path(dir.path());
        let mut tampered = LoopQueueFile::new(clock::now_millis());
        tampered.limits = LoopLimits {
            max_daily_stages: 0,
            max_queue_depth: 999_999,
            max_turns_per_stage: 0,
            max_stage_wall_clock_ms: 10,
            max_research_fanout: 999,
            max_stage_retries: 0,
            max_fix_cycles: 999,
        };
        write_atomic_0600(&qpath, &serde_json::to_vec(&tampered).unwrap()).unwrap();

        let status = engine.status(Some(("p-h1", dir.path()))).unwrap();
        assert_eq!(status.limits.max_daily_stages, 1);
        assert_eq!(status.limits.max_queue_depth, HARD_MAX_QUEUE_DEPTH);
        assert_eq!(status.limits.max_turns_per_stage, 1);
        assert_eq!(
            status.limits.max_stage_wall_clock_ms,
            HARD_MIN_STAGE_WALL_CLOCK_MS
        );
        assert_eq!(status.limits.max_research_fanout, HARD_MAX_RESEARCH_FANOUT);
        assert_eq!(status.limits.max_stage_retries, 1);
        assert_eq!(status.limits.max_fix_cycles, HARD_MAX_FIX_CYCLES);

        engine
            .set_limits(
                "p-h1",
                dir.path(),
                LoopLimits {
                    max_daily_stages: u32::MAX,
                    max_queue_depth: 0,
                    max_turns_per_stage: u32::MAX,
                    max_stage_wall_clock_ms: u64::MAX,
                    max_research_fanout: u32::MAX,
                    max_stage_retries: u32::MAX,
                    max_fix_cycles: 0,
                },
            )
            .unwrap();
        let status2 = engine.status(Some(("p-h1", dir.path()))).unwrap();
        assert_eq!(status2.limits.max_daily_stages, HARD_MAX_DAILY_STAGES);
        assert_eq!(status2.limits.max_queue_depth, 1);
        assert_eq!(status2.limits.max_turns_per_stage, HARD_MAX_TURNS_PER_STAGE);
        assert_eq!(
            status2.limits.max_stage_wall_clock_ms,
            HARD_MAX_STAGE_WALL_CLOCK_MS
        );
        assert_eq!(status2.limits.max_stage_retries, HARD_MAX_STAGE_RETRIES);
        assert_eq!(status2.limits.max_fix_cycles, 1);
    }

    #[test]
    fn h2_stale_generation_cannot_overwrite_newer_disk_snapshot() {
        let (engine, _sink, dir) = make_engine();
        let mut older = LoopQueueFile::new(clock::now_millis());
        older.state = LoopRunState::Paused;
        let mut newer = older.clone();
        newer.state = LoopRunState::Running;

        engine
            .persist_snapshot("p-h2", dir.path(), 2, &newer, None)
            .unwrap();
        engine
            .persist_snapshot("p-h2", dir.path(), 1, &older, None)
            .unwrap();

        let on_disk: LoopQueueFile =
            serde_json::from_slice(&std::fs::read(queue_file_path(dir.path())).unwrap()).unwrap();
        assert_eq!(on_disk.state, LoopRunState::Running);
    }

    #[tokio::test]
    async fn h3_and_h4_claim_guard_reverts_on_cancel_and_blocks_concurrent_daily_overshoot() {
        struct SlowRunner {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }
        impl StageRunner for SlowRunner {
            fn run_stage<'a>(
                &'a self,
                ctx: StageContext,
            ) -> BoxFuture<'a, Result<StageExecution, LoopError>> {
                let started = self.started.clone();
                let release = self.release.clone();
                Box::pin(async move {
                    started.notify_waiters();
                    release.notified().await;
                    Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: ctx.stage,
                            session_id: format!("slow-{}", ulid::new()),
                            commit_sha: Some("abc1234".into()),
                            report_path: None,
                            touched_files: vec![],
                            check_command: "cargo test".into(),
                            exit_code: 0,
                            output_hash: "ok".into(),
                            verdict: "pass".into(),
                            completed_at_ms: clock::now_millis(),
                        },
                        proposed_followups: vec![],
                        auditor_raw_verdict: None,
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let sink = CaptureSink::default();
        let gov = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink.clone()), 0));
        let engine = Arc::new(LoopEngine::new("dev-h3", gov, Arc::new(sink)));
        engine
            .set_limits(
                "p-h34",
                dir.path(),
                LoopLimits {
                    max_daily_stages: 1,
                    ..LoopLimits::default()
                },
            )
            .unwrap();
        engine
            .enqueue(
                "p-h34",
                dir.path(),
                "item 1".into(),
                "prompt 1".into(),
                LoopStage::Audit,
                "user".into(),
                2,
            )
            .unwrap();
        engine
            .enqueue(
                "p-h34",
                dir.path(),
                "item 2".into(),
                "prompt 2".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .control("p-h34", dir.path(), LoopControlAction::Start)
            .unwrap();

        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let runner = Arc::new(SlowRunner {
            started: started.clone(),
            release: release.clone(),
        });

        let eng_bg = engine.clone();
        let root_bg = dir.path().to_path_buf();
        let runner_bg = runner.clone();
        let handle = tokio::spawn(async move {
            eng_bg
                .step_once("p-h34", &root_bg, runner_bg.as_ref(), false)
                .await
        });
        started.notified().await;

        // H4: While worker 1 holds the single daily stage slot, worker 2 must be
        // refused with DailyLimitReached(1) rather than overshooting.
        let overshoot = engine
            .step_once("p-h34", dir.path(), runner.as_ref(), false)
            .await
            .unwrap_err();
        assert_eq!(overshoot, LoopError::DailyLimitReached(1));

        // H3: Aborting worker 1 mid-stage triggers ClaimGuard::drop, reverting
        // Running -> Queued and active_workers -> 0.
        handle.abort();
        let _ = handle.await;
        let st = engine.status(Some(("p-h34", dir.path()))).unwrap();
        assert_eq!(st.active_workers, 0);
        assert!(st.queue.iter().all(|i| i.status == LoopItemStatus::Queued));
    }

    #[tokio::test]
    async fn h5_project_wide_used_session_ids_blocks_reuse_across_items_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let sink = CaptureSink::default();
        let gov = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink.clone()), 0));
        let engine = LoopEngine::new("dev-h5", gov, Arc::new(sink));

        engine
            .enqueue(
                "p-h5",
                dir.path(),
                "item A".into(),
                "prompt A".into(),
                LoopStage::Audit,
                "user".into(),
                2,
            )
            .unwrap();
        engine
            .control("p-h5", dir.path(), LoopControlAction::Start)
            .unwrap();

        let fixed_runner = ScriptedRunner::new(ScriptMode::ReuseSessionId("shared-sess-1".into()));
        assert!(matches!(
            engine
                .step_once("p-h5", dir.path(), &fixed_runner, false)
                .await
                .unwrap(),
            StepOutcome::Advanced {
                to: LoopStage::Ticket,
                ..
            }
        ));

        // Restart into a brand-new LoopEngine instance and enqueue a DIFFERENT item B.
        let sink2 = CaptureSink::default();
        let gov2 = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink2.clone()), 0));
        let engine2 = LoopEngine::new("dev-h5", gov2, Arc::new(sink2));
        engine2
            .enqueue(
                "p-h5",
                dir.path(),
                "item B".into(),
                "prompt B".into(),
                LoopStage::Audit,
                "user".into(),
                100, // higher priority so item B runs first
            )
            .unwrap();
        // Item B attempting to reuse "shared-sess-1" from Item A must be rejected!
        assert!(matches!(
            engine2
                .step_once("p-h5", dir.path(), &fixed_runner, false)
                .await
                .unwrap(),
            StepOutcome::RetryScheduled { retries: 1, .. }
        ));
    }

    #[tokio::test]
    async fn m6_rejects_backslash_and_symlink_report_paths() {
        let bad_backslash = StageArtifact {
            stage: LoopStage::Audit,
            session_id: "s-bs".into(),
            commit_sha: None,
            report_path: Some(r"reports\audit.md".into()),
            touched_files: vec![],
            check_command: "cargo test".into(),
            exit_code: 0,
            output_hash: "ok".into(),
            verdict: "pass".into(),
            completed_at_ms: 1,
        };
        assert!(matches!(
            bad_backslash.validate(LoopStage::Audit),
            Err(LoopError::InvalidArtifact(_))
        ));

        #[cfg(unix)]
        {
            let (engine, _sink, dir) = make_engine();
            let outside = tempfile::tempdir().unwrap();
            let secret_file = outside.path().join("outside.md");
            std::fs::write(&secret_file, "secret").unwrap();
            std::os::unix::fs::symlink(&secret_file, dir.path().join("link-report.md")).unwrap();

            struct SymlinkReportRunner;
            impl StageRunner for SymlinkReportRunner {
                fn run_stage<'a>(
                    &'a self,
                    ctx: StageContext,
                ) -> BoxFuture<'a, Result<StageExecution, LoopError>> {
                    Box::pin(async move {
                        Ok(StageExecution {
                            artifact: StageArtifact {
                                stage: ctx.stage,
                                session_id: format!("s-link-{}", ulid::new()),
                                commit_sha: None,
                                report_path: Some("link-report.md".into()),
                                touched_files: vec![],
                                check_command: "cargo test".into(),
                                exit_code: 0,
                                output_hash: "ok".into(),
                                verdict: "pass".into(),
                                completed_at_ms: clock::now_millis(),
                            },
                            proposed_followups: vec![],
                            auditor_raw_verdict: None,
                        })
                    })
                }
            }

            engine
                .enqueue(
                    "p-m6",
                    dir.path(),
                    "symlink report".into(),
                    "prompt".into(),
                    LoopStage::Audit,
                    "user".into(),
                    1,
                )
                .unwrap();
            engine
                .control("p-m6", dir.path(), LoopControlAction::Start)
                .unwrap();
            // Symlink report_path must be rejected as InvalidArtifact (retry 1, not Advanced).
            assert!(matches!(
                engine
                    .step_once("p-m6", dir.path(), &SymlinkReportRunner, false)
                    .await
                    .unwrap(),
                StepOutcome::RetryScheduled { retries: 1, .. }
            ));
        }
    }

    #[test]
    fn m7_and_m8_bounded_event_reads_and_input_length_validation() {
        let (engine, _sink, dir) = make_engine();

        // M8: empty / oversized fields rejected.
        assert!(matches!(
            engine.enqueue(
                "p-m8",
                dir.path(),
                "   ".into(),
                "ok".into(),
                LoopStage::Audit,
                "user".into(),
                1
            ),
            Err(LoopError::InvalidInput(_))
        ));
        assert!(matches!(
            engine.enqueue(
                "p-m8",
                dir.path(),
                "x".repeat(MAX_TITLE_BYTES + 1),
                "ok".into(),
                LoopStage::Audit,
                "user".into(),
                1
            ),
            Err(LoopError::InvalidInput(_))
        ));
        assert!(matches!(
            engine.enqueue(
                "p-m8",
                dir.path(),
                "ok".into(),
                "x".repeat(MAX_PROMPT_BYTES + 1),
                LoopStage::Audit,
                "user".into(),
                1
            ),
            Err(LoopError::InvalidInput(_))
        ));

        // M7: oversized line (> LINE_CAP) is skipped without OOM, valid line after it still parses.
        let ev_path = events_file_path(dir.path(), "dev-m7");
        std::fs::create_dir_all(ev_path.parent().unwrap()).unwrap();
        let valid_rec = LoopEventRecord {
            ts_ms: 123,
            device: "dev-m7".into(),
            seq: 1,
            project_id: "p-m7".into(),
            item_id: "item-1".into(),
            from: LoopStage::Audit,
            to: LoopStage::Ticket,
            verdict: "pass".into(),
            commit_sha: Some("abc".into()),
            session_id: "sess-ok".into(),
        };
        let mut payload = vec![b'a'; LINE_CAP + 128];
        payload.push(b'\n');
        payload.extend_from_slice(&serde_json::to_vec(&valid_rec).unwrap());
        payload.push(b'\n');
        std::fs::write(&ev_path, payload).unwrap();

        let loaded = read_loop_events(dir.path());
        assert_eq!(loaded, vec![valid_rec]);
    }

    #[test]
    fn auditor_verdict_parser_fails_closed_by_default() {
        // Missing or malformed output defaults to FAIL.
        assert!(!parse_auditor_verdict(None, Some(0)).0);
        assert!(!parse_auditor_verdict(Some(""), Some(0)).0);
        assert!(!parse_auditor_verdict(Some("not-json"), Some(0)).0);

        // Claiming PASS without diff citations forces FAIL.
        let no_cite = serde_json::json!({
            "verdict": "pass",
            "diffCitations": [],
            "findings": []
        })
        .to_string();
        assert!(!parse_auditor_verdict(Some(&no_cite), Some(0)).0);

        // Claiming PASS with non-zero LoopEngine Check exit code forces FAIL.
        let valid_pass_json = serde_json::json!({
            "verdict": "pass",
            "diffCitations": ["src/lib.rs:10-20"],
            "findings": [{ "severity": "minor", "summary": "nitpick" }]
        })
        .to_string();
        assert!(!parse_auditor_verdict(Some(&valid_pass_json), Some(1)).0);
        assert!(!parse_auditor_verdict(Some(&valid_pass_json), None).0);

        // Claiming PASS with Blocker or Major finding forces FAIL.
        let with_major = serde_json::json!({
            "verdict": "pass",
            "diffCitations": ["src/lib.rs:10-20"],
            "findings": [{ "severity": "major", "summary": "race condition" }]
        })
        .to_string();
        assert!(!parse_auditor_verdict(Some(&with_major), Some(0)).0);

        // Valid PASS with citation, exit_code 0, and zero blocker/major passes.
        let (ok, parsed) = parse_auditor_verdict(Some(&valid_pass_json), Some(0));
        assert!(ok);
        assert_eq!(parsed.verdict, "pass");

        // M7: Findings count capped to MAX_AUDITOR_FINDINGS and fields truncated safely.
        let huge_findings: Vec<_> = (0..100)
            .map(|_| {
                serde_json::json!({
                    "severity": "minor",
                    "summary": "s".repeat(1_000),
                    "file": "f".repeat(500)
                })
            })
            .collect();
        let huge_json = serde_json::json!({
            "verdict": "fail",
            "diffCitations": ["a.rs:1"],
            "findings": huge_findings
        })
        .to_string();
        let (ok_huge, parsed_huge) = parse_auditor_verdict(Some(&huge_json), Some(1));
        assert!(!ok_huge);
        assert_eq!(parsed_huge.findings.len(), MAX_AUDITOR_FINDINGS);
        assert!(parsed_huge.findings[0].summary.len() <= MAX_FINDING_SUMMARY_BYTES);
        assert!(parsed_huge.findings[0].file.as_deref().unwrap().len() <= MAX_FINDING_FILE_BYTES);
    }

    #[tokio::test]
    async fn out_of_band_check_rejects_shells_interpreters_paths_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        // H3: Reject shells, interpreters, wrappers, and any path-qualified or relative binary.
        for bad in [
            "sh",
            "bash",
            "bash.exe",
            "zsh",
            "cmd.exe",
            "powershell",
            "env",
            "python3",
            "python3.12",
            "node",
            "perl",
            "ruby",
            "osascript",
            "awk",
            "xargs",
            "find",
            "/bin/echo",
            "./evil.sh",
            "../evil",
            r"C:\Windows\cmd.exe",
        ] {
            let spec = CheckSpec {
                program: bad.into(),
                args: vec!["-c".into(), "echo hi".into()],
                timeout_ms: 5_000,
            };
            assert!(
                matches!(spec.validate(), Err(LoopError::InvalidInput(_))),
                "program '{bad}' must be refused"
            );
        }

        // H3 + M4: Direct bare executable runs with sanitized env and redacts known secrets.
        #[cfg(unix)]
        {
            let custom_secret = SecretString::new("ti-secret-canary-xyz-8888");
            let spec = CheckSpec {
                program: "echo".into(),
                args: vec![
                    "Authorization: Bearer super-secret-canary-token-9999 ti-secret-canary-xyz-8888"
                        .into(),
                ],
                timeout_ms: 5_000,
            };
            let res = run_check_out_of_band(dir.path(), &spec, &[custom_secret])
                .await
                .unwrap();
            assert_eq!(res.exit_code, 0);
            assert!(!res.timed_out);
            assert!(
                !res.redacted_output
                    .contains("super-secret-canary-token-9999"),
                "Authorization secret must be redacted: {}",
                res.redacted_output
            );
            assert!(
                !res.redacted_output.contains("ti-secret-canary-xyz-8888"),
                "known SecretString must be redacted: {}",
                res.redacted_output
            );
            assert_eq!(res.output_hash.len(), 64);

            // H3: Verify child env is sanitized (parent secret env vars do not leak).
            let printenv_spec = CheckSpec {
                program: "printenv".into(),
                args: vec!["TI_AUDIT_SECRET_ENV_TEST".into()],
                timeout_ms: 5_000,
            };
            let res_env = run_check_out_of_band(dir.path(), &printenv_spec, &[])
                .await
                .unwrap();
            assert_ne!(res_env.exit_code, 0);
            assert!(res_env.redacted_output.trim().is_empty());
        }
    }

    #[tokio::test]
    async fn h2_h3_m5_missing_or_untrusted_or_failed_check_fails_closed_and_escalates() {
        let (engine, _sink, dir) = make_engine();

        // H3: Untrusted `check_spec` written to disk JSON must be stripped on load.
        let qpath = queue_file_path(dir.path());
        let mut disk = LoopQueueFile::new(clock::now_millis());
        disk.state = LoopRunState::Running;
        disk.items.push(LoopQueueItem {
            id: "item-disk-1".into(),
            project_id: "p-sec".into(),
            title: "Tampered check_spec".into(),
            prompt: "p".into(),
            stage: LoopStage::AdversarialReAudit,
            status: LoopItemStatus::Queued,
            source: "user".into(),
            priority: 1,
            stage_retries: 0,
            fix_cycles: 0,
            session_ids: vec![],
            last_artifact: None,
            escalation_reason: None,
            check_spec: Some(CheckSpec {
                program: "true".into(),
                args: vec![],
                timeout_ms: 5_000,
            }),
            last_findings: vec![],
            created_at_ms: clock::now_millis(),
            updated_at_ms: clock::now_millis(),
        });
        write_atomic_0600(&qpath, &serde_json::to_vec(&disk).unwrap()).unwrap();

        let st = engine.status(Some(("p-sec", dir.path()))).unwrap();
        assert!(
            st.queue[0].check_spec.is_none(),
            "check_spec deserialized from disk JSON must be stripped"
        );

        // H2: With check_spec == None, AdversarialReAudit MUST fail closed (route to Build)
        // even when runner emits exit_code == 0 and claims PASS!
        let ok_runner = ScriptedRunner::always_pass(vec![]);
        let out = engine
            .step_once("p-sec", dir.path(), &ok_runner, false)
            .await
            .unwrap();
        assert!(
            matches!(
                out,
                StepOutcome::RetryScheduled {
                    stage: LoopStage::Build,
                    fix_cycles: 1,
                    ..
                }
            ),
            "AdversarialReAudit without out-of-band check_result must fail closed, got {out:?}"
        );

        // M5: Non-existent check binary records failed CheckRunResult (-1) and advances
        // fix_cycles instead of erroring before settle_stage in an infinite loop.
        let dir2 = tempfile::tempdir().unwrap();
        let enq = engine
            .enqueue(
                "p-m5",
                dir2.path(),
                "Bad check binary".into(),
                "p".into(),
                LoopStage::AdversarialReAudit,
                "user".into(),
                1,
            )
            .unwrap();
        engine
            .set_item_check(
                "p-m5",
                dir2.path(),
                &enq.item_id,
                CheckSpec {
                    program: "ti-nonexistent-binary-xyz-9999".into(),
                    args: vec![],
                    timeout_ms: 5_000,
                },
            )
            .unwrap();
        engine
            .control("p-m5", dir2.path(), LoopControlAction::Start)
            .unwrap();
        let out_m5 = engine
            .step_once("p-m5", dir2.path(), &ok_runner, false)
            .await
            .unwrap();
        assert!(
            matches!(
                out_m5,
                StepOutcome::RetryScheduled {
                    stage: LoopStage::Build,
                    fix_cycles: 1,
                    ..
                }
            ),
            "check spawn failure must settle as FAIL and increment fix_cycles, got {out_m5:?}"
        );
    }
}
