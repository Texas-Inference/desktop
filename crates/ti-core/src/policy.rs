//! Tool call decisions (spec 6.8). Input: a `session/request_permission`
//! from the patched `ti-agent`. Output: Allow, Ask, or Deny with the reason
//! shown to the user, what a grant may cover, and the `_meta.ti` fields of
//! an Allow answer.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::Value;
use ti_pathguard::{Escape, ProjectRoot, Zone, contain, content_rule};

use crate::consent::{Decision, Subject};
use crate::shellcheck::{self, ShellContext, ShellOs, Verdict};

pub mod auto;

/// Extension and server names a user MCP server may not use.
pub const RESERVED_NAMES: [&str; 12] = [
    "developer",
    "analyze",
    "todo",
    "summon",
    "ti-files",
    "extensionmanager",
    "apps",
    "scheduler",
    "code_execution",
    "chatrecall",
    "summarize",
    "tom",
];

/// Extensions that are off in this app. Any of their tools is Deny.
pub const DISABLED: [&str; 7] = [
    "extensionmanager",
    "apps",
    "scheduler",
    "code_execution",
    "chatrecall",
    "summarize",
    "tom",
];

/// Keys whose values name paths, anywhere in `rawInput`.
pub const PATH_KEYS: [&str; 8] = [
    "path",
    "file_path",
    "filePath",
    "target",
    "source",
    "paths",
    "dir",
    "directory",
];

/// Spec 6.12: `^[a-z0-9][a-z0-9-]{0,31}$` and not reserved.
pub fn validate_server_name(name: &str) -> Result<(), &'static str> {
    let bytes = name.as_bytes();
    let shape_ok = !bytes.is_empty()
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !shape_ok {
        return Err(
            "Server names use lowercase letters, digits, and dashes, at most 32 characters.",
        );
    }
    if !ti_break!("policy-skip-reserved") && RESERVED_NAMES.contains(&name) {
        return Err("This name is reserved for a built-in tool.");
    }
    Ok(())
}

/// A permission request as policy sees it.
#[derive(Debug, Clone, Default)]
pub struct PermissionInput {
    pub tool_call_id: String,
    /// The ACP request's session (the root session for subagent requests).
    pub session_id: String,
    /// `_meta.goose.toolCall { toolName, extensionName }` (patch 0005).
    pub meta_tool: Option<(String, String)>,
    /// `_meta.goose.sessionId`: the session that asks (a subagent's own).
    pub asking_session: Option<String>,
    pub parent_session_id: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub raw_input: Value,
    pub locations: Vec<String>,
    /// The call's title. Never used for identity (spec 6.8).
    pub title: Option<String>,
}

/// A saved "always" grant for a user MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpGrant {
    /// The grant covers a tool that writes (so a call with no path asks).
    pub covers_writes: bool,
}

/// Everything else policy needs.
pub struct PolicyContext<'a> {
    pub root: &'a ProjectRoot,
    /// `app_data`, the agent root, the logs folder, and the install folder.
    pub protected: &'a [PathBuf],
    /// Canonical roots of every registered project (for `shellcheck`).
    pub projects: &'a [PathBuf],
    pub os: ShellOs,
    /// Windows "Allow agent commands and local MCP servers".
    pub windows_commands: bool,
    /// Enabled user MCP servers of this project.
    pub user_servers: &'a [String],
    /// Saved grants by `<server>__<tool>`.
    pub mcp_grants: &'a BTreeMap<String, McpGrant>,
    /// Tool identity from earlier `tool_call` notifications, by session and
    /// tool call id (the fallback of spec 6.8 step 2).
    pub known_tools: &'a HashMap<(String, String), (String, String)>,
    /// Program search folders for `shellcheck` (None: the OS default).
    pub shell_search: Option<Vec<PathBuf>>,
    /// The chat's auto mode switch (spec 6.8.1).
    pub auto_mode: bool,
    /// Another approval card of this chat is already waiting (a command
    /// then always asks in auto mode, spec 10.2 high risk).
    pub queued_card: bool,
    /// An escalation of this chat waits for the user: auto mode runs no
    /// further command until it is answered (audit m3).
    pub escalation_pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellProfile {
    ReadOnly,
    Approved,
}

