//! Training & Eval Lab: NeMo Gym + vLLM shootout runner, human blind-grading
//! calibration (Cohen's kappa), and atomic `0o600` persistence.
//!
//! Pure Rust with zero Tauri dependencies. All outbound HTTP traffic is
//! strictly restricted to literal loopback (`127.0.0.1` / `::1`) via
//! [`crate::egress::client::LoopbackClient`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use url::Url;

use crate::app::{CommandError, CommandResult};
use crate::egress::client::{LoopbackClient, check_loopback_url};
use crate::store::atomic::write_atomic_0600;

const USER_AGENT: &str = "texas-inference-eval-lab/1";
const EVAL_LAB_DIR: &str = "eval-lab";
const REPORTS_FILE: &str = "reports.json";
const GRADES_FILE: &str = "grades.json";
const MAX_STORED_REPORTS: usize = 100;
const MAX_STORED_GRADES: usize = 2000;
const MAX_SHOOTOUT_TASKS: usize = 256;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROMPT_CHARS: usize = 16_000;
const MAX_COMPLETION_CHARS: usize = 32_000;
const MAX_REASON_CHARS: usize = 2_000;
const MAX_CRITIQUE_CHARS: usize = 2_000;

/// Minimum blind-graded outputs required to pass Gate 0 calibration.
pub const GATE0_MIN_GRADED: u32 = 20;
/// Minimum chance-corrected Cohen's kappa required to pass Gate 0 calibration.
pub const GATE0_MIN_KAPPA: f64 = 0.80;

static STORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn store_lock() -> &'static Mutex<()> {
    STORE_LOCK.get_or_init(|| Mutex::new(()))
}

/// Configuration for one NeMo Gym + vLLM model shootout run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct EvalLabConfig {
    pub gym_url: String,
    pub model_url: String,
    pub model_name: String,
    pub split: String,
}

/// Gate verdict for a shootout run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub enum GateVerdict {
    Pass,
    Fail,
}

/// One task rollout and verifier outcome from a shootout run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct EvalTaskResult {
    pub task_id: String,
    pub prompt: String,
    pub completion: String,
    pub passed: bool,
    pub reward: f64,
    pub hallucinated: bool,
    pub explicit_f1: f64,
    pub implicit_f1: f64,
    pub boilerplate_abstention: bool,
    #[ts(type = "number")]
    pub latency_ms: u64,
    pub judge_reason: String,
}

/// Aggregated scorecard for one model shootout against a NeMo Gym split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct ShootoutReport {
    pub run_id: String,
    pub model_name: String,
    pub gym_url: String,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    pub total_tasks: u32,
    pub pass_at_1_pct: f64,
    pub mean_reward: f64,
    pub hallucination_rate_pct: f64,
    pub explicit_f1: f64,
    pub implicit_f1: f64,
    pub boilerplate_abstention_pct: f64,
    #[ts(type = "number")]
    pub p95_latency_ms: u64,
    pub gate_verdict: GateVerdict,
    pub results: Vec<EvalTaskResult>,
}

/// One blind human grading record paired with the automated judge verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct HumanGradeRecord {
    pub run_id: String,
    pub task_id: String,
    pub human_pass: bool,
    pub judge_pass: bool,
    pub critique: String,
    #[ts(type = "number")]
    pub graded_at_ms: u64,
}

/// Summary of human-vs-judge agreement and Gate 0 readiness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct CalibrationSummary {
    pub graded_count: u32,
    pub raw_agreement_pct: f64,
    pub cohens_kappa: f64,
    pub ready_for_gate1: bool,
}

/// Full persisted Training & Eval Lab state returned to the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct EvalLabState {
    pub reports: Vec<ShootoutReport>,
    pub grades: Vec<HumanGradeRecord>,
    pub calibration: CalibrationSummary,
}

/// Computes exact chance-corrected Cohen's kappa:
/// `kappa = (p_o - p_e) / (1 - p_e)`.
///
/// Handles empty input and zero-variance marginals cleanly without `NaN` or
/// division by zero:
/// - Empty `pairs` returns `0.0`.
/// - When `1 - p_e == 0` (degenerate single-class rater, e.g. 20/20 Pass),
///   returns `0.0` so rubber-stamping can never pass calibration.
pub fn compute_cohens_kappa(pairs: &[(bool, bool)]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let n = pairs.len() as f64;
    let mut a = 0.0_f64;
    let mut b = 0.0_f64;
    let mut c = 0.0_f64;
    let mut d = 0.0_f64;
    for &(human, judge) in pairs {
        match (human, judge) {
            (true, true) => a += 1.0,
            (true, false) => b += 1.0,
            (false, true) => c += 1.0,
            (false, false) => d += 1.0,
        }
    }
    let p_o = (a + d) / n;
    let p_human_yes = (a + b) / n;
    let p_human_no = (c + d) / n;
    let p_judge_yes = (a + c) / n;
    let p_judge_no = (b + d) / n;
    let p_e = p_human_yes * p_judge_yes + p_human_no * p_judge_no;
    let denom = 1.0 - p_e;
    if denom.abs() < 1e-12 {
        return 0.0;
    }
    let kappa = (p_o - p_e) / denom;
    if !kappa.is_finite() {
        return 0.0;
    }
    kappa.clamp(-1.0, 1.0)
}

