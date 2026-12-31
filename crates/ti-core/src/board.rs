//! Live generic Markdown/Obsidian board, bounded meetings, and agent team
//! performance & PIP scorecard engine.
//!
//! Pure Rust, zero Tauri dependencies, and strictly confined to the configured
//! workspace root via `ti-pathguard`. Never hardcodes any personal vault path
//! or name: auto-detects standard layouts (`400_Agent Ops/Board/`, `board/`,
//! `tasks/`) while supporting explicit relative overrides.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ti_pathguard::{Escape, ProjectRoot, write_nofollow};
use ts_rs::TS;
use url::Url;

use crate::clock::now_rfc3339;

/// Path of the generated TypeScript file, relative to `crates/ti-core/bindings`.
macro_rules! types_gen {
    () => {
        "../../../ui/src/core/types.gen.ts"
    };
}

/// Hard cap on invited participants in a bounded meeting room.
pub const MAX_MEETING_PARTICIPANTS: usize = 6;

/// Hard word cap per round enforced in bounded meeting agendas.
pub const MEETING_WORD_CAP: u32 = 150;

/// Errors returned by board inspection and write operations.
#[derive(Debug, Error)]
pub enum BoardError {
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl BoardError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPath(_) => "invalid_path",
            Self::NotFound(_) => "not_found",
            Self::InvalidInput(_) => "invalid_input",
            Self::Io(_) => "io",
        }
    }
}

/// Configuration for reading/writing a workspace board.
///
/// All `*_rel` overrides must be relative paths inside `root` without `..`
/// traversal or symlinks escaping `root`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardConfig {
    pub root: PathBuf,
    pub board_rel: Option<String>,
    pub meetings_rel: Option<String>,
    pub roster_rel: Option<String>,
}

impl BoardConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            board_rel: None,
            meetings_rel: None,
            roster_rel: None,
        }
    }
}

/// Deterministic performance improvement plan (PIP) status for an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum PipStatus {
    Healthy,
    Watch,
    PipRequired,
}

/// A single Markdown task card parsed from the workspace board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct BoardCard {
    pub card_id: String,
    pub title: String,
    pub file_rel: String,
    pub lane: String,
    pub agent: String,
    pub kind: String,
    pub review: String,
    pub needs_decision: bool,
    pub rework: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub progress: Option<String>,
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub budget_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub heartbeat_lock: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub done_test: Option<String>,
    pub recent_log: Vec<String>,
}

/// A directed dependency edge between two cards (`from` must finish before `to`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct BoardEdge {
    pub from: String,
    pub to: String,
}

/// A pending human decision item surfaced from card frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct DecisionItem {
    pub card_id: String,
    pub title: String,
    pub agent: String,
    pub lane: String,
    pub file_rel: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub done_test: Option<String>,
    /// Frontmatter key that flagged this decision (`needs_decision` or `needs_owner`).
    pub source_key: String,
}

/// Aggregated performance and PIP scorecard for one agent across the board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct AgentPerformance {
    pub agent: String,
    pub total_cards: u32,
    pub done_cards: u32,
    pub in_progress: u32,
    pub passed_first_try: u32,
    pub changes_requested_count: u32,
    pub total_rework: u32,
    pub rework_rate_pct: f64,
    pub pass_rate_pct: f64,
    pub bound_skills: Vec<String>,
    pub knowledge_paths: Vec<String>,
    pub pip_status: PipStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pip_reason: Option<String>,
}

/// Summary of one participant's written view in a bounded meeting room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct MeetingViewSummary {
    pub agent: String,
    pub file_rel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verdict: Option<String>,
    pub word_count: u32,
    pub excerpt: String,
}

/// Summary of one targeted cross-reply message in a bounded meeting room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct MeetingMessageSummary {
    pub id: String,
    pub from: String,
    pub to: String,
    pub file_rel: String,
    pub excerpt: String,
}

/// Read-only snapshot of a structured meeting room folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct MeetingRoomSnapshot {
    pub room_id: String,
    pub dir_rel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agenda: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub brief_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub brief_content: Option<String>,
    pub participants: Vec<String>,
    pub views: Vec<MeetingViewSummary>,
    pub messages: Vec<MeetingMessageSummary>,
    pub message_count: u32,
    pub open_questions: Vec<String>,
}

/// Complete snapshot of a workspace board, dependency graph, decision queue,
/// agent performance scorecards, and bounded meeting rooms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct BoardSnapshot {
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub meetings_dir: Option<String>,
    pub updated_at: String,
    pub cards: Vec<BoardCard>,
    pub edges: Vec<BoardEdge>,
    pub decisions: Vec<DecisionItem>,
    pub agents: Vec<AgentPerformance>,
    pub meetings: Vec<MeetingRoomSnapshot>,
}

const BOARD_CANDIDATES: &[&str] = &["400_Agent Ops/Board", "Board", "board", "tasks", "Tasks"];

const MEETINGS_CANDIDATES: &[&str] = &["400_Agent Ops/Meetings", "Meetings", "meetings"];

const ROSTER_CANDIDATES: &[&str] = &[
    "400_Agent Ops/Agent roster.md",
    "Agent roster.md",
    "roster.md",
    "AGENTS.md",
    "agents.md",
];

const SOULS_CANDIDATES: &[&str] = &["900_System/agent-team/souls", "souls", "agents"];

const BRIEF_CANDIDATES: &[(&str, &str)] = &[
    ("for-human.md", "For human"),
    ("for-owner.md", "For owner"),
    ("for-lead.md", "For lead"),
    ("decision-brief.md", "Decision brief"),
];

/// Validates that `rel` is a safe relative path strictly inside `project_root`
/// with no `..` traversal and no symlink escaping `project_root`.
fn resolve_safe_rel(project_root: &ProjectRoot, rel: &str) -> Result<PathBuf, BoardError> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err(BoardError::InvalidPath("empty relative path".into()));
    }
    if trimmed.contains('\0') {
        return Err(BoardError::InvalidPath("NUL byte in path".into()));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Err(BoardError::InvalidPath(format!(
            "absolute path not allowed: {trimmed}"
        )));
    }
    for comp in p.components() {
        match comp {
            Component::ParentDir => {
                return Err(BoardError::InvalidPath(format!(
                    "parent traversal not allowed: {trimmed}"
                )));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(BoardError::InvalidPath(format!(
                    "rooted path not allowed: {trimmed}"
                )));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    match ti_pathguard::contain(project_root, project_root.path(), trimmed) {
        Ok(contained) => Ok(contained.abs),
        Err(Escape::Invalid(reason)) => {
            Err(BoardError::InvalidPath(format!("{trimmed}: {reason}")))
        }
        Err(Escape::Outside { .. }) => Err(BoardError::InvalidPath(format!(
            "path escapes workspace root: {trimmed}"
        ))),
    }
}

/// Ensures an existing filesystem entry is strictly inside `project_root`
/// (rejecting symlinks that escape the root or are dangling).
fn contain_existing_entry(project_root: &ProjectRoot, path: &Path) -> Result<PathBuf, BoardError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        let canonical = dunce::canonicalize(path).map_err(|_| {
            BoardError::InvalidPath(format!(
                "dangling or unreadable symlink: {}",
                path.display()
            ))
        })?;
        if !project_root.holds(&canonical) {
            return Err(BoardError::InvalidPath(format!(
                "symlink escapes workspace root: {}",
                path.display()
            )));
        }
        return Ok(canonical);
    }
    let canonical = dunce::canonicalize(path)?;
    if !project_root.holds(&canonical) {
        return Err(BoardError::InvalidPath(format!(
            "path escapes workspace root: {}",
            path.display()
        )));
    }
    Ok(canonical)
}

