//! The `ti-files` tools (spec 6.12, 9.4): `read_file`, `list_files`,
//! `search_files`, `make_dir`, `note_recovery`, and `escalate`.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use ti_pathguard::{Contained, Escape, ProjectRoot, Zone};

/// `read_file` returns at most this much text.
pub const READ_CAP: usize = 1024 * 1024;
/// `search_files` returns at most this many matches.
pub const MATCH_CAP: usize = 200;
/// `list_files` returns at most this many entries.
pub const LIST_CAP: usize = 2000;
/// What `escalate` tells the agent (spec 9.4).
pub const ESCALATE_REPLY: &str =
    "Shown to the user. Wait for the answer before changing anything the decision touches.";
pub const RECOVERY_REPLY: &str = "Recorded. The user sees it in the chat.";

#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    UnknownTool,
    Refused(String),
    Bad(String),
    Io(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::UnknownTool => write!(f, "unknown tool"),
            ToolError::Refused(why) => write!(f, "Refused: {why}"),
            ToolError::Bad(why) => write!(f, "Invalid arguments: {why}"),
            ToolError::Io(why) => write!(f, "{why}"),
        }
    }
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

/// The tool list (names are prefixed `ti-files__` by Goose).
pub fn list() -> Value {
    json!([
        {
            "name": "read_file",
            "description": "Read a text file inside the project (up to 1 MB). offset and limit count lines.",
            "inputSchema": schema(json!({
                "path": { "type": "string" },
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1 }
            }), &["path"])
        },
        {
            "name": "list_files",
            "description": "List files and folders inside the project. Respects .gitignore.",
            "inputSchema": schema(json!({
                "path": { "type": "string" },
                "depth": { "type": "integer", "minimum": 1, "maximum": 20 }
            }), &[])
        },
        {
            "name": "search_files",
            "description": "Search file contents inside the project with a regular expression (at most 200 matches).",
            "inputSchema": schema(json!({
                "pattern": { "type": "string" },
                "path": { "type": "string" },
                "glob": { "type": "string" }
            }), &["pattern"])
        },
        {
            "name": "make_dir",
            "description": "Create a folder (and its parents) inside the project.",
            "inputSchema": schema(json!({ "path": { "type": "string" } }), &["path"])
        },
        {
            "name": "note_recovery",
            "description": "After a fix works, report it in one line that starts with `Fixed:`. The user sees it in the chat.",
            "inputSchema": schema(json!({ "summary": { "type": "string" } }), &["summary"])
        },
        {
            "name": "escalate",
            "description": "Ask the user to decide when a fix would change a decision they set, needs an action that always asks, or 3 attempts failed. Then stop changing anything the decision touches.",
            "inputSchema": schema(json!({
                "title": { "type": "string" },
                "failed": { "type": "string" },
                "command": { "type": "string" },
                "exitCode": { "type": "integer" },
                "lines": { "type": "array", "items": { "type": "string" } },
                "test": { "type": "string" },
                "tried": { "type": "array", "items": { "type": "string" } },
                "recommendation": { "type": "string" }
            }), &["title", "failed", "tried", "recommendation"])
        }
    ])
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// Contains a path, refusing AppData and anything outside the root.
pub fn contained(root: &ProjectRoot, path: &str) -> Result<Contained, ToolError> {
    let path = if path.is_empty() { "." } else { path };
    match ti_pathguard::contain(root, root.path(), path) {
        Ok(c) if c.zone == Zone::AppData => Err(ToolError::Refused(
            "the app's own data is off limits".into(),
        )),
        Ok(c) => Ok(c),
        Err(Escape::Outside { .. }) => Err(ToolError::Refused("outside the project folder".into())),
        Err(Escape::Invalid(why)) => Err(ToolError::Refused(format!("invalid path: {why}"))),
    }
}

/// Opens a regular file without following a link at the last component.
fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK: a FIFO or device never blocks the open (audit m1).
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a reparse point opens as itself.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    // A hard link may share its content with a file outside the project
    // (audit m2), the same rule as writes.
    if ti_pathguard::identity::facts(path).is_ok_and(|f| f.links > 1) {
        return Err(std::io::Error::other(
            "the file has more than one hard link",
        ));
    }
    Ok(file)
}

fn read_file(root: &ProjectRoot, args: &Value) -> Result<String, ToolError> {
    let path = text_arg(args, "path").ok_or_else(|| ToolError::Bad("path is required".into()))?;
    let c = contained(root, path)?;
    let file = open_nofollow(&c.abs).map_err(|e| ToolError::Io(format!("{path}: {e}")))?;
    let mut bytes = Vec::new();
    file.take(READ_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ToolError::Io(e.to_string()))?;
    let truncated = bytes.len() > READ_CAP;
    bytes.truncate(READ_CAP);
    let text = String::from_utf8_lossy(&bytes);
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let mut out: String = match (offset, limit) {
        (0, None) => text.into_owned(),
        _ => text
            .lines()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if truncated {
        out.push_str("\n[truncated at 1 MB]");
    }
    Ok(out)
}

fn skipped(rel: &Path) -> bool {
    rel.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case(".texas-inference") || name == ".git"
    })
}