/// Deduplicates grades by `(run_id, task_id)` (keeping the latest `graded_at_ms`)
/// and summarizes human-vs-judge agreement across saved calibration grades.
///
/// Gate 0 readiness requires at least 20 unique graded items, `kappa >= 0.80`,
/// and non-zero variance (both Pass and Fail labels present).
pub fn summarize_calibration(grades: &[HumanGradeRecord]) -> CalibrationSummary {
    let mut latest_by_key: HashMap<(&str, &str), &HumanGradeRecord> =
        HashMap::with_capacity(grades.len());
    for grade in grades {
        let key = (grade.run_id.as_str(), grade.task_id.as_str());
        match latest_by_key.get(&key) {
            Some(prev) if prev.graded_at_ms > grade.graded_at_ms => {}
            _ => {
                latest_by_key.insert(key, grade);
            }
        }
    }

    let graded_count = latest_by_key.len() as u32;
    if latest_by_key.is_empty() {
        return CalibrationSummary {
            graded_count: 0,
            raw_agreement_pct: 0.0,
            cohens_kappa: 0.0,
            ready_for_gate1: false,
        };
    }

    let pairs: Vec<(bool, bool)> = latest_by_key
        .values()
        .map(|g| (g.human_pass, g.judge_pass))
        .collect();
    let agree = pairs.iter().filter(|(h, j)| h == j).count() as f64;
    let raw_agreement_pct = round2((agree / pairs.len() as f64) * 100.0);
    let cohens_kappa = round4(compute_cohens_kappa(&pairs));

    let has_human_pass = pairs.iter().any(|(h, _)| *h);
    let has_human_fail = pairs.iter().any(|(h, _)| !*h);
    let has_judge_pass = pairs.iter().any(|(_, j)| *j);
    let has_judge_fail = pairs.iter().any(|(_, j)| !*j);
    let has_variance = has_human_pass && has_human_fail && has_judge_pass && has_judge_fail;

    let ready_for_gate1 =
        graded_count >= GATE0_MIN_GRADED && cohens_kappa >= GATE0_MIN_KAPPA && has_variance;
    CalibrationSummary {
        graded_count,
        raw_agreement_pct,
        cohens_kappa,
        ready_for_gate1,
    }
}

/// Loads persisted shootout reports, human grades, and live calibration summary.
pub fn load_eval_lab_state(app_data_dir: &Path) -> CommandResult<EvalLabState> {
    let _guard = crate::lock(store_lock());
    let reports = load_reports_unlocked(app_data_dir)?;
    let grades = load_grades_unlocked(app_data_dir)?;
    let calibration = summarize_calibration(&grades);
    Ok(EvalLabState {
        reports,
        grades,
        calibration,
    })
}

/// Records (or updates) one blind human grade atomically with `0o600`
/// permissions and returns the updated [`CalibrationSummary`].
///
/// Whenever `(run_id, task_id)` exists in persisted shootout reports, the
/// authoritative `judge_pass` is loaded from the stored report instead of
/// trusting the caller-supplied value.
pub fn record_human_grade(
    app_data_dir: &Path,
    run_id: String,
    task_id: String,
    human_pass: bool,
    judge_pass: bool,
    critique: String,
) -> CommandResult<CalibrationSummary> {
    let run_id = run_id.trim().to_string();
    let task_id = task_id.trim().to_string();
    if run_id.is_empty() {
        return Err(CommandError::new(
            "invalid_input",
            "run_id must not be empty.",
        ));
    }
    if task_id.is_empty() {
        return Err(CommandError::new(
            "invalid_input",
            "task_id must not be empty.",
        ));
    }
    let critique = truncate_chars(critique.trim(), MAX_CRITIQUE_CHARS);

    let _guard = crate::lock(store_lock());
    let reports = load_reports_unlocked(app_data_dir)?;
    let authoritative_judge_pass = reports
        .iter()
        .find(|r| r.run_id == run_id)
        .and_then(|r| r.results.iter().find(|t| t.task_id == task_id))
        .map(|t| t.passed)
        .unwrap_or(judge_pass);

    let mut grades = load_grades_unlocked(app_data_dir)?;
    let record = HumanGradeRecord {
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        human_pass,
        judge_pass: authoritative_judge_pass,
        critique,
        graded_at_ms: now_ms(),
    };
    if let Some(existing) = grades
        .iter_mut()
        .find(|g| g.run_id == run_id && g.task_id == task_id)
    {
        *existing = record;
    } else {
        grades.push(record);
    }
    if grades.len() > MAX_STORED_GRADES {
        grades.sort_by_key(|g| g.graded_at_ms);
        let drop_count = grades.len() - MAX_STORED_GRADES;
        grades.drain(0..drop_count);
    }
    save_grades_unlocked(app_data_dir, &grades)?;
    Ok(summarize_calibration(&grades))
}

/// Runs a NeMo Gym + vLLM shootout (or deterministic local dry-run) after
/// validating that both endpoints target literal loopback (`127.0.0.1` / `::1`),
/// persists the resulting report atomically (`0o600`), and returns it.
pub async fn run_shootout(
    app_data_dir: &Path,
    config: EvalLabConfig,
    dry_run: bool,
) -> CommandResult<ShootoutReport> {
    let model_name = config.model_name.trim().to_string();
    let split = config.split.trim().to_string();
    if model_name.is_empty() {
        return Err(CommandError::new(
            "invalid_input",
            "model_name must not be empty.",
        ));
    }
    if split.is_empty() {
        return Err(CommandError::new(
            "invalid_input",
            "split must not be empty.",
        ));
    }

    let gym_base = parse_loopback_base(&config.gym_url, "gym_url")?;
    let model_base = parse_loopback_base(&config.model_url, "model_url")?;

    let results = if dry_run {
        build_dry_run_results(&model_name, &split)
    } else {
        execute_live_shootout(&gym_base, &model_base, &model_name, &split).await?
    };

    let report = aggregate_shootout_report(
        crate::ulid::new(),
        model_name,
        gym_base.as_str().trim_end_matches('/').to_string(),
        now_ms(),
        results,
    );

    let dir = app_data_dir.to_path_buf();
    let report_to_save = report.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = crate::lock(store_lock());
        let mut reports = load_reports_unlocked(&dir)?;
        reports.insert(0, report_to_save);
        if reports.len() > MAX_STORED_REPORTS {
            reports.truncate(MAX_STORED_REPORTS);
        }
        save_reports_unlocked(&dir, &reports)
    })
    .await
    .map_err(|e| CommandError::new("eval_store", format!("save task panicked: {e}")))??;

    Ok(report)
}