impl ShellProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            ShellProfile::ReadOnly => "readonly",
            ShellProfile::Approved => "approved",
        }
    }
}

/// What policy decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecision {
    pub decision: Decision,
    pub reason: String,
    /// What a consent grant would cover. Only `settleable` Asks may be
    /// settled by a grant.
    pub subject: Subject,
    pub settleable: bool,
    /// Tool identity, `None` when unknown.
    pub tool: Option<(String, String)>,
    /// Canonical absolute targets of a `write` or `edit` (`_meta.ti.writeTargets`).
    pub write_targets: Option<Vec<PathBuf>>,
    pub shell_command: Option<String>,
    /// `readonly` when the command was auto-allowed.
    pub shell_profile: Option<ShellProfile>,
    pub git_key: Option<String>,
    /// Auto mode settled this call (it would be Ask without it).
    pub auto_mode: bool,
}

impl PolicyDecision {
    fn new(decision: Decision, reason: impl Into<String>, subject: Subject) -> Self {
        Self {
            decision,
            reason: reason.into(),
            subject,
            settleable: false,
            tool: None,
            write_targets: None,
            shell_command: None,
            shell_profile: None,
            git_key: None,
            auto_mode: false,
        }
    }

    fn allow(reason: impl Into<String>) -> Self {
        Self::new(Decision::Allow, reason, Subject::Other)
    }

    fn deny(reason: impl Into<String>) -> Self {
        Self::new(Decision::Deny, reason, Subject::Other)
    }

    fn ask(reason: impl Into<String>, subject: Subject) -> Self {
        let settleable = !matches!(subject, Subject::Other | Subject::SensitiveWrite { .. });
        Self {
            settleable,
            ..Self::new(Decision::Ask, reason, subject)
        }
    }

    /// The stricter of two path decisions (Deny beats Ask beats Allow).
    /// Combining two `Ask` decisions with distinct subjects never stays
    /// settleable, so a chat grant for path A cannot authorize path B or a
    /// `SensitiveWrite`.
    fn stricter(self, other: Self) -> Self {
        if other.decision > self.decision {
            return other;
        }
        if self.decision > other.decision {
            return self;
        }
        if self.decision == Decision::Ask
            && !ti_break!("policy-multipath-ask-collapse")
            && self.subject != other.subject
        {
            let reason = if matches!(other.subject, Subject::SensitiveWrite { .. }) {
                other.reason
            } else {
                self.reason
            };
            return PolicyDecision::ask(reason, Subject::Other);
        }
        self
    }
}

/// Every string under a path key anywhere in `value`.
pub fn extract_paths(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if PATH_KEYS.contains(&key.as_str()) {
                    collect_strings(item, out);
                } else {
                    extract_paths(item, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| extract_paths(item, out)),
        _ => {}
    }
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, out)),
        Value::Object(map) => map.values().for_each(|item| collect_strings(item, out)),
        _ => {}
    }
}

/// Every string not under a path key (the content of a write or edit).
fn content_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if !PATH_KEYS.contains(&key.as_str()) {
                    content_strings(item, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| content_strings(item, out)),
        Value::String(text) => out.push(text.clone()),
        _ => {}
    }
}

fn is_protected(abs: &Path, ctx: &PolicyContext<'_>) -> bool {
    let fold_all = matches!(ctx.os, ShellOs::Windows) || cfg!(target_os = "macos");
    let parts = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let text = c.as_os_str().to_string_lossy();
                if fold_all {
                    ti_pathguard::fold(&text)
                } else {
                    text.into_owned()
                }
            })
            .collect()
    };
    let target = parts(abs);
    ctx.protected.iter().any(|protected| {
        let canonical = dunce::canonicalize(protected).unwrap_or_else(|_| protected.clone());
        [protected.clone(), canonical].iter().any(|candidate| {
            let root = parts(candidate);
            target.len() >= root.len() && target.iter().zip(&root).all(|(a, b)| a == b)
        })
    })
}

/// Tool identity (spec 6.8 steps 1 to 3). The title is never parsed.
pub fn identify(
    input: &PermissionInput,
    known: &HashMap<(String, String), (String, String)>,
) -> Option<(String, String)> {
    if let Some(tool) = &input.meta_tool {
        return Some(tool.clone());
    }
    let session = input
        .asking_session
        .clone()
        .unwrap_or_else(|| input.session_id.clone());
    if let Some(tool) = known.get(&(session, input.tool_call_id.clone())) {
        return Some(tool.clone());
    }
    if ti_break!("policy-parse-title") {
        let title = input.title.clone()?;
        let name = title.split_whitespace().next()?.to_lowercase();
        return Some((name, "developer".into()));
    }
    None
}