fn rel_string(project_root: &ProjectRoot, abs: &Path) -> String {
    abs.strip_prefix(project_root.path())
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Canonicalizes an existing workspace directory root for safe allowlist comparison.
pub fn canonicalize_board_root(root: &Path) -> Result<PathBuf, BoardError> {
    Ok(open_root(root)?.path().to_path_buf())
}

/// Returns true when `candidate` is `parent` itself or strictly contained inside `parent`.
pub fn is_within_root(parent: &Path, candidate: &Path) -> bool {
    let Ok(project_root) = ProjectRoot::open(parent) else {
        return false;
    };
    let Ok(canonical_candidate) = dunce::canonicalize(candidate) else {
        return false;
    };
    project_root.holds(&canonical_candidate)
}

fn open_root(root: &Path) -> Result<ProjectRoot, BoardError> {
    if !root.exists() {
        return Err(BoardError::NotFound(format!(
            "workspace root does not exist: {}",
            root.display()
        )));
    }
    if !root.is_dir() {
        return Err(BoardError::InvalidPath(format!(
            "workspace root is not a directory: {}",
            root.display()
        )));
    }
    ProjectRoot::open(root).map_err(BoardError::Io)
}

fn detect_dir(
    project_root: &ProjectRoot,
    explicit: Option<&str>,
    candidates: &[&str],
) -> Result<Option<PathBuf>, BoardError> {
    if let Some(rel) = explicit {
        let abs = resolve_safe_rel(project_root, rel)?;
        if abs.is_dir() {
            return Ok(Some(abs));
        }
        return Err(BoardError::NotFound(format!(
            "configured directory not found: {rel}"
        )));
    }
    for candidate in candidates {
        let joined = project_root.path().join(candidate);
        if fs::symlink_metadata(&joined).is_ok() {
            let safe = resolve_safe_rel(project_root, candidate)?;
            if safe.is_dir() {
                return Ok(Some(safe));
            }
        }
    }
    Ok(None)
}

fn detect_file(
    project_root: &ProjectRoot,
    explicit: Option<&str>,
    candidates: &[&str],
) -> Result<Option<PathBuf>, BoardError> {
    if let Some(rel) = explicit {
        let abs = resolve_safe_rel(project_root, rel)?;
        if abs.is_file() {
            return Ok(Some(abs));
        }
        return Err(BoardError::NotFound(format!(
            "configured file not found: {rel}"
        )));
    }
    for candidate in candidates {
        let joined = project_root.path().join(candidate);
        if fs::symlink_metadata(&joined).is_ok() {
            let safe = resolve_safe_rel(project_root, candidate)?;
            if safe.is_file() {
                return Ok(Some(safe));
            }
        }
    }
    Ok(None)
}

/// Reads a complete `BoardSnapshot` from `root` using auto-detected paths.
pub fn load_snapshot(root: &Path) -> Result<BoardSnapshot, BoardError> {
    load_snapshot_with_config(&BoardConfig::new(root))
}

/// Reads a complete `BoardSnapshot` using an explicit `BoardConfig`.
pub fn load_snapshot_with_config(config: &BoardConfig) -> Result<BoardSnapshot, BoardError> {
    let project_root = open_root(&config.root)?;

    let board_dir = detect_dir(&project_root, config.board_rel.as_deref(), BOARD_CANDIDATES)?;
    let meetings_dir = detect_dir(
        &project_root,
        config.meetings_rel.as_deref(),
        MEETINGS_CANDIDATES,
    )?;
    let roster_file = detect_file(
        &project_root,
        config.roster_rel.as_deref(),
        ROSTER_CANDIDATES,
    )?;

    let mut parsed_cards: Vec<(BoardCard, String)> = Vec::new();
    if let Some(ref dir) = board_dir {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        entries.sort();

        for path in entries {
            let safe_path = match contain_existing_entry(&project_root, &path) {
                Ok(p) if p.is_file() => p,
                Ok(_) => continue,
                Err(err) => return Err(err),
            };
            let content = fs::read_to_string(&safe_path)?;
            let file_rel = rel_string(&project_root, &safe_path);
            if let Some((card, source_key)) = parse_card(&content, &safe_path, &file_rel) {
                parsed_cards.push((card, source_key));
            }
        }
    }

    parsed_cards.sort_by(|(a, _), (b, _)| a.card_id.cmp(&b.card_id));

    let mut cards: Vec<BoardCard> = Vec::with_capacity(parsed_cards.len());
    let mut decisions: Vec<DecisionItem> = Vec::new();
    let mut edges: Vec<BoardEdge> = Vec::new();

    for (card, source_key) in parsed_cards {
        for dep in &card.depends_on {
            edges.push(BoardEdge {
                from: dep.clone(),
                to: card.card_id.clone(),
            });
        }
        if card.needs_decision {
            let summary = card
                .recent_log
                .last()
                .cloned()
                .or_else(|| card.done_test.clone())
                .unwrap_or_else(|| {
                    format!("{} ({}) requires human review.", card.card_id, card.lane)
                });
            decisions.push(DecisionItem {
                card_id: card.card_id.clone(),
                title: card.title.clone(),
                agent: card.agent.clone(),
                lane: card.lane.clone(),
                file_rel: card.file_rel.clone(),
                summary,
                done_test: card.done_test.clone(),
                source_key,
            });
        }
        cards.push(card);
    }

    let agent_meta = load_agent_metadata(&project_root, roster_file.as_deref())?;
    let agents = compute_agent_performance(&cards, &agent_meta);

    let meetings = match meetings_dir {
        Some(ref dir) => load_meetings(&project_root, dir)?,
        None => Vec::new(),
    };

    Ok(BoardSnapshot {
        root: project_root.path().to_string_lossy().into_owned(),
        board_dir: board_dir.as_ref().map(|d| rel_string(&project_root, d)),
        meetings_dir: meetings_dir.as_ref().map(|d| rel_string(&project_root, d)),
        updated_at: now_rfc3339(),
        cards,
        edges,
        decisions,
        agents,
        meetings,
    })
}

/// Atomically records a human decision on `card_id`: clears `needs_decision` /
/// `needs_owner` to `false` in YAML frontmatter, appends a dated line under
/// `## Log`, and returns the refreshed `BoardSnapshot`.
pub fn record_decision(
    root: &Path,
    card_id: &str,
    choice: &str,
    note: &str,
) -> Result<BoardSnapshot, BoardError> {
    record_decision_with_config(&BoardConfig::new(root), card_id, choice, note)
}

/// Config-aware variant of `record_decision`.
pub fn record_decision_with_config(
    config: &BoardConfig,
    card_id: &str,
    choice: &str,
    note: &str,
) -> Result<BoardSnapshot, BoardError> {
    let clean_card_id = card_id.trim();
    let clean_choice = sanitize_single_line(choice);
    let clean_note = sanitize_single_line(note);
    if clean_card_id.is_empty() {
        return Err(BoardError::InvalidInput("card_id is required".into()));
    }
    if clean_choice.is_empty() {
        return Err(BoardError::InvalidInput(
            "decision choice is required".into(),
        ));
    }

    let project_root = open_root(&config.root)?;
    let board_dir = detect_dir(&project_root, config.board_rel.as_deref(), BOARD_CANDIDATES)?
        .ok_or_else(|| BoardError::NotFound("no board directory found in workspace".into()))?;

    let mut target_path: Option<PathBuf> = None;
    for entry in fs::read_dir(&board_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        // Check symlink status on the raw directory entry BEFORE canonicalizing.
        let raw_meta = fs::symlink_metadata(&path)?;
        let is_symlink = raw_meta.file_type().is_symlink();
        let safe_path = contain_existing_entry(&project_root, &path)?;
        if !safe_path.is_file() {
            continue;
        }
        let content = fs::read_to_string(&safe_path)?;
        let file_rel = rel_string(&project_root, &safe_path);
        if let Some((card, _)) = parse_card(&content, &safe_path, &file_rel)
            && card.card_id.eq_ignore_ascii_case(clean_card_id)
        {
            if is_symlink {
                return Err(BoardError::InvalidPath(format!(
                    "refusing to write through symlink: {}",
                    path.display()
                )));
            }
            target_path = Some(safe_path);
            break;
        }
    }

    let target_path = target_path
        .ok_or_else(|| BoardError::NotFound(format!("card not found on board: {clean_card_id}")))?;

    let original = fs::read_to_string(&target_path)?;
    let today = &now_rfc3339()[..10];
    let log_entry = if clean_note.is_empty() {
        format!("- {today}: Decision ({clean_choice})")
    } else {
        format!("- {today}: Decision ({clean_choice}): {clean_note}")
    };
    let updated = apply_decision_to_markdown(&original, &log_entry);

    atomic_write_file(&project_root, &target_path, updated.as_bytes())?;
    load_snapshot_with_config(config)
}

/// Creates a bounded meeting room folder `<meetings_dir>/<YYYY-MM-DD> <slug>/`
/// with `agenda.md`, `views/`, and `messages/`, strictly scoped to `participants`
/// and enforcing the 150-word round cap and charter boundary.
pub fn create_bounded_meeting(
    root: &Path,
    topic: &str,
    participants: &[String],
    agenda: &str,
) -> Result<MeetingRoomSnapshot, BoardError> {
    create_bounded_meeting_with_config(&BoardConfig::new(root), topic, participants, agenda)
}

/// Config-aware variant of `create_bounded_meeting`.
pub fn create_bounded_meeting_with_config(
    config: &BoardConfig,
    topic: &str,
    participants: &[String],
    agenda: &str,
) -> Result<MeetingRoomSnapshot, BoardError> {
    let clean_topic = sanitize_single_line(topic);
    if clean_topic.is_empty() {
        return Err(BoardError::InvalidInput("meeting topic is required".into()));
    }
    let slug = slugify(&clean_topic);
    if slug.is_empty() {
        return Err(BoardError::InvalidInput(
            "meeting topic must contain alphanumeric characters".into(),
        ));
    }

    let mut clean_participants: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for raw in participants {
        let p = sanitize_single_line(raw);
        if p.is_empty() {
            continue;
        }
        let key = p.to_ascii_lowercase();
        if seen.insert(key) {
            clean_participants.push(p);
        }
    }
    if clean_participants.is_empty() {
        return Err(BoardError::InvalidInput(
            "at least one participant is required".into(),
        ));
    }
    if clean_participants.len() > MAX_MEETING_PARTICIPANTS {
        return Err(BoardError::InvalidInput(format!(
            "bounded meetings allow at most {MAX_MEETING_PARTICIPANTS} participants"
        )));
    }

    let project_root = open_root(&config.root)?;
    let meetings_dir = if let Some(ref rel) = config.meetings_rel {
        let abs = resolve_safe_rel(&project_root, rel)?;
        fs::create_dir_all(&abs)?;
        dunce::canonicalize(&abs)?
    } else if let Some(dir) = detect_dir(&project_root, None, MEETINGS_CANDIDATES)? {
        dir
    } else {
        let default_rel = if project_root.path().join("400_Agent Ops").is_dir() {
            "400_Agent Ops/Meetings"
        } else {
            "meetings"
        };
        let abs = resolve_safe_rel(&project_root, default_rel)?;
        fs::create_dir_all(&abs)?;
        dunce::canonicalize(&abs)?
    };

    let today = &now_rfc3339()[..10];
    let base_room_id = format!("{today} {slug}");
    let mut room_id = base_room_id.clone();
    let mut suffix = 2u32;
    while meetings_dir.join(&room_id).exists() {
        room_id = format!("{base_room_id}-{suffix}");
        suffix += 1;
    }

    let room_rel = format!("{}/{}", rel_string(&project_root, &meetings_dir), room_id);
    let room_abs = resolve_safe_rel(&project_root, &room_rel)?;
    fs::create_dir_all(room_abs.join("views"))?;
    fs::create_dir_all(room_abs.join("messages"))?;

    let clean_agenda = agenda.trim();
    let topic_yaml = yaml_quote(&clean_topic);
    let today_yaml = yaml_quote(today);
    let participants_yaml = clean_participants
        .iter()
        .map(|p| format!("  - {}", yaml_quote(p)))
        .collect::<Vec<_>>()
        .join("\n");
    let participants_bullets = clean_participants
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n");

    let agenda_body = if clean_agenda.is_empty() {
        "Review open blockers, verify primary sources, and return a concrete verdict.".to_string()
    } else {
        clean_agenda.to_string()
    };

    let agenda_md = format!(
        "---\ntopic: {topic_yaml}\ndate: {today_yaml}\nstatus: open\nword_cap: {MEETING_WORD_CAP}\ncharter_bounded: true\nparticipants:\n{participants_yaml}\n---\n\n# {clean_topic}\n\n## Agenda\n\n{agenda_body}\n\n## Participants\n\n{participants_bullets}\n\n## Bounded Rules\n\n- Scope: Only invited participants listed above may write to `views/` or `messages/`.\n- Word cap: Each round view is capped at {MEETING_WORD_CAP} words.\n- Charter boundary: Speak only to your charter and cite primary source lines.\n- Verdict required: End each view with `Verdict: support`, `Verdict: support with changes`, or `Verdict: oppose`.\n"
    );

    let agenda_path = room_abs.join("agenda.md");
    atomic_write_file(&project_root, &agenda_path, agenda_md.as_bytes())?;

    let canonical_room = dunce::canonicalize(&room_abs)?;
    parse_meeting_room(&project_root, &canonical_room)
}

fn yaml_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Writes `bytes` to `target` strictly inside `project_root` via
/// `ti_pathguard::write_nofollow` (O_NOFOLLOW directory walk, `st_nlink == 1`,
/// exclusive temp file, `fsync`, atomic `renameat`, and cleanup on failure).
fn atomic_write_file(
    project_root: &ProjectRoot,
    target: &Path,
    bytes: &[u8],
) -> Result<(), BoardError> {
    let parent = target.parent().ok_or_else(|| {
        BoardError::InvalidPath(format!(
            "target has no parent directory: {}",
            target.display()
        ))
    })?;
    let canonical_parent = dunce::canonicalize(parent)?;
    if !project_root.holds(&canonical_parent) {
        return Err(BoardError::InvalidPath(format!(
            "write parent escapes workspace root: {}",
            parent.display()
        )));
    }
    let file_name = target
        .file_name()
        .ok_or_else(|| BoardError::InvalidPath("invalid target file name".into()))?;
    let canonical_target = canonical_parent.join(file_name);
    if !project_root.holds(&canonical_target) {
        return Err(BoardError::InvalidPath(format!(
            "write target escapes workspace root: {}",
            target.display()
        )));
    }
    write_nofollow(&canonical_target, bytes).map_err(|err| {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            BoardError::InvalidPath(err.to_string())
        } else {
            BoardError::Io(err)
        }
    })
}