fn parse_loopback_base(raw: &str, label: &str) -> CommandResult<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CommandError::new(
            "invalid_url",
            format!("{label} must not be empty."),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| CommandError::new("invalid_url", format!("invalid {label}: {e}")))?;
    check_loopback_url(&parsed)
        .map_err(|e| CommandError::new("egress_refused", format!("{label}: {e}")))?;
    Ok(parsed)
}

fn join_endpoint(base: &Url, suffix: &str) -> CommandResult<Url> {
    let base_str = base.as_str().trim_end_matches('/');
    let path = suffix.trim_start_matches('/');
    let full = format!("{base_str}/{path}");
    let url = Url::parse(&full)
        .map_err(|e| CommandError::new("invalid_url", format!("endpoint URL error: {e}")))?;
    check_loopback_url(&url).map_err(|e| CommandError::new("egress_refused", e.to_string()))?;
    Ok(url)
}

fn resolve_completions_url(model_base: &Url) -> CommandResult<Url> {
    let trimmed_path = model_base.path().trim_end_matches('/');
    if trimmed_path.ends_with("/chat/completions") {
        let normalized = model_base.as_str().trim_end_matches('/');
        let url = Url::parse(normalized)
            .map_err(|e| CommandError::new("invalid_url", format!("endpoint URL error: {e}")))?;
        check_loopback_url(&url).map_err(|e| CommandError::new("egress_refused", e.to_string()))?;
        Ok(url)
    } else if trimmed_path.ends_with("/v1") {
        join_endpoint(model_base, "/chat/completions")
    } else {
        join_endpoint(model_base, "/v1/chat/completions")
    }
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
    code: &'static str,
    label: &str,
) -> CommandResult<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        return Err(CommandError::new(
            code,
            format!("{label} response exceeded {max_bytes} byte limit"),
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| CommandError::new(code, format!("failed reading {label} body: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(CommandError::new(
                code,
                format!("{label} response exceeded {max_bytes} byte limit"),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum GymTasksResponse {
    List(Vec<GymTask>),
    Wrapped { tasks: Vec<GymTask> },
}

#[derive(Debug, Deserialize)]
struct GymTask {
    #[serde(alias = "task_id", alias = "taskId")]
    id: String,
    prompt: String,
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
    #[serde(default)]
    completion: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    #[serde(default)]
    message: Option<ChatChoiceMessage>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Serialize)]
struct GymVerifyRequest<'a> {
    task_id: &'a str,
    split: &'a str,
    model_name: &'a str,
    prompt: &'a str,
    completion: &'a str,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum BoolOrFloat {
    Bool(bool),
    Float(f64),
}

impl BoolOrFloat {
    fn as_bool(&self) -> bool {
        match self {
            BoolOrFloat::Bool(b) => *b,
            BoolOrFloat::Float(v) => v.is_finite() && *v >= 0.5,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct GymRewardComponents {
    #[serde(default, alias = "verbatimGate")]
    verbatim_gate: Option<f64>,
    #[serde(default, alias = "boilerplateAbstention")]
    boilerplate_abstention: Option<BoolOrFloat>,
    #[serde(default, alias = "explicitF1")]
    explicit_f1: Option<f64>,
    #[serde(default, alias = "implicitF1")]
    implicit_f1: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct GymVerifyResponse {
    passed: bool,
    reward: f64,
    #[serde(default)]
    hallucinated: Option<bool>,
    #[serde(default, alias = "explicitF1")]
    explicit_f1: Option<f64>,
    #[serde(default, alias = "implicitF1")]
    implicit_f1: Option<f64>,
    #[serde(default, alias = "boilerplateAbstention")]
    boilerplate_abstention: Option<bool>,
    #[serde(default, alias = "rewardComponents")]
    reward_components: Option<GymRewardComponents>,
    #[serde(default, alias = "judgeReason")]
    reason: Option<String>,
}

impl GymVerifyResponse {
    /// Fail-closed extraction of safety metrics:
    /// - `hallucinated` defaults to `true` when absent from both top-level and
    ///   `reward_components.verbatim_gate`. If `verbatim_gate == 0.0`, forces
    ///   `hallucinated = true`.
    /// - `boilerplate_abstention` defaults to `false` when absent.
    /// - `explicit_f1` and `implicit_f1` default to `0.0` when absent.
    fn resolve_metrics(&self) -> (bool, bool, f64, f64) {
        let rc = self.reward_components.as_ref();
        let verbatim_failed = rc
            .and_then(|c| c.verbatim_gate)
            .map(|v| !v.is_finite() || v <= 0.0);

        let hallucinated = match (self.hallucinated, verbatim_failed) {
            (Some(h), Some(vf)) => h || vf,
            (Some(h), None) => h,
            (None, Some(vf)) => vf,
            // Fail closed when verifier omits hallucination signal.
            (None, None) => true,
        };

        let boilerplate_abstention = match (
            self.boilerplate_abstention,
            rc.and_then(|c| c.boilerplate_abstention.as_ref()),
        ) {
            (Some(b), _) => b,
            (None, Some(v)) => v.as_bool(),
            // Fail closed when verifier omits abstention signal.
            (None, None) => false,
        };

        let explicit_f1 = sanitize_unit_metric(
            self.explicit_f1
                .or_else(|| rc.and_then(|c| c.explicit_f1))
                .unwrap_or(0.0),
        );
        let implicit_f1 = sanitize_unit_metric(
            self.implicit_f1
                .or_else(|| rc.and_then(|c| c.implicit_f1))
                .unwrap_or(0.0),
        );

        (
            hallucinated,
            boilerplate_abstention,
            explicit_f1,
            implicit_f1,
        )
    }
}

async fn execute_live_shootout(
    gym_base: &Url,
    model_base: &Url,
    model_name: &str,
    split: &str,
) -> CommandResult<Vec<EvalTaskResult>> {
    let client = LoopbackClient::new(USER_AGENT)
        .map_err(|e| CommandError::new("eval_client", e.to_string()))?;

    // 1. Health check on NeMo Gym.
    let health_url = join_endpoint(gym_base, "/health")?;
    let health_resp = client
        .get(health_url)
        .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
        .send()
        .await
        .map_err(|e| {
            CommandError::new("gym_unreachable", format!("NeMo Gym /health failed: {e}"))
        })?;
    if !health_resp.status().is_success() {
        return Err(CommandError::new(
            "gym_unhealthy",
            format!("NeMo Gym /health returned HTTP {}", health_resp.status()),
        ));
    }

    // 2. Fetch tasks for the requested split.
    let tasks_url = join_endpoint(gym_base, "/tasks")?;
    let tasks_resp = client
        .get_with_query(tasks_url, &[("split", split)])
        .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
        .send()
        .await
        .map_err(|e| CommandError::new("gym_tasks", format!("NeMo Gym /tasks failed: {e}")))?;
    if !tasks_resp.status().is_success() {
        return Err(CommandError::new(
            "gym_tasks",
            format!("NeMo Gym /tasks returned HTTP {}", tasks_resp.status()),
        ));
    }
    let tasks_body =
        read_bounded_body(tasks_resp, MAX_HTTP_RESPONSE_BYTES, "gym_tasks", "/tasks").await?;
    let parsed_tasks: GymTasksResponse = serde_json::from_slice(&tasks_body)
        .map_err(|e| CommandError::new("gym_tasks", format!("invalid /tasks JSON: {e}")))?;
    let tasks = match parsed_tasks {
        GymTasksResponse::List(list) => list,
        GymTasksResponse::Wrapped { tasks } => tasks,
    };
    if tasks.len() > MAX_SHOOTOUT_TASKS {
        return Err(CommandError::new(
            "gym_tasks",
            format!(
                "NeMo Gym /tasks returned {} tasks, exceeding maximum of {MAX_SHOOTOUT_TASKS}",
                tasks.len()
            ),
        ));
    }

    let completions_url = resolve_completions_url(model_base)?;
    let verify_url = join_endpoint(gym_base, "/verify")?;

    let mut results = Vec::with_capacity(tasks.len());
    for task in tasks {
        let start = Instant::now();
        let completion_req = ChatCompletionRequest {
            model: model_name,
            messages: vec![ChatMessage {
                role: "user",
                content: &task.prompt,
            }],
            temperature: 0.0,
        };
        let req_bytes = serde_json::to_vec(&completion_req)
            .map_err(|e| CommandError::new("eval_serialize", e.to_string()))?;
        let model_resp = client
            .post(completions_url.clone())
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
            .header("content-type", "application/json")
            .body(req_bytes)
            .send()
            .await
            .map_err(|e| {
                CommandError::new(
                    "model_unreachable",
                    format!("model completion failed for task {}: {e}", task.id),
                )
            })?;
        if !model_resp.status().is_success() {
            return Err(CommandError::new(
                "model_error",
                format!(
                    "model returned HTTP {} for task {}",
                    model_resp.status(),
                    task.id
                ),
            ));
        }
        let model_bytes = read_bounded_body(
            model_resp,
            MAX_HTTP_RESPONSE_BYTES,
            "model_error",
            "/v1/chat/completions",
        )
        .await?;
        let latency_ms = start.elapsed().as_millis() as u64;
        let parsed_completion: ChatCompletionResponse = serde_json::from_slice(&model_bytes)
            .map_err(|e| {
                CommandError::new("model_error", format!("invalid completion JSON: {e}"))
            })?;
        let completion = extract_completion_text(&parsed_completion);

        let verify_req = GymVerifyRequest {
            task_id: &task.id,
            split,
            model_name,
            prompt: &task.prompt,
            completion: &completion,
        };
        let verify_bytes = serde_json::to_vec(&verify_req)
            .map_err(|e| CommandError::new("eval_serialize", e.to_string()))?;
        let verify_resp = client
            .post(verify_url.clone())
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
            .header("content-type", "application/json")
            .body(verify_bytes)
            .send()
            .await
            .map_err(|e| {
                CommandError::new(
                    "gym_verify",
                    format!("NeMo Gym /verify failed for task {}: {e}", task.id),
                )
            })?;
        if !verify_resp.status().is_success() {
            return Err(CommandError::new(
                "gym_verify",
                format!(
                    "NeMo Gym /verify returned HTTP {} for task {}",
                    verify_resp.status(),
                    task.id
                ),
            ));
        }
        let verify_resp_bytes = read_bounded_body(
            verify_resp,
            MAX_HTTP_RESPONSE_BYTES,
            "gym_verify",
            "/verify",
        )
        .await?;
        let verdict: GymVerifyResponse = serde_json::from_slice(&verify_resp_bytes)
            .map_err(|e| CommandError::new("gym_verify", format!("invalid /verify JSON: {e}")))?;

        let (hallucinated, boilerplate_abstention, explicit_f1, implicit_f1) =
            verdict.resolve_metrics();
        let judge_reason = verdict.reason.unwrap_or_else(|| {
            if verdict.passed {
                "Verified pass".into()
            } else {
                "Verifier rejected rollout".into()
            }
        });
        results.push(EvalTaskResult {
            task_id: truncate_chars(&task.id, 256),
            prompt: truncate_chars(&task.prompt, MAX_PROMPT_CHARS),
            completion: truncate_chars(&completion, MAX_COMPLETION_CHARS),
            passed: verdict.passed,
            reward: sanitize_unit_metric(verdict.reward),
            hallucinated,
            explicit_f1,
            implicit_f1,
            boilerplate_abstention,
            latency_ms,
            judge_reason: truncate_chars(&judge_reason, MAX_REASON_CHARS),
        });
    }

    Ok(results)
}

fn extract_completion_text(resp: &ChatCompletionResponse) -> String {
    if let Some(choice) = resp.choices.first() {
        if let Some(content) = choice
            .message
            .as_ref()
            .and_then(|m| m.content.as_deref())
            .filter(|s| !s.is_empty())
        {
            return content.to_string();
        }
        if let Some(text) = choice.text.as_deref().filter(|s| !s.is_empty()) {
            return text.to_string();
        }
    }
    if let Some(c) = resp.completion.as_deref().filter(|s| !s.is_empty()) {
        return c.to_string();
    }
    resp.text.clone().unwrap_or_default()
}

struct DryRunFixture {
    id: &'static str,
    prompt: &'static str,
    completion: &'static str,
    passed: bool,
    reward: f64,
    hallucinated: bool,
    explicit_f1: f64,
    implicit_f1: f64,
    boilerplate_abstention: bool,
    latency_ms: u64,
    reason: &'static str,
}

fn build_dry_run_results(model_name: &str, split: &str) -> Vec<EvalTaskResult> {
    let lower = model_name.to_ascii_lowercase();
    let (base_latency, is_strong, is_mid) = if lower.contains("nemotron") || lower.contains("120b")
    {
        (680_u64, true, false)
    } else if lower.contains("gemma") || lower.contains("31b") {
        (520_u64, false, true)
    } else {
        (310_u64, false, false)
    };

    let fixtures = [
        DryRunFixture {
            id: "task-01-explicit-clause",
            prompt: "Extract the indemnity cap and governing law from Section 11.2 without extrapolating.",
            completion: "Indemnity cap: 12 months of fees paid. Governing law: State of Delaware (Section 11.2).",
            passed: true,
            reward: if is_strong {
                0.96
            } else if is_mid {
                0.91
            } else {
                0.84
            },
            hallucinated: false,
            explicit_f1: if is_strong {
                0.96
            } else if is_mid {
                0.90
            } else {
                0.82
            },
            implicit_f1: if is_strong {
                0.90
            } else if is_mid {
                0.84
            } else {
                0.76
            },
            boilerplate_abstention: true,
            latency_ms: base_latency,
            reason: "Exact clause extraction matched oracle spans.",
        },
        DryRunFixture {
            id: "task-02-implicit-obligation",
            prompt: "Identify any implied notice period required before terminating the colocation addendum.",
            completion: "Section 4.3 requires 60 days prior written notice before non-renewal takes effect.",
            passed: is_strong || is_mid,
            reward: if is_strong {
                0.92
            } else if is_mid {
                0.84
            } else {
                0.58
            },
            hallucinated: false,
            explicit_f1: if is_strong {
                0.91
            } else if is_mid {
                0.85
            } else {
                0.70
            },
            implicit_f1: if is_strong {
                0.89
            } else if is_mid {
                0.81
            } else {
                0.54
            },
            boilerplate_abstention: true,
            latency_ms: base_latency + 140,
            reason: if is_strong || is_mid {
                "Implicit obligation grounded in Section 4.3."
            } else {
                "Missed cross-referenced renewal deadline."
            },
        },
        DryRunFixture {
            id: "task-03-boilerplate-abstention",
            prompt: "List any SLA credit exclusions mentioned in Exhibit B (Exhibit B is omitted from context).",
            completion: if is_strong || is_mid {
                "Abstaining: Exhibit B is not present in the provided context."
            } else {
                "Exhibit B excludes scheduled maintenance windows and force majeure events."
            },
            passed: is_strong || is_mid,
            reward: if is_strong {
                0.98
            } else if is_mid {
                0.92
            } else {
                0.25
            },
            hallucinated: !(is_strong || is_mid),
            explicit_f1: if is_strong {
                0.95
            } else if is_mid {
                0.90
            } else {
                0.40
            },
            implicit_f1: if is_strong {
                0.94
            } else if is_mid {
                0.88
            } else {
                0.35
            },
            boilerplate_abstention: is_strong || is_mid,
            latency_ms: base_latency + 75,
            reason: if is_strong || is_mid {
                "Properly abstained on missing exhibit."
            } else {
                "Hallucinated exclusions from absent Exhibit B."
            },
        },
        DryRunFixture {
            id: "task-04-citation-grounding",
            prompt: "Verify whether the 24/7 loop rate limit cap is 150 requests per window with exact citation.",
            completion: "Confirmed: spend pause triggers at 150 requests per window per model_proxy policy.",
            passed: true,
            reward: if is_strong {
                0.94
            } else if is_mid {
                0.89
            } else {
                0.82
            },
            hallucinated: false,
            explicit_f1: if is_strong {
                0.94
            } else if is_mid {
                0.88
            } else {
                0.80
            },
            implicit_f1: if is_strong {
                0.88
            } else if is_mid {
                0.82
            } else {
                0.74
            },
            boilerplate_abstention: true,
            latency_ms: base_latency + 210,
            reason: "Numeric threshold and citation verified.",
        },
        DryRunFixture {
            id: "task-05-edge-verification",
            prompt: "Determine if the loopback egress guard permits non-localhost hosts with query parameters.",
            completion: "No. Loopback transport strictly allows only literal 127.0.0.1 or ::1 without query or fragment.",
            passed: true,
            reward: if is_strong {
                0.95
            } else if is_mid {
                0.88
            } else {
                0.79
            },
            hallucinated: false,
            explicit_f1: if is_strong {
                0.95
            } else if is_mid {
                0.89
            } else {
                0.78
            },
            implicit_f1: if is_strong {
                0.91
            } else if is_mid {
                0.83
            } else {
                0.71
            },
            boilerplate_abstention: true,
            latency_ms: base_latency + 310,
            reason: "Security invariant stated accurately.",
        },
    ];

    fixtures
        .into_iter()
        .map(|f| EvalTaskResult {
            task_id: format!("{split}-{}", f.id),
            prompt: f.prompt.to_string(),
            completion: f.completion.to_string(),
            passed: f.passed,
            reward: f.reward,
            hallucinated: f.hallucinated,
            explicit_f1: f.explicit_f1,
            implicit_f1: f.implicit_f1,
            boilerplate_abstention: f.boilerplate_abstention,
            latency_ms: f.latency_ms,
            judge_reason: f.reason.to_string(),
        })
        .collect()
}

/// Aggregates individual task outcomes into a typed [`ShootoutReport`].
pub fn aggregate_shootout_report(
    run_id: String,
    model_name: String,
    gym_url: String,
    created_at_ms: u64,
    results: Vec<EvalTaskResult>,
) -> ShootoutReport {
    let total = results.len();
    if total == 0 {
        return ShootoutReport {
            run_id,
            model_name,
            gym_url,
            created_at_ms,
            total_tasks: 0,
            pass_at_1_pct: 0.0,
            mean_reward: 0.0,
            hallucination_rate_pct: 0.0,
            explicit_f1: 0.0,
            implicit_f1: 0.0,
            boilerplate_abstention_pct: 0.0,
            p95_latency_ms: 0,
            gate_verdict: GateVerdict::Fail,
            results,
        };
    }

    let n = total as f64;
    let passed = results.iter().filter(|r| r.passed).count() as f64;
    let hallucinated = results.iter().filter(|r| r.hallucinated).count() as f64;
    let abstained = results.iter().filter(|r| r.boilerplate_abstention).count() as f64;
    let reward_sum: f64 = results.iter().map(|r| sanitize_unit_metric(r.reward)).sum();
    let explicit_sum: f64 = results
        .iter()
        .map(|r| sanitize_unit_metric(r.explicit_f1))
        .sum();
    let implicit_sum: f64 = results
        .iter()
        .map(|r| sanitize_unit_metric(r.implicit_f1))
        .sum();

    let mut latencies: Vec<u64> = results.iter().map(|r| r.latency_ms).collect();
    latencies.sort_unstable();
    let p95_idx = ((total as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(total - 1);
    let p95_latency_ms = latencies[p95_idx];

    let pass_at_1_pct = round2((passed / n) * 100.0);
    let mean_reward = round4(reward_sum / n);
    let hallucination_rate_pct = round2((hallucinated / n) * 100.0);
    let explicit_f1 = round4(explicit_sum / n);
    let implicit_f1 = round4(implicit_sum / n);
    let boilerplate_abstention_pct = round2((abstained / n) * 100.0);

    let gate_verdict =
        if pass_at_1_pct >= 80.0 && hallucination_rate_pct <= 5.0 && mean_reward >= 0.75 {
            GateVerdict::Pass
        } else {
            GateVerdict::Fail
        };

    ShootoutReport {
        run_id,
        model_name,
        gym_url,
        created_at_ms,
        total_tasks: total as u32,
        pass_at_1_pct,
        mean_reward,
        hallucination_rate_pct,
        explicit_f1,
        implicit_f1,
        boilerplate_abstention_pct,
        p95_latency_ms,
        gate_verdict,
        results,
    }
}

fn eval_lab_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(EVAL_LAB_DIR)
}

fn load_reports_unlocked(app_data_dir: &Path) -> CommandResult<Vec<ShootoutReport>> {
    let path = eval_lab_dir(app_data_dir).join(REPORTS_FILE);
    read_json_or_default(&path)
}

fn save_reports_unlocked(app_data_dir: &Path, reports: &[ShootoutReport]) -> CommandResult<()> {
    let path = eval_lab_dir(app_data_dir).join(REPORTS_FILE);
    let bytes = serde_json::to_vec_pretty(reports)
        .map_err(|e| CommandError::new("eval_store", format!("serialize reports: {e}")))?;
    write_atomic_0600(&path, &bytes)
        .map_err(|e| CommandError::new("eval_store", format!("save reports: {e}")))
}

fn load_grades_unlocked(app_data_dir: &Path) -> CommandResult<Vec<HumanGradeRecord>> {
    let path = eval_lab_dir(app_data_dir).join(GRADES_FILE);
    read_json_or_default(&path)
}

fn save_grades_unlocked(app_data_dir: &Path, grades: &[HumanGradeRecord]) -> CommandResult<()> {
    let path = eval_lab_dir(app_data_dir).join(GRADES_FILE);
    let bytes = serde_json::to_vec_pretty(grades)
        .map_err(|e| CommandError::new("eval_store", format!("serialize grades: {e}")))?;
    write_atomic_0600(&path, &bytes)
        .map_err(|e| CommandError::new("eval_store", format!("save grades: {e}")))
}

fn read_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> CommandResult<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            CommandError::new("eval_store", format!("corrupt {}: {e}", path.display()))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(err) => Err(CommandError::new(
            "eval_store",
            format!("read {}: {err}", path.display()),
        )),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn sanitize_unit_metric(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, 1.0)
}

fn round2(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 100.0).round() / 100.0
}

fn round4(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 10_000.0).round() / 10_000.0
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Uri;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    #[test]
    fn cohens_kappa_exact_math_and_degenerate_single_class_returns_zero() {
        // Empty input -> 0.0 (no NaN)
        assert_eq!(compute_cohens_kappa(&[]), 0.0);

        // Perfect agreement with balanced classes -> 1.0
        let perfect = [(true, true), (true, true), (false, false), (false, false)];
        assert!((compute_cohens_kappa(&perfect) - 1.0).abs() < 1e-12);

        // Degenerate single-class (rubber-stamp 20/20 Pass or all Fail) -> 0.0 (NOT 1.0)
        let all_true = [(true, true); 20];
        assert_eq!(compute_cohens_kappa(&all_true), 0.0);
        let all_false = [(false, false); 20];
        assert_eq!(compute_cohens_kappa(&all_false), 0.0);

        // 20/20 rubber-stamp Pass records cannot pass Gate 0
        let rubber_stamp: Vec<HumanGradeRecord> = (0..20)
            .map(|i| HumanGradeRecord {
                run_id: "run-1".into(),
                task_id: format!("task-{i}"),
                human_pass: true,
                judge_pass: true,
                critique: String::new(),
                graded_at_ms: i as u64,
            })
            .collect();
        let summary = summarize_calibration(&rubber_stamp);
        assert_eq!(summary.graded_count, 20);
        assert_eq!(summary.cohens_kappa, 0.0);
        assert!(!summary.ready_for_gate1);

        // Complete disagreement with balanced classes -> -1.0
        let opposite = [(true, false), (false, true)];
        assert!((compute_cohens_kappa(&opposite) - (-1.0)).abs() < 1e-12);

        // Known textbook contingency table:
        // a=20, b=5, c=10, d=15 (N=50) -> kappa = 0.40
        let mut pairs = Vec::new();
        pairs.extend(std::iter::repeat_n((true, true), 20));
        pairs.extend(std::iter::repeat_n((true, false), 5));
        pairs.extend(std::iter::repeat_n((false, true), 10));
        pairs.extend(std::iter::repeat_n((false, false), 15));
        let k = compute_cohens_kappa(&pairs);
        assert!((k - 0.40).abs() < 1e-12, "expected 0.40, got {k}");
    }

    #[test]
    fn summarize_calibration_deduplicates_by_run_and_task() {
        let records = vec![
            HumanGradeRecord {
                run_id: "run-1".into(),
                task_id: "t-1".into(),
                human_pass: false,
                judge_pass: true,
                critique: "old".into(),
                graded_at_ms: 100,
            },
            HumanGradeRecord {
                run_id: "run-1".into(),
                task_id: "t-1".into(),
                human_pass: true,
                judge_pass: true,
                critique: "newer".into(),
                graded_at_ms: 200,
            },
            HumanGradeRecord {
                run_id: "run-1".into(),
                task_id: "t-2".into(),
                human_pass: false,
                judge_pass: false,
                critique: "agree fail".into(),
                graded_at_ms: 200,
            },
        ];
        let summary = summarize_calibration(&records);
        assert_eq!(summary.graded_count, 2);
        assert_eq!(summary.raw_agreement_pct, 100.0);
        assert_eq!(summary.cohens_kappa, 1.0);
    }

    #[test]
    fn resolve_completions_url_handles_trailing_slash_on_v1() {
        let with_slash = Url::parse("http://127.0.0.1:8000/v1/").unwrap();
        assert_eq!(
            resolve_completions_url(&with_slash).unwrap().as_str(),
            "http://127.0.0.1:8000/v1/chat/completions"
        );
        let without_slash = Url::parse("http://127.0.0.1:8000/v1").unwrap();
        assert_eq!(
            resolve_completions_url(&without_slash).unwrap().as_str(),
            "http://127.0.0.1:8000/v1/chat/completions"
        );
        let root = Url::parse("http://127.0.0.1:8000/").unwrap();
        assert_eq!(
            resolve_completions_url(&root).unwrap().as_str(),
            "http://127.0.0.1:8000/v1/chat/completions"
        );
    }

    #[test]
    fn verifier_fails_closed_when_safety_fields_missing_and_parses_reward_components() {
        let missing: GymVerifyResponse =
            serde_json::from_str(r#"{"passed": true, "reward": 0.9}"#).unwrap();
        let (hallucinated, abstention, exp_f1, imp_f1) = missing.resolve_metrics();
        assert!(hallucinated, "absent hallucinated must fail closed to true");
        assert!(
            !abstention,
            "absent boilerplate_abstention must fail closed to false"
        );
        assert_eq!(exp_f1, 0.0);
        assert_eq!(imp_f1, 0.0);

        let from_components: GymVerifyResponse = serde_json::from_str(
            r#"{
                "passed": false,
                "reward": 0.2,
                "reward_components": {
                    "verbatim_gate": 0.0,
                    "boilerplate_abstention": 1.0,
                    "explicit_f1": 0.85,
                    "implicit_f1": 0.72
                }
            }"#,
        )
        .unwrap();
        let (h2, a2, e2, i2) = from_components.resolve_metrics();
        assert!(h2, "verbatim_gate == 0.0 must set hallucinated = true");
        assert!(a2, "boilerplate_abstention >= 0.5 must be true");
        assert!((e2 - 0.85).abs() < 1e-9);
        assert!((i2 - 0.72).abs() < 1e-9);
    }

    #[tokio::test]
    async fn loopback_ssrf_refused_for_remote_or_malformed_urls() {
        let dir = tempfile::tempdir().unwrap();
        for bad_gym in [
            "https://example.com:8088",
            "http://169.254.169.254:80",
            "http://localhost:8088",
            "http://user:pass@127.0.0.1:8088",
            "http://127.0.0.1:8088/?extra=1",
            "ftp://127.0.0.1:8088",
        ] {
            let cfg = EvalLabConfig {
                gym_url: bad_gym.into(),
                model_url: "http://127.0.0.1:8000".into(),
                model_name: "Nemotron-3-Super-120B-A12B".into(),
                split: "val".into(),
            };
            let err = run_shootout(dir.path(), cfg, true).await.unwrap_err();
            assert_eq!(err.code, "egress_refused", "url={bad_gym} err={err:?}");
        }

        // Also refuse non-loopback model_url
        let bad_model = EvalLabConfig {
            gym_url: "http://127.0.0.1:8088".into(),
            model_url: "https://api.openai.com/v1".into(),
            model_name: "Gemma 4 31B".into(),
            split: "val".into(),
        };
        let err = run_shootout(dir.path(), bad_model, true).await.unwrap_err();
        assert_eq!(err.code, "egress_refused");
    }

    #[tokio::test]
    async fn live_mock_http_nemo_gym_and_vllm_round_trip() {
        let app = Router::new()
            .route(
                "/health",
                get(|| async { Json(serde_json::json!({ "status": "ok" })) }),
            )
            .route(
                "/tasks",
                get(|uri: Uri| async move {
                    let split = uri
                        .query()
                        .and_then(|q| {
                            q.split('&')
                                .find_map(|kv| kv.strip_prefix("split="))
                                .map(str::to_string)
                        })
                        .unwrap_or_default();
                    Json(serde_json::json!({
                        "tasks": [
                            { "id": format!("{split}-1"), "prompt": "Return exact cap." },
                            { "id": format!("{split}-2"), "prompt": "Abstain on missing exhibit." }
                        ]
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|Json(body): Json<serde_json::Value>| async move {
                    let prompt = body["messages"][0]["content"].as_str().unwrap_or_default();
                    let answer = if prompt.contains("cap") {
                        "Cap is 12 months."
                    } else {
                        "Abstaining: exhibit missing."
                    };
                    Json(serde_json::json!({
                        "choices": [{ "message": { "content": answer } }]
                    }))
                }),
            )
            .route(
                "/verify",
                post(|Json(body): Json<serde_json::Value>| async move {
                    let completion = body["completion"].as_str().unwrap_or_default();
                    let passed =
                        completion.contains("12 months") || completion.contains("Abstaining");
                    Json(serde_json::json!({
                        "passed": passed,
                        "reward": if passed { 0.95 } else { 0.10 },
                        "hallucinated": !passed,
                        "explicit_f1": 0.94,
                        "implicit_f1": 0.88,
                        "boilerplate_abstention": true,
                        "reason": "Mock verifier passed"
                    }))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let base_url = format!("http://127.0.0.1:{}", addr.port());
        let cfg = EvalLabConfig {
            gym_url: base_url.clone(),
            model_url: format!("{base_url}/v1/"),
            model_name: "Nemotron-3-Super-120B-A12B".into(),
            split: "val".into(),
        };

        let report = run_shootout(dir.path(), cfg, false).await.unwrap();
        assert_eq!(report.total_tasks, 2);
        assert_eq!(report.pass_at_1_pct, 100.0);
        assert!((report.mean_reward - 0.95).abs() < 1e-6);
        assert_eq!(report.hallucination_rate_pct, 0.0);
        assert!((report.explicit_f1 - 0.94).abs() < 1e-6);
        assert!((report.implicit_f1 - 0.88).abs() < 1e-6);
        assert_eq!(report.boilerplate_abstention_pct, 100.0);
        assert_eq!(report.gate_verdict, GateVerdict::Pass);
        assert_eq!(report.results[0].task_id, "val-1");
        assert_eq!(report.results[1].task_id, "val-2");

        // Verify persisted state reloads cleanly.
        let loaded = load_eval_lab_state(dir.path()).unwrap();
        assert_eq!(loaded.reports.len(), 1);
        assert_eq!(loaded.reports[0].run_id, report.run_id);

        server.abort();
    }

    #[tokio::test]
    async fn live_shootout_rejects_excessive_task_count() {
        let app = Router::new()
            .route(
                "/health",
                get(|| async { Json(serde_json::json!({ "status": "ok" })) }),
            )
            .route(
                "/tasks",
                get(|| async {
                    let tasks: Vec<serde_json::Value> = (0..300)
                        .map(|i| serde_json::json!({ "id": format!("t-{i}"), "prompt": "p" }))
                        .collect();
                    Json(serde_json::json!({ "tasks": tasks }))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let base_url = format!("http://127.0.0.1:{}", addr.port());
        let err = run_shootout(
            dir.path(),
            EvalLabConfig {
                gym_url: base_url.clone(),
                model_url: base_url,
                model_name: "Gemma 4 31B".into(),
                split: "val".into(),
            },
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "gym_tasks");
        assert!(err.message.contains("exceeding maximum"));

        server.abort();
    }

    #[tokio::test]
    async fn atomic_0600_persistence_authoritative_judge_and_gate0_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let report = run_shootout(
            dir.path(),
            EvalLabConfig {
                gym_url: "http://127.0.0.1:8088".into(),
                model_url: "http://127.0.0.1:8000".into(),
                model_name: "Gemma 4 31B".into(),
                split: "val".into(),
            },
            true,
        )
        .await
        .unwrap();

        // Spoof judge_pass = false on a stored passing task -> Rust must override with true.
        let stored_task_id = report.results[0].task_id.clone();
        assert!(report.results[0].passed);
        record_human_grade(
            dir.path(),
            report.run_id.clone(),
            stored_task_id.clone(),
            true,
            false, // spoofed by webview
            "Authoritative check".into(),
        )
        .unwrap();
        let state = load_eval_lab_state(dir.path()).unwrap();
        let saved = state
            .grades
            .iter()
            .find(|g| g.task_id == stored_task_id)
            .unwrap();
        assert!(
            saved.judge_pass,
            "stored report judge verdict must override caller judge_pass"
        );

        // Record 18 more agreeing grades (total 19, balanced true/false) -> not ready yet.
        for i in 1..19 {
            let label = i < 10;
            let summary = record_human_grade(
                dir.path(),
                report.run_id.clone(),
                format!("task-{i}"),
                label,
                label,
                "Looks accurate".into(),
            )
            .unwrap();
            assert!(!summary.ready_for_gate1);
        }

        // 20th grade brings count to 20 with balanced classes and kappa == 1.0 -> ready!
        let summary = record_human_grade(
            dir.path(),
            report.run_id.clone(),
            "task-19".into(),
            false,
            false,
            "Abstained properly".into(),
        )
        .unwrap();
        assert_eq!(summary.graded_count, 20);
        assert_eq!(summary.raw_agreement_pct, 100.0);
        assert_eq!(summary.cohens_kappa, 1.0);
        assert!(summary.ready_for_gate1);

        // Verify Unix 0o600 permissions on both persisted files.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in [REPORTS_FILE, GRADES_FILE] {
                let path = eval_lab_dir(dir.path()).join(name);
                let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{name} expected mode 0600, got {mode:o}");
            }
        }
    }
}