/// Spec 6.8: the decision for one permission request.
pub fn decide(input: &PermissionInput, ctx: &PolicyContext<'_>) -> PolicyDecision {
    let Some((name, extension)) = identify(input, ctx.known_tools) else {
        return unknown();
    };
    let mut decision = decide_known(input, ctx, &name, &extension);
    decision.tool = Some((name, extension));
    if ctx.auto_mode && decision.decision == Decision::Ask {
        let mut paths = Vec::new();
        extract_paths(&input.raw_input, &mut paths);
        paths.extend(input.locations.iter().cloned());
        if let Some(settled) = auto::settle(&decision, ctx, input.working_dir.is_some(), &paths) {
            return settled;
        }
    }
    decision
}

fn unknown() -> PolicyDecision {
    if ti_break!("policy-unknown-allow") {
        return PolicyDecision::allow("Unknown tool");
    }
    PolicyDecision::ask("Unknown tool", Subject::Other)
}

fn decide_known(
    input: &PermissionInput,
    ctx: &PolicyContext<'_>,
    name: &str,
    extension: &str,
) -> PolicyDecision {
    // Disabled extensions, by tool prefix or by extension.
    let prefix = name.split_once("__").map(|(p, _)| p);
    if DISABLED.contains(&extension) || prefix.is_some_and(|p| DISABLED.contains(&p)) {
        return PolicyDecision::deny("Disabled in this app");
    }
    let mut paths = Vec::new();
    extract_paths(&input.raw_input, &mut paths);
    paths.extend(input.locations.iter().cloned());

    let is_user_server = |server: &str| {
        ctx.user_servers.iter().any(|s| s == server) && !RESERVED_NAMES.contains(&server)
    };
    let unprefixed_builtin = prefix.is_none() && !is_user_server(extension);

    // `read_image` network/invalid URL bans and `file://` absolute path checks
    // apply even when `working_dir` is None.
    if name == "read_image"
        && unprefixed_builtin
        && let Some(source) = input.raw_input.get("source").and_then(Value::as_str)
    {
        match image_source(source) {
            ImageSource::Remote => {
                return PolicyDecision::deny(
                    "Tools have no network. Download the image into the project first.",
                );
            }
            ImageSource::Invalid => return PolicyDecision::deny("Invalid file URL"),
            ImageSource::Path(path) => {
                if input.working_dir.is_none() {
                    if !Path::new(&path).is_absolute() {
                        return PolicyDecision::ask(
                            "The app could not tell which folder this path is relative to",
                            Subject::Other,
                        );
                    }
                    return decide_read(ctx, Path::new(""), &[path]);
                }
            }
        }
    }

    // Working folder (spec 6.8): it must be the project root.
    let base: PathBuf = match &input.working_dir {
        Some(dir) => {
            let resolved = dunce::canonicalize(dir).unwrap_or_else(|_| dir.clone());
            let is_root = ti_pathguard::contain_resolved(ctx.root, resolved)
                .is_ok_and(|c| c.rel.as_os_str().is_empty());
            if !is_root {
                return PolicyDecision::deny(
                    "The request's working folder is not the project folder",
                );
            }
            ctx.root.path().to_path_buf()
        }
        None => {
            // A command with no known folder could run anywhere (spec 6.8).
            if name == "shell" && !ti_break!("policy-shell-without-folder") {
                return PolicyDecision::ask(
                    "The app could not tell which folder this command runs in",
                    Subject::Other,
                );
            }
            if paths.iter().any(|p| !Path::new(p).is_absolute()) {
                return PolicyDecision::ask(
                    "The app could not tell which folder this path is relative to",
                    Subject::Other,
                );
            }
            // Only absolute paths remain, so the base is never used.
            PathBuf::new()
        }
    };

    match name {
        "write" | "edit" if unprefixed_builtin => decide_write(input, ctx, &base, &paths),
        "shell" if unprefixed_builtin => decide_shell(input, ctx, &base),
        "tree" | "analyze" if unprefixed_builtin => decide_read(ctx, &base, &paths),
        "read_image" if unprefixed_builtin => {
            let Some(source) = input.raw_input.get("source").and_then(Value::as_str) else {
                return PolicyDecision::ask(
                    "The app could not tell which image this reads",
                    Subject::Other,
                );
            };
            match image_source(source) {
                ImageSource::Remote => PolicyDecision::deny(
                    "Tools have no network. Download the image into the project first.",
                ),
                ImageSource::Invalid => PolicyDecision::deny("Invalid file URL"),
                ImageSource::Path(path) => decide_read(ctx, &base, &[path]),
            }
        }
        "load_skill" if unprefixed_builtin => {
            let valid = input
                .raw_input
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(valid_skill_name);
            if valid {
                PolicyDecision::allow("Patch 0009 confines the files it reads")
            } else {
                PolicyDecision::deny("Invalid skill path")
            }
        }
        "load" if unprefixed_builtin => {
            let empty = match &input.raw_input {
                Value::Null => true,
                Value::Object(map) => map.is_empty(),
                _ => false,
            };
            if empty || ti_break!("it-allow-source") {
                PolicyDecision::allow("Lists sources, which patch 0006 empties")
            } else {
                PolicyDecision::deny("Saved recipes and agents are off in this app")
            }
        }
        "delegate" if unprefixed_builtin => decide_delegate(&input.raw_input),
        "todo__todo_write" if extension == "todo" => PolicyDecision::allow("Updated the task list"),
        _ if extension == "ti-files" && prefix == Some("ti-files") => {
            decide_ti_files(ctx, &base, name, &paths, &input.raw_input)
        }
        _ if prefix.is_some_and(|p| p == extension && is_user_server(p)) => {
            decide_user_mcp(ctx, &base, extension, &name[extension.len() + 2..], &paths)
        }
        _ => unknown(),
    }
}