fn sanitize_single_line(input: &str) -> String {
    input
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 64 {
        out.truncate(64);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

/// Applies `needs_decision: false` / `needs_owner: false` in YAML frontmatter
/// and appends `log_entry` under `## Log`. Preserves leading UTF-8 BOM and only
/// rewrites inside a closed `--- ... ---` frontmatter fence.
fn apply_decision_to_markdown(original: &str, log_entry: &str) -> String {
    let has_bom = original.starts_with('\u{feff}');
    let without_bom = original.strip_prefix('\u{feff}').unwrap_or(original);
    let eol = if without_bom.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let normalized = without_bom.replace("\r\n", "\n");
    let lines: Vec<String> = normalized.lines().map(str::to_string).collect();

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + 4);
    let mut i = 0;

    if lines.first().map(|l| l.trim()) == Some("---")
        && let Some(closing_offset) = lines[1..].iter().position(|l| l.trim() == "---")
    {
        let closing_idx = 1 + closing_offset;
        out_lines.push(lines[0].clone());
        let mut updated_any = false;
        for line in &lines[1..closing_idx] {
            if let Some((key, _)) = split_yaml_kv(line) {
                let lower = key.to_ascii_lowercase();
                if lower == "needs_decision" {
                    out_lines.push("needs_decision: false".to_string());
                    updated_any = true;
                    continue;
                }
                if lower == "needs_owner" {
                    out_lines.push("needs_owner: false".to_string());
                    updated_any = true;
                    continue;
                }
            }
            out_lines.push(line.clone());
        }
        if !updated_any {
            out_lines.push("needs_decision: false".to_string());
        }
        out_lines.push(lines[closing_idx].clone());
        i = closing_idx + 1;
    }

    let body_start = out_lines.len();
    out_lines.extend_from_slice(&lines[i..]);

    // Find `## Log` or `### Log` section and append at the end of that section.
    let mut log_heading_idx: Option<usize> = None;
    for (idx, line) in out_lines.iter().enumerate().skip(body_start) {
        let t = line.trim();
        if t.eq_ignore_ascii_case("## Log") || t.eq_ignore_ascii_case("### Log") {
            log_heading_idx = Some(idx);
            break;
        }
    }

    if let Some(start_idx) = log_heading_idx {
        let mut insert_idx = out_lines.len();
        for (idx, line) in out_lines.iter().enumerate().skip(start_idx + 1) {
            let t = line.trim();
            if t.starts_with("## ") || t.starts_with("# ") {
                insert_idx = idx;
                break;
            }
        }
        while insert_idx > start_idx + 1 && out_lines[insert_idx - 1].trim().is_empty() {
            insert_idx -= 1;
        }
        out_lines.insert(insert_idx, log_entry.to_string());
    } else {
        if !out_lines.is_empty() && !out_lines.last().unwrap().trim().is_empty() {
            out_lines.push(String::new());
        }
        out_lines.push("## Log".to_string());
        out_lines.push(String::new());
        out_lines.push(log_entry.to_string());
    }

    let mut result = String::with_capacity(original.len() + log_entry.len() + 16);
    if has_bom {
        result.push('\u{feff}');
    }
    result.push_str(&out_lines.join(eol));
    result.push_str(eol);
    result
}

// ---- Markdown / YAML frontmatter parsing ----

#[derive(Default)]
struct Frontmatter {
    scalars: BTreeMap<String, String>,
    lists: BTreeMap<String, Vec<String>>,
}

fn parse_frontmatter(content: &str) -> (Frontmatter, &str) {
    let trimmed_start = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = trimmed_start.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (Frontmatter::default(), trimmed_start);
    };
    if first.trim() != "---" {
        return (Frontmatter::default(), trimmed_start);
    }

    let mut fm = Frontmatter::default();
    let mut offset = first.len();
    let mut current_list_key: Option<String> = None;
    let mut closed = false;

    for line in lines {
        offset += line.len();
        let trimmed = line.trim();
        if trimmed == "---" {
            closed = true;
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ")
            && let Some(ref key) = current_list_key
        {
            let cleaned = unquote_yaml(item);
            if !cleaned.is_empty() {
                fm.lists.entry(key.clone()).or_default().push(cleaned);
            }
            continue;
        }
        if let Some((key, val)) = split_yaml_kv(trimmed) {
            let lower = key.to_ascii_lowercase();
            let val_trimmed = val.trim();
            if val_trimmed.is_empty() {
                current_list_key = Some(lower);
            } else if val_trimmed.starts_with('[') && val_trimmed.ends_with(']') {
                let inner = &val_trimmed[1..val_trimmed.len() - 1];
                let items: Vec<String> = inner
                    .split(',')
                    .map(unquote_yaml)
                    .filter(|s| !s.is_empty())
                    .collect();
                fm.lists.insert(lower, items);
                current_list_key = None;
            } else {
                fm.scalars.insert(lower, unquote_yaml(val_trimmed));
                current_list_key = None;
            }
        }
    }

    if !closed {
        return (Frontmatter::default(), trimmed_start);
    }
    (fm, &trimmed_start[offset..])
}

fn split_yaml_kv(line: &str) -> Option<(&str, &str)> {
    let idx = line.find(':')?;
    let key = line[..idx].trim();
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    let val = &line[idx + 1..];
    Some((key, val))
}

fn unquote_yaml(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip trailing inline comments outside quotes.
    if !s.starts_with('"')
        && !s.starts_with('\'')
        && let Some(idx) = s.find(" #")
    {
        s = s[..idx].trim();
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s = &s[1..s.len() - 1];
    }
    s.trim().to_string()
}

fn parse_bool(val: Option<&String>) -> bool {
    matches!(
        val.map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("true" | "yes" | "1")
    )
}

fn clean_card_ref(raw: &str) -> String {
    let mut s = raw.trim();
    if s.starts_with("[[") && s.ends_with("]]") && s.len() >= 4 {
        s = &s[2..s.len() - 2];
    }
    if let Some((left, _)) = s.split_once('|') {
        s = left;
    }
    // If someone wrote `AB-12 Some Title`, take the leading card ID token.
    let first = s.split_whitespace().next().unwrap_or(s);
    first.trim().to_string()
}

fn normalize_lane(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "backlog" | "todo" | "to do" | "queued" => "Backlog".to_string(),
        "in progress" | "in_progress" | "in-progress" | "active" | "doing" => {
            "In progress".to_string()
        }
        "in review" | "in_review" | "in-review" | "review" => "In review".to_string(),
        "blocked" | "waiting" => "Blocked".to_string(),
        "done" | "complete" | "completed" | "shipped" => "Done".to_string(),
        other if !other.is_empty() => raw.trim().to_string(),
        _ => "Backlog".to_string(),
    }
}