fn walker(root: &ProjectRoot, dir: &Path, depth: Option<usize>) -> ignore::Walk {
    let mut builder = ignore::WalkBuilder::new(dir);
    builder
        .hidden(false)
        .follow_links(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .parents(true)
        .max_depth(depth);
    let root_path = root.path().to_path_buf();
    builder.filter_entry(move |entry| {
        let rel = entry
            .path()
            .strip_prefix(&root_path)
            .unwrap_or(entry.path());
        !skipped(rel)
    });
    builder.build()
}

fn rel_text(root: &ProjectRoot, path: &Path) -> String {
    path.strip_prefix(root.path())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn list_files(root: &ProjectRoot, args: &Value) -> Result<String, ToolError> {
    let c = contained(root, text_arg(args, "path").unwrap_or("."))?;
    if !c.is_dir {
        return Err(ToolError::Bad("path is not a folder".into()));
    }
    let depth = args
        .get("depth")
        .and_then(Value::as_u64)
        .map(|d| d.clamp(1, 20) as usize)
        .unwrap_or(3);
    let mut lines = Vec::new();
    for entry in walker(root, &c.abs, Some(depth)).flatten() {
        if entry.path() == c.abs {
            continue;
        }
        let mut rel = rel_text(root, entry.path());
        if entry.file_type().is_some_and(|t| t.is_dir()) {
            rel.push('/');
        }
        lines.push(rel);
        if lines.len() >= LIST_CAP {
            lines.push(format!("[stopped at {LIST_CAP} entries]"));
            break;
        }
    }
    lines.sort();
    Ok(lines.join("\n"))
}

fn search_files(root: &ProjectRoot, args: &Value) -> Result<String, ToolError> {
    let pattern =
        text_arg(args, "pattern").ok_or_else(|| ToolError::Bad("pattern is required".into()))?;
    let regex = regex::RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| ToolError::Bad(format!("pattern: {e}")))?;
    let c = contained(root, text_arg(args, "path").unwrap_or("."))?;
    let glob = match text_arg(args, "glob") {
        Some(glob) => Some(
            ignore::overrides::OverrideBuilder::new(&c.abs)
                .add(glob)
                .and_then(|b| b.build())
                .map_err(|e| ToolError::Bad(format!("glob: {e}")))?,
        ),
        None => None,
    };
    let mut matches = Vec::new();
    'files: for entry in walker(root, &c.abs, None).flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if let Some(glob) = &glob
            && !glob.matched(entry.path(), false).is_whitelist()
        {
            continue;
        }
        let Ok(file) = open_nofollow(entry.path()) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(READ_CAP as u64).read_to_end(&mut bytes).is_err() || bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (n, line) in text.lines().enumerate() {
            if regex.is_match(line) {
                let line: String = line.chars().take(300).collect();
                matches.push(format!(
                    "{}:{}:{}",
                    rel_text(root, entry.path()),
                    n + 1,
                    line
                ));
                if matches.len() >= MATCH_CAP {
                    matches.push(format!("[stopped at {MATCH_CAP} matches]"));
                    break 'files;
                }
            }
        }
    }
    if matches.is_empty() {
        return Ok("No matches.".into());
    }
    Ok(matches.join("\n"))
}

fn make_dir(root: &ProjectRoot, args: &Value) -> Result<String, ToolError> {
    let path = text_arg(args, "path").ok_or_else(|| ToolError::Bad("path is required".into()))?;
    let c = contained(root, path)?;
    // Walk from the root, refusing any existing link, creating the rest.
    let mut current: PathBuf = root.path().to_path_buf();
    for component in c.rel.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(ToolError::Refused(format!(
                    "{} is a link",
                    rel_text(root, &current)
                )));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(ToolError::Bad(format!(
                    "{} is a file",
                    rel_text(root, &current)
                )));
            }
            Err(_) => std::fs::create_dir(&current)
                .map_err(|e| ToolError::Io(format!("{}: {e}", rel_text(root, &current))))?,
        }
    }
    // The result must still be inside the project.
    contained(root, &c.abs.to_string_lossy())?;
    Ok(format!("Created folder {}/", rel_text(root, &c.abs)))
}