/// What `read_image`'s `source` names, parsed exactly as Goose's
/// `load_image_bytes` does: `url::Url::parse` (which trims leading and
/// trailing blanks and control characters), `http` and `https` download,
/// `file` URLs become paths, and anything else is a path.
#[derive(Debug, PartialEq, Eq)]
pub enum ImageSource {
    Remote,
    Invalid,
    Path(String),
}

pub fn image_source(source: &str) -> ImageSource {
    if ti_break!("policy-image-prefix-check") {
        let lower = source.to_ascii_lowercase();
        return if lower.starts_with("http:") || lower.starts_with("https:") {
            ImageSource::Remote
        } else {
            ImageSource::Path(source.to_string())
        };
    }
    match url::Url::parse(source) {
        Ok(url) => match url.scheme() {
            "http" | "https" => ImageSource::Remote,
            "file" => match url.to_file_path() {
                Ok(path) => ImageSource::Path(path.to_string_lossy().into_owned()),
                Err(()) => ImageSource::Invalid,
            },
            _ => ImageSource::Path(source.to_string()),
        },
        Err(_) => ImageSource::Path(source.to_string()),
    }
}

/// `^[a-z0-9][a-z0-9-]*(/[A-Za-z0-9._-]+)*$` with no `..`.
pub fn valid_skill_name(name: &str) -> bool {
    if name.contains("..") {
        return false;
    }
    let mut parts = name.split('/');
    let Some(first) = parts.next() else {
        return false;
    };
    let first_ok = first
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && first
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    first_ok
        && parts.all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

fn decide_delegate(raw: &Value) -> PolicyDecision {
    let Some(map) = raw.as_object() else {
        return PolicyDecision::deny("Only plain subagents are allowed");
    };
    let plain = if ti_break!("policy-delegate-source-only") {
        !map.contains_key("source")
    } else if ti_break!("it-allow-source") {
        map.contains_key("instructions")
            && map
                .keys()
                .all(|k| k == "instructions" || k == "context" || k == "source")
    } else if ti_break!("it-delegate-allow-extra-keys") {
        map.contains_key("instructions") && !map.contains_key("source")
    } else {
        map.contains_key("instructions")
            && map.keys().all(|k| k == "instructions" || k == "context")
    };
    if plain {
        PolicyDecision::allow("Subagent tool calls still come back for approval")
    } else {
        PolicyDecision::deny("Only plain subagents are allowed")
    }
}

fn decide_write(
    input: &PermissionInput,
    ctx: &PolicyContext<'_>,
    base: &Path,
    paths: &[String],
) -> PolicyDecision {
    if paths.is_empty() {
        if ti_break!("policy-zero-paths-contained") {
            return PolicyDecision::allow("Auto-approved: inside the project");
        }
        return PolicyDecision::ask(
            "The app could not tell which file this changes",
            Subject::Other,
        );
    }
    let mut contents = Vec::new();
    content_strings(&input.raw_input, &mut contents);
    let mut targets = Vec::new();
    let mut result: Option<PolicyDecision> = None;
    for path in paths {
        let one = match contain(ctx.root, base, path) {
            Err(Escape::Invalid(why)) => PolicyDecision::deny(format!("Invalid path: {why}")),
            Err(Escape::Outside { abs }) => {
                if !targets.contains(&abs) {
                    targets.push(abs.clone());
                }
                if is_protected(&abs, ctx) {
                    PolicyDecision::deny("The app's own data is off limits to the agent")
                } else if ti_break!("policy-outside-write-allow")
                    || ti_break!("it-outside-write-allow")
                {
                    PolicyDecision::allow("Auto-approved: inside the project")
                } else {
                    PolicyDecision::ask(
                        format!("Writes outside the project folder: {}", abs.display()),
                        Subject::OutsideWrite { path: abs },
                    )
                }
            }
            Ok(contained) => {
                if !targets.contains(&contained.abs) {
                    targets.push(contained.abs.clone());
                }
                let file_name = contained
                    .rel
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let by_content = contents
                    .iter()
                    .find_map(|text| content_rule(&file_name, text));
                let rel = contained.rel.display().to_string();
                if contained.zone == Zone::AppData {
                    PolicyDecision::deny("The app's own data is off limits to the agent")
                } else if contained.hard_linked {
                    PolicyDecision::deny("The file has more than one hard link")
                } else if (contained.zone == Zone::Sensitive || by_content.is_some())
                    && !ti_break!("it-no-sensitive")
                {
                    let rule = contained
                        .rule
                        .clone()
                        .or_else(|| by_content.map(str::to_string))
                        .unwrap_or_default();
                    PolicyDecision::ask(
                        format!("Changes a protected file: {rel} ({rule})"),
                        Subject::SensitiveWrite {
                            path: contained.abs.clone(),
                        },
                    )
                } else {
                    PolicyDecision::allow("Auto-approved: inside the project")
                }
            }
        };
        result = Some(match result {
            None => one,
            Some(prev) => prev.stricter(one),
        });
    }
    let mut decision = result.expect("at least one path");
    decision.write_targets = Some(targets);
    decision
}

fn decide_shell(input: &PermissionInput, ctx: &PolicyContext<'_>, base: &Path) -> PolicyDecision {
    if ctx.os == ShellOs::Windows && !ctx.windows_commands {
        return PolicyDecision::deny("Agent commands are off on Windows (Settings, Agent)");
    }
    let Some(command) = input.raw_input.get("command").and_then(Value::as_str) else {
        return PolicyDecision::ask("Runs a shell command", Subject::Other);
    };
    let fold = |text: &str| {
        if ctx.os == ShellOs::Windows || cfg!(target_os = "macos") {
            ti_pathguard::fold(text)
        } else {
            text.to_string()
        }
    };
    let folded = fold(command);
    if ctx
        .protected
        .iter()
        .any(|p| folded.contains(&fold(&p.to_string_lossy())))
    {
        let mut decision = PolicyDecision::deny("The app's own data is off limits to the agent");
        decision.shell_command = Some(command.to_string());
        return decision;
    }
    let base = if base.as_os_str().is_empty() {
        ctx.root.path()
    } else {
        base
    };
    let mut shell_ctx = ShellContext::new(ctx.root, base, ctx.projects);
    shell_ctx.os = ctx.os;
    if let Some(search) = &ctx.shell_search {
        shell_ctx.search = search.clone();
    }
    let names_secret = shell_words::split(command)
        .map(|tokens| {
            tokens.iter().skip(1).any(|t| {
                let value = t.split_once('=').map(|(_, v)| v).unwrap_or(t);
                crate::store::snapshots::is_secret_name(Path::new(value))
            })
        })
        .unwrap_or(true);
    let verdict = if names_secret {
        Verdict::Ask {
            reason: "Names a file that may hold secrets".into(),
            git_key: None,
        }
    } else {
        shellcheck::check(command, &shell_ctx)
    };
    let mut decision = match verdict {
        Verdict::ReadOnly { .. } => {
            let mut d = PolicyDecision::allow("Auto-approved: read-only command");
            d.shell_profile = Some(ShellProfile::ReadOnly);
            d
        }
        Verdict::Ask { .. } if ti_break!("it-shell-allow") => {
            let mut d = PolicyDecision::allow("Auto-approved: read-only command");
            d.shell_profile = Some(ShellProfile::Approved);
            d
        }
        Verdict::Ask { git_key, .. } => {
            let mut d = PolicyDecision::ask(
                match &git_key {
                    Some(key) => format!(
                        "Runs a shell command (this repository's git config can run programs: {key})"
                    ),
                    None => "Runs a shell command".to_string(),
                },
                Subject::Shell {
                    command: command.to_string(),
                },
            );
            d.git_key = git_key;
            d
        }
    };
    decision.shell_command = Some(command.to_string());
    decision
}

fn decide_read(ctx: &PolicyContext<'_>, base: &Path, paths: &[String]) -> PolicyDecision {
    if base.as_os_str().is_empty() && paths.is_empty() {
        return PolicyDecision::ask(
            "The app could not tell which folder this tool targets",
            Subject::Other,
        );
    }
    let mut result = PolicyDecision::allow("Read inside the project");
    for path in paths {
        let one = match contain(ctx.root, base, path) {
            Err(Escape::Invalid(why)) => PolicyDecision::deny(format!("Invalid path: {why}")),
            Err(Escape::Outside { .. }) if ti_break!("it-analyze-allow") => {
                PolicyDecision::allow("Read inside the project")
            }
            Err(Escape::Outside { abs }) => {
                if is_protected(&abs, ctx) {
                    PolicyDecision::deny("The app's own data is off limits to the agent")
                } else {
                    PolicyDecision::ask(
                        "Reads outside the project folder",
                        Subject::OutsideRead { path: abs },
                    )
                }
            }
            Ok(c) if c.zone == Zone::AppData => {
                PolicyDecision::deny("The app's own data is off limits to the agent")
            }
            Ok(c) if c.hard_linked => PolicyDecision::deny("The file has more than one hard link"),
            Ok(c) if crate::store::snapshots::is_secret_name(&c.abs) => {
                PolicyDecision::ask("Reads a file that may hold secrets", Subject::Other)
            }
            Ok(_) => PolicyDecision::allow("Read inside the project"),
        };
        result = result.stricter(one);
    }
    result
}

/// The argument schema of the app's report tools (spec 9.4, audit M4):
/// only the listed keys, with size caps. `None` when the call fits.
pub fn report_tool_problem(tool: &str, raw: &Value) -> Option<&'static str> {
    let Some(map) = raw.as_object() else {
        return Some("The arguments are not an object");
    };
    let text_ok = |key: &str, cap: usize, required: bool| match map.get(key) {
        None => !required,
        Some(Value::String(s)) => s.chars().count() <= cap && (!required || !s.trim().is_empty()),
        Some(_) => false,
    };
    let list_ok = |key: &str, count: usize, cap: usize| match map.get(key) {
        None => true,
        Some(Value::Array(items)) => {
            items.len() <= count
                && items
                    .iter()
                    .all(|i| i.as_str().is_some_and(|s| s.chars().count() <= cap))
        }
        Some(_) => false,
    };
    match tool {
        "note_recovery" => {
            let allowed = map.keys().all(|k| k == "summary" || k == "text");
            let one = map.contains_key("summary") ^ map.contains_key("text");
            let fits = text_ok("summary", 300, false) && text_ok("text", 300, false);
            (!(allowed && one && fits)).then_some("The recovery note does not fit its schema")
        }
        "escalate" => {
            const KEYS: [&str; 8] = [
                "title",
                "failed",
                "command",
                "exitCode",
                "lines",
                "test",
                "tried",
                "recommendation",
            ];
            let allowed = map.keys().all(|k| KEYS.contains(&k.as_str()));
            let exit_ok = map.get("exitCode").is_none_or(|v| v.as_i64().is_some());
            let fits = text_ok("title", 120, true)
                && text_ok("failed", 300, true)
                && text_ok("recommendation", 400, true)
                && text_ok("command", 2000, false)
                && text_ok("test", 300, false)
                && list_ok("lines", 20, 300)
                && list_ok("tried", 5, 200)
                && map.contains_key("tried");
            (!(allowed && exit_ok && fits)).then_some("The escalation does not fit its schema")
        }
        _ => None,
    }
}