fn parse_card(content: &str, path: &Path, file_rel: &str) -> Option<(BoardCard, String)> {
    let (fm, body) = parse_frontmatter(content);
    let stem = path.file_stem()?.to_str()?;

    let card_id = fm
        .scalars
        .get("card_id")
        .or_else(|| fm.scalars.get("id"))
        .cloned()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            // Fallback: leading token like `AB-123` in filename.
            let first = stem.split_whitespace().next()?;
            if first.contains('-') && first.chars().any(|c| c.is_ascii_digit()) {
                Some(first.to_string())
            } else {
                None
            }
        })?;

    // Skip non-card markdown notes that have neither `card_id` nor `lane`.
    if !fm.scalars.contains_key("card_id")
        && !fm.scalars.contains_key("id")
        && !fm.scalars.contains_key("lane")
    {
        return None;
    }

    let title = extract_h1(body)
        .or_else(|| fm.scalars.get("title").cloned())
        .unwrap_or_else(|| {
            stem.strip_prefix(&card_id)
                .map(|rest| rest.trim_start_matches([' ', '-', '_']).trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(stem)
                .to_string()
        });

    let lane = fm
        .scalars
        .get("lane")
        .or_else(|| fm.scalars.get("status"))
        .map(|s| normalize_lane(s))
        .unwrap_or_else(|| "Backlog".to_string());

    let agent = fm
        .scalars
        .get("agent")
        .or_else(|| fm.scalars.get("owner"))
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unassigned".to_string());

    let kind = fm
        .scalars
        .get("kind")
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Task".to_string());

    let review = fm
        .scalars
        .get("review")
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Not started".to_string());

    let needs_decision_flag = parse_bool(fm.scalars.get("needs_decision"));
    let needs_owner_flag = parse_bool(fm.scalars.get("needs_owner"));
    let needs_decision = needs_decision_flag || needs_owner_flag;
    let source_key = if needs_decision_flag {
        "needs_decision".to_string()
    } else if needs_owner_flag {
        "needs_owner".to_string()
    } else {
        "needs_decision".to_string()
    };

    let rework = fm
        .scalars
        .get("rework")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);

    let budget_turns = fm
        .scalars
        .get("budget_turns")
        .and_then(|s| s.parse::<u32>().ok());

    let non_empty =
        |key: &str| -> Option<String> { fm.scalars.get(key).cloned().filter(|s| !s.is_empty()) };

    let mut depends_on: Vec<String> = Vec::new();
    if let Some(list) = fm.lists.get("depends_on") {
        for item in list {
            let cleaned = clean_card_ref(item);
            if !cleaned.is_empty() && !depends_on.contains(&cleaned) {
                depends_on.push(cleaned);
            }
        }
    } else if let Some(scalar) = fm.scalars.get("depends_on") {
        for item in scalar.split(',') {
            let cleaned = clean_card_ref(item);
            if !cleaned.is_empty() && !depends_on.contains(&cleaned) {
                depends_on.push(cleaned);
            }
        }
    }

    let done_test = extract_section(body, "done test");
    let recent_log = extract_log_lines(body, 8);

    Some((
        BoardCard {
            card_id,
            title,
            file_rel: file_rel.to_string(),
            lane,
            agent,
            kind,
            review,
            needs_decision,
            rework,
            tier: non_empty("tier"),
            repo: non_empty("repo"),
            pr: sanitize_http_url(non_empty("pr")),
            progress: non_empty("progress"),
            depends_on,
            budget_turns,
            heartbeat_lock: non_empty("heartbeat_lock"),
            done_test,
            recent_log,
        },
        source_key,
    ))
}