/// Runs one tool.
pub fn call(root: &ProjectRoot, name: &str, args: &Value) -> Result<String, ToolError> {
    match name {
        "read_file" => read_file(root, args),
        "list_files" => list_files(root, args),
        "search_files" => search_files(root, args),
        "make_dir" => make_dir(root, args),
        "note_recovery" => {
            let summary = text_arg(args, "summary")
                .or_else(|| text_arg(args, "text"))
                .unwrap_or("")
                .trim();
            if summary.is_empty() {
                return Err(ToolError::Bad("summary is required".into()));
            }
            Ok(RECOVERY_REPLY.into())
        }
        "escalate" => {
            for key in ["title", "failed", "recommendation"] {
                if text_arg(args, key).is_none_or(|v| v.trim().is_empty()) {
                    return Err(ToolError::Bad(format!("{key} is required")));
                }
            }
            Ok(ESCALATE_REPLY.into())
        }
        _ => Err(ToolError::UnknownTool),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> (tempfile::TempDir, ProjectRoot) {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join(".texas-inference/chats")).unwrap();
        std::fs::create_dir_all(proj.join("docs")).unwrap();
        std::fs::write(proj.join("docs/plan.md"), "# Plan\nline two\nline three\n").unwrap();
        std::fs::write(
            proj.join(".texas-inference/chats/x.jsonl"),
            "secret history",
        )
        .unwrap();
        std::fs::write(proj.join(".gitignore"), "dist/\n").unwrap();
        std::fs::create_dir_all(proj.join("dist")).unwrap();
        std::fs::write(proj.join("dist/bundle.js"), "line two").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "outside").unwrap();
        let root = ProjectRoot::open(&proj).unwrap();
        (dir, root)
    }

    #[test]
    fn read_list_search_and_refusals() {
        let (dir, root) = root();
        assert!(
            call(&root, "read_file", &json!({"path": "docs/plan.md"}))
                .unwrap()
                .starts_with("# Plan")
        );
        assert_eq!(
            call(
                &root,
                "read_file",
                &json!({"path": "docs/plan.md", "offset": 1, "limit": 1})
            )
            .unwrap(),
            "line two"
        );
        for bad in [
            ".texas-inference/chats/x.jsonl",
            "../outside.txt",
            dir.path().join("outside.txt").to_str().unwrap(),
        ] {
            assert!(
                matches!(
                    call(&root, "read_file", &json!({"path": bad})),
                    Err(ToolError::Refused(_))
                ),
                "{bad}"
            );
        }
        let listed = call(&root, "list_files", &json!({})).unwrap();
        assert!(listed.contains("docs/plan.md"));
        assert!(!listed.contains(".texas-inference"));
        assert!(!listed.contains("dist/bundle.js"), "gitignored");
        let found = call(&root, "search_files", &json!({"pattern": "line t"})).unwrap();
        assert!(found.contains("docs/plan.md:2:line two"));
        assert!(!found.contains("dist/"));
        assert!(!found.contains("secret"));
        let globbed = call(
            &root,
            "search_files",
            &json!({"pattern": "line", "glob": "*.txt"}),
        )
        .unwrap();
        assert_eq!(globbed, "No matches.");
        assert!(matches!(
            call(&root, "list_files", &json!({"path": ".texas-inference"})),
            Err(ToolError::Refused(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn fifos_and_hard_links_are_refused() {
        let (dir, root) = root();
        let fifo = root.path().join("pipe.md");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(
            call(&root, "read_file", &json!({"path": "pipe.md"})).is_err(),
            "no hang, refused"
        );
        std::fs::hard_link(
            dir.path().join("outside.txt"),
            root.path().join("shared.md"),
        )
        .unwrap();
        assert!(call(&root, "read_file", &json!({"path": "shared.md"})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused() {
        let (dir, root) = root();
        std::os::unix::fs::symlink(dir.path(), root.path().join("out")).unwrap();
        assert!(matches!(
            call(&root, "make_dir", &json!({"path": "out/x"})),
            Err(ToolError::Refused(_))
        ));
        assert!(!dir.path().join("x").exists());
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.path().join("o.txt"))
            .unwrap();
        assert!(matches!(
            call(&root, "read_file", &json!({"path": "o.txt"})),
            Err(ToolError::Refused(_))
        ));
    }

    #[test]
    fn make_dir_recovery_and_escalate() {
        let (_dir, root) = root();
        assert_eq!(
            call(&root, "make_dir", &json!({"path": "docs/a/b"})).unwrap(),
            "Created folder docs/a/b/"
        );
        assert!(root.path().join("docs/a/b").is_dir());
        assert!(matches!(
            call(&root, "make_dir", &json!({"path": ".texas-inference/z"})),
            Err(ToolError::Refused(_))
        ));
        assert_eq!(
            call(&root, "note_recovery", &json!({"summary": "Fixed: x"})).unwrap(),
            RECOVERY_REPLY
        );
        assert!(call(&root, "note_recovery", &json!({})).is_err());
        let escalate = json!({"title": "Raise the budget?", "failed": "bundle 31 kB over", "tried": ["a"], "recommendation": "raise to 220 kB"});
        assert_eq!(call(&root, "escalate", &escalate).unwrap(), ESCALATE_REPLY);
        assert!(call(&root, "escalate", &json!({"title": "x"})).is_err());
        assert_eq!(call(&root, "nope", &json!({})), Err(ToolError::UnknownTool));
    }

    #[test]
    fn tool_names() {
        let names: Vec<String> = list()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "read_file",
                "list_files",
                "search_files",
                "make_dir",
                "note_recovery",
                "escalate"
            ]
        );
    }
}