fn decide_ti_files(
    ctx: &PolicyContext<'_>,
    base: &Path,
    name: &str,
    paths: &[String],
    raw: &Value,
) -> PolicyDecision {
    let tool = &name["ti-files__".len()..];
    // The app's own failure tools (spec 9.4): they touch no file, and only
    // their schema is accepted.
    if matches!(tool, "note_recovery" | "escalate") {
        return match report_tool_problem(tool, raw) {
            None => PolicyDecision::allow("The app's own report tool"),
            Some(why) => PolicyDecision::ask(why, Subject::Other),
        };
    }
    let reads = matches!(tool, "read_file" | "list_files" | "search_files");
    if !reads && tool != "make_dir" {
        return unknown();
    }
    if tool == "make_dir" && paths.is_empty() {
        return PolicyDecision::ask(
            "The app could not tell which folder this creates",
            Subject::Other,
        );
    }
    if reads && base.as_os_str().is_empty() && paths.is_empty() {
        return PolicyDecision::ask(
            "The app could not tell which folder this tool targets",
            Subject::Other,
        );
    }
    let mut result = PolicyDecision::allow("Inside the project");
    for path in paths {
        let one = match contain(ctx.root, base, path) {
            Err(_) => PolicyDecision::deny("Outside the project folder"),
            Ok(c) if c.zone == Zone::AppData => {
                PolicyDecision::deny("The app's own data is off limits to the agent")
            }
            Ok(c) if reads && c.hard_linked => {
                PolicyDecision::deny("The file has more than one hard link")
            }
            Ok(c) if reads && crate::store::snapshots::is_secret_name(&c.abs) => {
                PolicyDecision::ask("Reads a file that may hold secrets", Subject::Other)
            }
            Ok(c) if c.zone == Zone::Sensitive && !reads => PolicyDecision::ask(
                "Creates a protected folder",
                Subject::SensitiveWrite { path: c.abs },
            ),
            Ok(_) => PolicyDecision::allow("Inside the project"),
        };
        result = result.stricter(one);
    }
    result
}