/// Accepts only `http://` or `https://` URLs; rejects `javascript:`, `file:`, etc.
fn sanitize_http_url(raw: Option<String>) -> Option<String> {
    let text = raw?;
    let parsed = Url::parse(text.trim()).ok()?;
    match parsed.scheme() {
        "http" | "https" => Some(parsed.into()),
        _ => None,
    }
}

fn extract_h1(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let title = rest.trim();
            if !title.is_empty() {
                return Some(title.to_string());
            }
        }
    }
    None
}

fn extract_section(body: &str, heading_lower: &str) -> Option<String> {
    let mut capturing = false;
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed
            .strip_prefix("## ")
            .or_else(|| trimmed.strip_prefix("### "))
        {
            if capturing {
                break;
            }
            if h.trim().to_ascii_lowercase() == heading_lower {
                capturing = true;
            }
            continue;
        }
        if capturing && trimmed.starts_with("# ") {
            break;
        }
        if capturing {
            lines.push(line);
        }
    }
    let text = lines.join("\n").trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn extract_log_lines(body: &str, limit: usize) -> Vec<String> {
    let Some(section) = extract_section(body, "log") else {
        return Vec::new();
    };
    let mut entries: Vec<String> = section
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            l.strip_prefix("- ")
                .or_else(|| l.strip_prefix("* "))
                .unwrap_or(l)
                .trim()
                .to_string()
        })
        .collect();
    if entries.len() > limit {
        entries.drain(0..(entries.len() - limit));
    }
    entries
}

// ---- Agent metadata & PIP scorecard ----

#[derive(Default, Clone)]
struct AgentMetadata {
    bound_skills: BTreeSet<String>,
    knowledge_paths: BTreeSet<String>,
}

fn load_agent_metadata(
    project_root: &ProjectRoot,
    roster_file: Option<&Path>,
) -> Result<BTreeMap<String, AgentMetadata>, BoardError> {
    let mut map: BTreeMap<String, AgentMetadata> = BTreeMap::new();

    if let Some(path) = roster_file
        && let Ok(content) = fs::read_to_string(path)
    {
        parse_roster_markdown(&content, &mut map);
    }

    for candidate in SOULS_CANDIDATES {
        let joined = project_root.path().join(candidate);
        if fs::symlink_metadata(&joined).is_ok() {
            let safe = resolve_safe_rel(project_root, candidate)?;
            if !safe.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&safe)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let safe_file = contain_existing_entry(project_root, &path)?;
                if !safe_file.is_file() {
                    continue;
                }
                let content = fs::read_to_string(&safe_file)?;
                parse_soul_markdown(&content, &safe_file, project_root, &mut map);
            }
            break;
        }
    }

    Ok(map)
}

fn parse_roster_markdown(content: &str, out: &mut BTreeMap<String, AgentMetadata>) {
    let mut current_agent: Option<String> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed
            .strip_prefix("## ")
            .or_else(|| trimmed.strip_prefix("### "))
        {
            let name = h.trim();
            if !name.is_empty() && !name.to_ascii_lowercase().starts_with("lessons") {
                current_agent = Some(name.to_string());
                out.entry(name.to_string()).or_default();
            }
            continue;
        }
        if let Some(ref agent) = current_agent {
            let lower = trimmed.to_ascii_lowercase();
            let entry = out.entry(agent.clone()).or_default();
            if lower.contains("skill") {
                for tok in extract_backticked_tokens(trimmed) {
                    entry.bound_skills.insert(tok);
                }
            }
            if lower.contains("knowledge") || lower.contains("source") || lower.contains("path") {
                for tok in extract_backticked_tokens(trimmed) {
                    if tok.contains('/') || tok.ends_with(".md") {
                        entry.knowledge_paths.insert(tok);
                    }
                }
            }
        }
    }
}

fn parse_soul_markdown(
    content: &str,
    path: &Path,
    project_root: &ProjectRoot,
    out: &mut BTreeMap<String, AgentMetadata>,
) {
    let (fm, body) = parse_frontmatter(content);
    let agent = fm
        .scalars
        .get("agent")
        .or_else(|| fm.scalars.get("name"))
        .cloned()
        .or_else(|| extract_h1(body))
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Agent")
                .replace('-', " ")
        });
    let entry = out.entry(agent).or_default();
    entry.knowledge_paths.insert(rel_string(project_root, path));
    if let Some(skills) = fm.lists.get("skills") {
        for s in skills {
            entry.bound_skills.insert(s.clone());
        }
    }
    if let Some(paths) = fm.lists.get("knowledge") {
        for p in paths {
            entry.knowledge_paths.insert(p.clone());
        }
    }
    for line in body.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("skill") {
            for tok in extract_backticked_tokens(line) {
                if !tok.contains('/') && !tok.contains(' ') {
                    entry.bound_skills.insert(tok);
                }
            }
        }
        if lower.contains("knowledge") || lower.contains("memo") || lower.contains("claude.md") {
            for tok in extract_backticked_tokens(line) {
                if tok.contains('/') || tok.ends_with(".md") {
                    entry.knowledge_paths.insert(tok);
                }
            }
        }
    }
}

fn extract_backticked_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let tok = after[..end].trim();
        if !tok.is_empty() {
            tokens.push(tok.to_string());
        }
        rest = &after[end + 1..];
    }
    tokens
}

/// Evaluates the deterministic PIP threshold rule for one agent.
pub fn evaluate_pip_status(
    total_cards: u32,
    rework_rate_pct: f64,
    changes_requested_count: u32,
) -> (PipStatus, Option<String>) {
    let rate = if rework_rate_pct.is_finite() {
        rework_rate_pct.clamp(0.0, 100.0)
    } else {
        0.0
    };

    if total_cards >= 2 && (rate >= 40.0 || changes_requested_count >= 2) {
        let reason = if rate >= 40.0 && changes_requested_count >= 2 {
            format!(
                "Rework rate {rate:.1}% (>= 40%) and {changes_requested_count} cards with changes requested across {total_cards} cards"
            )
        } else if rate >= 40.0 {
            format!("Rework rate {rate:.1}% (>= 40%) across {total_cards} cards")
        } else {
            format!(
                "{changes_requested_count} cards with changes requested across {total_cards} cards"
            )
        };
        return (PipStatus::PipRequired, Some(reason));
    }

    if rate >= 20.0 || changes_requested_count >= 1 {
        let reason = if rate >= 20.0 && changes_requested_count >= 1 {
            format!(
                "Rework rate {rate:.1}% (>= 20%) and {changes_requested_count} card(s) with changes requested"
            )
        } else if rate >= 20.0 {
            format!("Rework rate {rate:.1}% (>= 20%)")
        } else {
            format!("{changes_requested_count} card(s) with changes requested")
        };
        return (PipStatus::Watch, Some(reason));
    }

    (PipStatus::Healthy, None)
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn compute_agent_performance(
    cards: &[BoardCard],
    metadata: &BTreeMap<String, AgentMetadata>,
) -> Vec<AgentPerformance> {
    let mut by_agent: BTreeMap<String, Vec<&BoardCard>> = BTreeMap::new();
    for name in metadata.keys() {
        by_agent.entry(name.clone()).or_default();
    }
    for card in cards {
        by_agent.entry(card.agent.clone()).or_default().push(card);
    }

    let mut out = Vec::with_capacity(by_agent.len());
    for (agent, agent_cards) in by_agent {
        let total_cards = agent_cards.len() as u32;
        let mut done_cards = 0u32;
        let mut in_progress = 0u32;
        let mut passed_first_try = 0u32;
        let mut changes_requested_count = 0u32;
        let mut total_rework = 0u32;
        let mut reworked_cards = 0u32;

        for card in &agent_cards {
            let lane_lower = card.lane.to_ascii_lowercase();
            let review_lower = card.review.to_ascii_lowercase();
            if lane_lower == "done" {
                done_cards += 1;
            } else if lane_lower == "in progress" {
                in_progress += 1;
            }
            if review_lower == "changes requested" {
                changes_requested_count += 1;
            }
            if card.rework > 0 {
                reworked_cards += 1;
                total_rework += card.rework;
            }
            if (review_lower == "passed" || lane_lower == "done") && card.rework == 0 {
                passed_first_try += 1;
            }
        }

        let rework_rate_pct = if total_cards == 0 {
            0.0
        } else {
            round1((f64::from(reworked_cards) / f64::from(total_cards)) * 100.0)
        };
        let pass_rate_pct = if total_cards == 0 {
            100.0
        } else {
            round1((f64::from(passed_first_try) / f64::from(total_cards)) * 100.0)
        };

        let (pip_status, pip_reason) =
            evaluate_pip_status(total_cards, rework_rate_pct, changes_requested_count);

        let meta = metadata.get(&agent);
        let bound_skills = meta
            .map(|m| m.bound_skills.iter().cloned().collect())
            .unwrap_or_default();
        let knowledge_paths = meta
            .map(|m| m.knowledge_paths.iter().cloned().collect())
            .unwrap_or_default();

        out.push(AgentPerformance {
            agent,
            total_cards,
            done_cards,
            in_progress,
            passed_first_try,
            changes_requested_count,
            total_rework,
            rework_rate_pct,
            pass_rate_pct,
            bound_skills,
            knowledge_paths,
            pip_status,
            pip_reason,
        });
    }

    out
}

// ---- Structured meeting rooms ----

fn load_meetings(
    project_root: &ProjectRoot,
    meetings_dir: &Path,
) -> Result<Vec<MeetingRoomSnapshot>, BoardError> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(meetings_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    dirs.sort();
    dirs.reverse();

    let mut rooms = Vec::new();
    for path in dirs {
        let safe = contain_existing_entry(project_root, &path)?;
        if !safe.is_dir() {
            continue;
        }
        rooms.push(parse_meeting_room(project_root, &safe)?);
    }
    Ok(rooms)
}

fn parse_meeting_room(
    project_root: &ProjectRoot,
    room_dir: &Path,
) -> Result<MeetingRoomSnapshot, BoardError> {
    let room_id = room_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("meeting")
        .to_string();
    let dir_rel = rel_string(project_root, room_dir);

    let mut participants: BTreeSet<String> = BTreeSet::new();
    let mut open_questions: Vec<String> = Vec::new();

    let agenda = read_optional_room_file(project_root, &room_dir.join("agenda.md"))?;
    if let Some(ref agenda_text) = agenda {
        let (fm, _) = parse_frontmatter(agenda_text);
        if let Some(list) = fm.lists.get("participants") {
            for p in list {
                participants.insert(p.clone());
            }
        }
        collect_questions(agenda_text, &mut open_questions);
    }

    let mut brief_title = None;
    let mut brief_content = None;
    for (filename, default_title) in BRIEF_CANDIDATES {
        if let Some(text) = read_optional_room_file(project_root, &room_dir.join(filename))? {
            collect_questions(&text, &mut open_questions);
            brief_title = extract_h1(&text).or_else(|| Some((*default_title).to_string()));
            brief_content = Some(text);
            break;
        }
    }

    let mut views = Vec::new();
    let views_dir = room_dir.join("views");
    if fs::symlink_metadata(&views_dir).is_ok() {
        let safe_views = contain_existing_entry(project_root, &views_dir)?;
        if safe_views.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(&safe_views)?
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            entries.sort();
            for path in entries {
                let safe_file = contain_existing_entry(project_root, &path)?;
                if !safe_file.is_file() {
                    continue;
                }
                let content = fs::read_to_string(&safe_file)?;
                let (fm, body) = parse_frontmatter(&content);
                let agent = fm.scalars.get("agent").cloned().unwrap_or_else(|| {
                    safe_file
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("participant")
                        .to_string()
                });
                participants.insert(agent.clone());
                let verdict = fm
                    .scalars
                    .get("verdict")
                    .cloned()
                    .or_else(|| extract_verdict_line(body));
                let word_count = body.split_whitespace().count() as u32;
                let excerpt = make_excerpt(body, 220);
                views.push(MeetingViewSummary {
                    agent,
                    file_rel: rel_string(project_root, &safe_file),
                    verdict,
                    word_count,
                    excerpt,
                });
            }
        }
    }

    let mut messages = Vec::new();
    let messages_dir = room_dir.join("messages");
    if fs::symlink_metadata(&messages_dir).is_ok() {
        let safe_messages = contain_existing_entry(project_root, &messages_dir)?;
        if safe_messages.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(&safe_messages)?
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            entries.sort();
            for path in entries {
                let safe_file = contain_existing_entry(project_root, &path)?;
                if !safe_file.is_file() {
                    continue;
                }
                let content = fs::read_to_string(&safe_file)?;
                let (fm, body) = parse_frontmatter(&content);
                let stem = safe_file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("msg")
                    .to_string();
                let (parsed_from, parsed_to) = parse_message_filename(&stem);
                let from = fm.scalars.get("from").cloned().unwrap_or(parsed_from);
                let to = fm.scalars.get("to").cloned().unwrap_or(parsed_to);
                if !from.is_empty() {
                    participants.insert(from.clone());
                }
                messages.push(MeetingMessageSummary {
                    id: stem,
                    from,
                    to,
                    file_rel: rel_string(project_root, &safe_file),
                    excerpt: make_excerpt(body, 200),
                });
            }
        }
    }

    let message_count = messages.len() as u32;
    Ok(MeetingRoomSnapshot {
        room_id,
        dir_rel,
        agenda,
        brief_title,
        brief_content,
        participants: participants.into_iter().collect(),
        views,
        messages,
        message_count,
        open_questions,
    })
}

fn read_optional_room_file(
    project_root: &ProjectRoot,
    path: &Path,
) -> Result<Option<String>, BoardError> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(None);
    }
    let safe = contain_existing_entry(project_root, path)?;
    if !safe.is_file() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(&safe)?))
}