fn decide_user_mcp(
    ctx: &PolicyContext<'_>,
    base: &Path,
    server: &str,
    tool: &str,
    paths: &[String],
) -> PolicyDecision {
    let subject = Subject::McpTool {
        server: server.to_string(),
        tool: tool.to_string(),
    };
    let mut all_normal = true;
    for path in paths {
        match contain(ctx.root, base, path) {
            Err(Escape::Invalid(why)) => {
                return PolicyDecision::deny(format!("Invalid path: {why}"));
            }
            Err(Escape::Outside { abs }) => {
                if is_protected(&abs, ctx) {
                    return PolicyDecision::deny("The app's own data is off limits to the agent");
                }
                all_normal = false;
            }
            Ok(c) if c.zone == Zone::AppData => {
                return PolicyDecision::deny("The app's own data is off limits to the agent");
            }
            Ok(c) => all_normal &= c.zone == Zone::Normal,
        }
    }
    let reason = format!("Calls tool `{tool}` on local server `{server}`");
    match ctx.mcp_grants.get(&format!("{server}__{tool}")) {
        None => {
            let mut d = PolicyDecision::ask(reason, subject);
            // A chat grant settles it only when every path is Normal.
            d.settleable = all_normal;
            d
        }
        Some(grant) => {
            let pathless_write = grant.covers_writes && paths.is_empty();
            if all_normal && !pathless_write {
                PolicyDecision::allow(reason)
            } else {
                let mut d = PolicyDecision::ask(reason, subject);
                // A saved grant never settles this Ask.
                d.settleable = false;
                d
            }
        }
    }
}

#[cfg(test)]
mod tests;