fn extract_verdict_line(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', '>']).trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(idx) = lower.find("verdict:") {
            let val = trimmed[idx + "verdict:".len()..]
                .trim()
                .trim_matches('*')
                .trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_message_filename(stem: &str) -> (String, String) {
    // Pattern: `<seq>-<from>-to-<to>`
    let without_seq = stem
        .split_once('-')
        .filter(|(prefix, _)| prefix.chars().all(|c| c.is_ascii_digit()))
        .map(|(_, rest)| rest)
        .unwrap_or(stem);
    if let Some((from, to)) = without_seq.split_once("-to-") {
        return (from.to_string(), to.to_string());
    }
    (without_seq.to_string(), "all".to_string())
}

fn make_excerpt(body: &str, max_chars: usize) -> String {
    let collapsed: String = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(max_chars).collect();
    format!("{truncated}...")
}

fn collect_questions(text: &str, out: &mut Vec<String>) {
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*']).trim();
        if trimmed.ends_with('?') && trimmed.len() >= 8 && !out.contains(&trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_md(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn rejects_parent_traversal_in_config() {
        let tmp = TempDir::new().unwrap();
        let cfg = BoardConfig {
            root: tmp.path().to_path_buf(),
            board_rel: Some("../escape".into()),
            meetings_rel: None,
            roster_rel: None,
        };
        let err = load_snapshot_with_config(&cfg).unwrap_err();
        assert_eq!(err.code(), "invalid_path");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escaping_root() {
        let outer = TempDir::new().unwrap();
        let secret = outer.path().join("secret.md");
        write_md(&secret, "---\ncard_id: AB-999\nlane: Done\n---\n# Secret\n");

        let workspace = TempDir::new().unwrap();
        let board_dir = workspace.path().join("board");
        fs::create_dir_all(&board_dir).unwrap();
        std::os::unix::fs::symlink(&secret, board_dir.join("AB-999.md")).unwrap();

        let err = load_snapshot(workspace.path()).unwrap_err();
        assert_eq!(err.code(), "invalid_path");
    }

    #[test]
    fn parses_obsidian_and_generic_frontmatter_and_dependencies() {
        let tmp = TempDir::new().unwrap();
        write_md(
            &tmp.path().join("400_Agent Ops/Board/AB-10 Core API.md"),
            "---\ncard_id: AB-10\nlane: Done\nagent: Build Engineer\nkind: Task\nreview: Passed\nneeds_owner: false\nrework: 0\ntier: T2\nrepo: desktop\npr: https://github.com/org/repo/pull/10\nprogress: 300_Changelog/AB-10.md\nbudget_turns: 25\nheartbeat_lock: \"\"\n---\n\n# Core API\n\n## Done test\n\nRun `cargo test -p ti-core` and confirm 0 failures.\n\n## Log\n\n- 2026-12-10: Started implementation\n- 2026-12-11: All tests green\n",
        );
        write_md(
            &tmp.path().join("400_Agent Ops/Board/AB-11 Live UI.md"),
            "---\ncard_id: AB-11\nlane: In review\nagent: Build Engineer\nkind: Task\nreview: Changes requested\nneeds_decision: true\nrework: 2\ndepends_on:\n  - \"[[AB-10]]\"\n---\n\n# Live UI\n\n## Done test\n\nVitest and build pass.\n\n## Log\n\n- 2026-12-12: Waiting on layout signoff\n",
        );

        let snap = load_snapshot(tmp.path()).unwrap();
        assert_eq!(snap.board_dir.as_deref(), Some("400_Agent Ops/Board"));
        assert_eq!(snap.cards.len(), 2);

        let ab10 = snap.cards.iter().find(|c| c.card_id == "AB-10").unwrap();
        assert_eq!(ab10.lane, "Done");
        assert_eq!(ab10.budget_turns, Some(25));
        assert_eq!(
            ab10.pr.as_deref(),
            Some("https://github.com/org/repo/pull/10")
        );
        assert!(!ab10.needs_decision);
        assert_eq!(ab10.recent_log.len(), 2);

        let ab11 = snap.cards.iter().find(|c| c.card_id == "AB-11").unwrap();
        assert!(ab11.needs_decision);
        assert_eq!(ab11.depends_on, vec!["AB-10"]);
        assert_eq!(ab11.rework, 2);

        assert_eq!(snap.edges.len(), 1);
        assert_eq!(snap.edges[0].from, "AB-10");
        assert_eq!(snap.edges[0].to, "AB-11");

        assert_eq!(snap.decisions.len(), 1);
        assert_eq!(snap.decisions[0].card_id, "AB-11");
        assert_eq!(snap.decisions[0].source_key, "needs_decision");
    }

    #[test]
    fn pip_threshold_math_is_deterministic() {
        assert_eq!(evaluate_pip_status(0, 0.0, 0).0, PipStatus::Healthy);
        assert_eq!(evaluate_pip_status(5, 19.9, 0).0, PipStatus::Healthy);
        assert_eq!(evaluate_pip_status(5, 20.0, 0).0, PipStatus::Watch);
        assert_eq!(evaluate_pip_status(5, 0.0, 1).0, PipStatus::Watch);
        // Single card with 100% rework stays Watch because total_cards < 2.
        assert_eq!(evaluate_pip_status(1, 100.0, 1).0, PipStatus::Watch);
        // >= 2 cards and >= 40% rework -> PipRequired.
        assert_eq!(evaluate_pip_status(2, 40.0, 0).0, PipStatus::PipRequired);
        assert_eq!(evaluate_pip_status(2, 50.0, 0).0, PipStatus::PipRequired);
        // >= 2 cards and >= 2 changes requested -> PipRequired.
        assert_eq!(evaluate_pip_status(3, 0.0, 2).0, PipStatus::PipRequired);
    }

    #[test]
    fn aggregates_agent_scorecards_and_pip_status() {
        let tmp = TempDir::new().unwrap();
        write_md(
            &tmp.path().join("tasks/T-1.md"),
            "---\ncard_id: T-1\nlane: Done\nagent: Growth Lead\nreview: Passed\nrework: 0\n---\n# Launch\n",
        );
        write_md(
            &tmp.path().join("tasks/T-2.md"),
            "---\ncard_id: T-2\nlane: In progress\nagent: Growth Lead\nreview: Changes requested\nrework: 1\n---\n# Followup\n",
        );
        write_md(
            &tmp.path().join("tasks/T-3.md"),
            "---\ncard_id: T-3\nlane: Done\nagent: Auditor\nreview: Passed\nrework: 0\n---\n# Audit\n",
        );

        let snap = load_snapshot(tmp.path()).unwrap();
        assert_eq!(snap.board_dir.as_deref(), Some("tasks"));

        let growth = snap
            .agents
            .iter()
            .find(|a| a.agent == "Growth Lead")
            .unwrap();
        assert_eq!(growth.total_cards, 2);
        assert_eq!(growth.done_cards, 1);
        assert_eq!(growth.in_progress, 1);
        assert_eq!(growth.passed_first_try, 1);
        assert_eq!(growth.changes_requested_count, 1);
        assert_eq!(growth.total_rework, 1);
        assert_eq!(growth.rework_rate_pct, 50.0);
        assert_eq!(growth.pip_status, PipStatus::PipRequired);
        assert!(growth.pip_reason.is_some());

        let auditor = snap.agents.iter().find(|a| a.agent == "Auditor").unwrap();
        assert_eq!(auditor.pip_status, PipStatus::Healthy);
        assert_eq!(auditor.rework_rate_pct, 0.0);
        assert_eq!(auditor.pass_rate_pct, 100.0);
    }

    #[test]
    fn record_decision_updates_frontmatter_and_log_atomically() {
        let tmp = TempDir::new().unwrap();
        let card_path = tmp.path().join("board/AB-42 Pricing.md");
        write_md(
            &card_path,
            "---\ncard_id: AB-42\nlane: In review\nagent: Node Economist\nneeds_owner: true\nrework: 0\n---\n\n# Pricing\n\n## Log\n\n- 2026-12-10: Drafted sheet\n",
        );

        let snap = record_decision(tmp.path(), "AB-42", "Approve", "Ship option B").unwrap();
        assert!(snap.decisions.is_empty());

        let updated = fs::read_to_string(&card_path).unwrap();
        assert!(updated.contains("needs_owner: false"));
        assert!(updated.contains("Decision (Approve): Ship option B"));

        // Verify no leftover temp files in board directory.
        let leftover: Vec<_> = fs::read_dir(tmp.path().join("board"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftover.is_empty());
    }

    #[test]
    fn create_bounded_meeting_creates_room_and_enforces_participant_cap() {
        let tmp = TempDir::new().unwrap();
        let room = create_bounded_meeting(
            tmp.path(),
            "Q4 Pricing Review",
            &["Node Economist".into(), "Auditor".into()],
            "Verify unit economics and cite primary sheet.",
        )
        .unwrap();

        assert!(room.room_id.ends_with("q4-pricing-review"));
        assert_eq!(room.participants, vec!["Auditor", "Node Economist"]);
        assert!(room.agenda.as_deref().unwrap().contains("word_cap: 150"));
        assert!(tmp.path().join(&room.dir_rel).join("views").is_dir());
        assert!(tmp.path().join(&room.dir_rel).join("messages").is_dir());

        // Reject > 6 participants.
        let too_many: Vec<String> = (1..=7).map(|i| format!("Agent {i}")).collect();
        let err = create_bounded_meeting(tmp.path(), "Too big", &too_many, "Nope").unwrap_err();
        assert_eq!(err.code(), "invalid_input");
    }

    #[cfg(unix)]
    #[test]
    fn record_decision_refuses_symlink_inside_root() {
        let tmp = TempDir::new().unwrap();
        let real_target = tmp.path().join("notes/real-card.md");
        write_md(
            &real_target,
            "---\ncard_id: AB-77\nlane: In review\nagent: Auditor\nneeds_decision: true\n---\n# Real\n",
        );
        let board_dir = tmp.path().join("board");
        fs::create_dir_all(&board_dir).unwrap();
        std::os::unix::fs::symlink(&real_target, board_dir.join("AB-77.md")).unwrap();

        let err = record_decision(tmp.path(), "AB-77", "Approve", "Should fail").unwrap_err();
        assert_eq!(err.code(), "invalid_path");
        let unchanged = fs::read_to_string(&real_target).unwrap();
        assert!(unchanged.contains("needs_decision: true"));
    }

    #[test]
    fn rejects_non_http_pr_urls() {
        let tmp = TempDir::new().unwrap();
        write_md(
            &tmp.path().join("board/AB-1.md"),
            "---\ncard_id: AB-1\nlane: Done\npr: javascript:alert(1)\n---\n# JS\n",
        );
        write_md(
            &tmp.path().join("board/AB-2.md"),
            "---\ncard_id: AB-2\nlane: Done\npr: file:///etc/passwd\n---\n# File\n",
        );
        write_md(
            &tmp.path().join("board/AB-3.md"),
            "---\ncard_id: AB-3\nlane: Done\npr: https://github.com/org/repo/pull/3\n---\n# OK\n",
        );

        let snap = load_snapshot(tmp.path()).unwrap();
        let ab1 = snap.cards.iter().find(|c| c.card_id == "AB-1").unwrap();
        let ab2 = snap.cards.iter().find(|c| c.card_id == "AB-2").unwrap();
        let ab3 = snap.cards.iter().find(|c| c.card_id == "AB-3").unwrap();
        assert_eq!(ab1.pr, None);
        assert_eq!(ab2.pr, None);
        assert_eq!(
            ab3.pr.as_deref(),
            Some("https://github.com/org/repo/pull/3")
        );
    }

    #[test]
    fn apply_decision_preserves_bom_and_ignores_unclosed_frontmatter() {
        let with_bom = "\u{feff}---\ncard_id: AB-9\nneeds_decision: true\n---\n# BOM Card\n";
        let updated_bom = apply_decision_to_markdown(with_bom, "- 2026-12-13: Decision (Approve)");
        assert!(updated_bom.starts_with('\u{feff}'));
        assert!(updated_bom.contains("needs_decision: false"));

        let unclosed = "---\ncard_id: AB-9\nBody line\nneeds_decision: true\n";
        let updated_unclosed =
            apply_decision_to_markdown(unclosed, "- 2026-12-13: Decision (Approve)");
        // Unclosed fence must not rewrite body text.
        assert!(updated_unclosed.contains("needs_decision: true"));
        assert!(updated_unclosed.contains("## Log"));
    }

    #[test]
    fn create_bounded_meeting_escapes_yaml_quotes_and_creates_missing_explicit_dir() {
        let tmp = TempDir::new().unwrap();
        let cfg = BoardConfig {
            root: tmp.path().to_path_buf(),
            board_rel: None,
            meetings_rel: Some("custom/meetings".into()),
            roster_rel: None,
        };
        let room = create_bounded_meeting_with_config(
            &cfg,
            "Review \"Q4\" \\ Ops",
            &["Lead \"A\" \\ Ops".into()],
            "Check quotes.",
        )
        .unwrap();
        assert!(room.dir_rel.starts_with("custom/meetings/"));
        let agenda = room.agenda.unwrap();
        assert!(agenda.contains("topic: \"Review \\\"Q4\\\" \\\\ Ops\""));
        assert!(agenda.contains("  - \"Lead \\\"A\\\" \\\\ Ops\""));
    }

    #[test]
    fn pip_threshold_handles_non_finite_and_changes_requested_ge_one() {
        assert_eq!(evaluate_pip_status(2, f64::NAN, 0).0, PipStatus::Healthy);
        assert_eq!(
            evaluate_pip_status(2, f64::INFINITY, 0).0,
            PipStatus::Healthy
        );
        // total_cards == 1 with changes_requested_count == 2 -> Watch (not Healthy!).
        assert_eq!(evaluate_pip_status(1, 0.0, 2).0, PipStatus::Watch);
    }

    #[test]
    fn meeting_room_loads_generic_decision_brief_candidates() {
        let tmp = TempDir::new().unwrap();
        write_md(
            &tmp.path()
                .join("meetings/2026-12-31 owner-room/for-owner.md"),
            "# Release Brief\n\nShould we publish under Apache-2.0?\n",
        );
        write_md(
            &tmp.path().join("meetings/2026-12-30 lead-room/for-lead.md"),
            "Summary without heading.\n",
        );
        write_md(
            &tmp.path()
                .join("meetings/2026-12-29 human-room/for-human.md"),
            "# Human Priority\n",
        );
        write_md(
            &tmp.path()
                .join("meetings/2026-12-29 human-room/for-owner.md"),
            "# Owner Fallback\n",
        );

        let snap = load_snapshot(tmp.path()).unwrap();
        let owner_room = snap
            .meetings
            .iter()
            .find(|m| m.room_id == "2026-12-31 owner-room")
            .unwrap();
        assert_eq!(owner_room.brief_title.as_deref(), Some("Release Brief"));
        assert!(
            owner_room
                .open_questions
                .contains(&"Should we publish under Apache-2.0?".to_string())
        );

        let lead_room = snap
            .meetings
            .iter()
            .find(|m| m.room_id == "2026-12-30 lead-room")
            .unwrap();
        assert_eq!(lead_room.brief_title.as_deref(), Some("For lead"));

        let human_room = snap
            .meetings
            .iter()
            .find(|m| m.room_id == "2026-12-29 human-room")
            .unwrap();
        assert_eq!(human_room.brief_title.as_deref(), Some("Human Priority"));
    }
}
