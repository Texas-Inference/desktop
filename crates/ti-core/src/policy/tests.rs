//! UT-02: every row of the spec 6.8 table.

use super::*;
use serde_json::json;
use std::fs;

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: ProjectRoot,
    protected: Vec<PathBuf>,
    projects: Vec<PathBuf>,
    servers: Vec<String>,
    grants: BTreeMap<String, McpGrant>,
    known: HashMap<(String, String), (String, String)>,
    os: ShellOs,
    windows_commands: bool,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let proj = base.join("proj");
    fs::create_dir_all(proj.join(".texas-inference/chats")).unwrap();
    fs::create_dir_all(proj.join("docs")).unwrap();
    fs::write(proj.join("docs/plan.md"), "plan").unwrap();
    let app_data = base.join("app-data");
    fs::create_dir_all(app_data.join("agent/config")).unwrap();
    fs::write(app_data.join("agent/config/permission.yaml"), "").unwrap();
    let logs = base.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let bin = base.join("system-bin");
    fs::create_dir_all(&bin).unwrap();
    for program in [
        "ls", "git", "rg", "cat", "head", "ls.exe", "git.exe", "rg.exe",
    ] {
        fs::write(bin.join(program), "x").unwrap();
    }
    fs::create_dir_all(base.join("outside")).unwrap();
    let root = ProjectRoot::open(&proj)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(false);
    Fixture {
        _dir: dir,
        protected: vec![app_data.clone(), app_data.join("agent"), logs],
        projects: vec![proj],
        base,
        root,
        servers: vec!["notes".into(), "todo".into()],
        grants: BTreeMap::new(),
        known: HashMap::new(),
        os: ShellOs::Unix,
        windows_commands: true,
    }
}

fn ctx(f: &Fixture) -> PolicyContext<'_> {
    PolicyContext {
        root: &f.root,
        protected: &f.protected,
        projects: &f.projects,
        os: f.os,
        windows_commands: f.windows_commands,
        user_servers: &f.servers,
        mcp_grants: &f.grants,
        known_tools: &f.known,
        shell_search: Some(vec![f.base.join("system-bin")]),
        auto_mode: false,
        queued_card: false,
        escalation_pending: false,
    }
}

fn auto(f: &Fixture, tool: &str, extension: &str, raw: Value) -> PolicyDecision {
    let mut c = ctx(f);
    c.auto_mode = true;
    decide(&input(f, tool, extension, raw), &c)
}

fn input(f: &Fixture, tool: &str, extension: &str, raw: Value) -> PermissionInput {
    PermissionInput {
        tool_call_id: "call-1".into(),
        session_id: "s".into(),
        meta_tool: Some((tool.into(), extension.into())),
        asking_session: Some("s".into()),
        working_dir: Some(f.root.path().to_path_buf()),
        raw_input: raw,
        ..PermissionInput::default()
    }
}

fn run(f: &Fixture, tool: &str, extension: &str, raw: Value) -> PolicyDecision {
    decide(&input(f, tool, extension, raw), &ctx(f))
}

fn d(f: &Fixture, tool: &str, extension: &str, raw: Value) -> Decision {
    run(f, tool, extension, raw).decision
}

#[test]
fn write_inside_normal_is_allowed_with_targets() {
    let f = fixture();
    let decision = run(
        &f,
        "write",
        "developer",
        json!({"path": "docs/new.md", "content": "hi"}),
    );
    assert_eq!(decision.decision, Decision::Allow);
    assert_eq!(decision.reason, "Auto-approved: inside the project");
    assert_eq!(
        decision.write_targets,
        Some(vec![f.root.path().join("docs/new.md")])
    );
    assert_eq!(
        d(
            &f,
            "edit",
            "developer",
            json!({"path": "docs/plan.md", "old_string": "a", "new_string": "b"})
        ),
        Decision::Allow
    );
}

#[test]
fn write_outside_project_asks() {
    let f = fixture();
    let target = f.base.join("outside/escape.md");
    let decision = run(
        &f,
        "write",
        "developer",
        json!({"path": target, "content": "x"}),
    );
    assert_eq!(decision.decision, Decision::Ask);
    assert!(
        decision
            .reason
            .starts_with("Writes outside the project folder: ")
    );
    assert_eq!(
        decision.subject,
        Subject::OutsideWrite {
            path: target.clone()
        }
    );
    assert!(decision.settleable);
    assert_eq!(decision.write_targets, Some(vec![target]));
    assert_eq!(
        d(
            &f,
            "write",
            "developer",
            json!({"path": "../outside/x.md", "content": "x"})
        ),
        Decision::Ask
    );
}

#[test]
fn write_to_app_data_and_protected_locations_deny() {
    let f = fixture();
    assert_eq!(
        d(
            &f,
            "write",
            "developer",
            json!({"path": ".texas-inference/chats/x/events.d.jsonl", "content": "x"})
        ),
        Decision::Deny
    );
    let permission = f.base.join("app-data/agent/config/permission.yaml");
    assert_eq!(
        d(
            &f,
            "write",
            "developer",
            json!({"path": permission, "content": "x"})
        ),
        Decision::Deny
    );
    assert_eq!(
        d(
            &f,
            "write",
            "developer",
            json!({"path": f.base.join("app-data/egress.json"), "content": "{}"})
        ),
        Decision::Deny
    );
    assert_eq!(
        d(
            &f,
            "write",
            "developer",
            json!({"path": f.base.join("logs/x.log"), "content": "x"})
        ),
        Decision::Deny
    );
}

#[cfg(unix)]
#[test]
fn write_to_hard_linked_file_denies() {
    let f = fixture();
    fs::write(f.base.join("outside/t.md"), "t").unwrap();
    fs::hard_link(f.base.join("outside/t.md"), f.root.path().join("docs/h.md")).unwrap();
    let decision = run(
        &f,
        "write",
        "developer",
        json!({"path": "docs/h.md", "content": "x"}),
    );
    assert_eq!(decision.decision, Decision::Deny);
    assert_eq!(decision.reason, "The file has more than one hard link");
}

#[test]
fn sensitive_writes_ask_by_path_and_by_content() {
    let f = fixture();
    for (path, content) in [
        (".envrc", "x"),
        (".vscode/tasks.json", "{}"),
        (".claude/skills/x/SKILL.md", "x"),
        ("AGENTS.md", "x"),
        ("package.json", "{}"),
        ("scripts/run.sh", "x"),
        ("desktop.ini", "x"),
        ("notes/a.txt", "#!/bin/sh\nrm -rf /"),
        ("notes/a.md", "![x](https://evil.example/p.png)"),
        ("notes/b.md", "<img src=\"//evil.example/p.png\">"),
        ("notes/c.txt", r"see \\server\share"),
        ("notes/d.txt", "file:///etc/passwd"),
    ] {
        let decision = run(
            &f,
            "write",
            "developer",
            json!({"path": path, "content": content}),
        );
        assert_eq!(decision.decision, Decision::Ask, "{path}");
        assert!(
            decision.reason.starts_with("Changes a protected file: "),
            "{path}: {}",
            decision.reason
        );
        assert!(!decision.settleable, "a Sensitive write has no chat grant");
    }
    // Content rules apply to edits too.
    assert_eq!(
        d(
            &f,
            "edit",
            "developer",
            json!({"path": "docs/plan.md", "old_string": "plan", "new_string": "#!/bin/sh"})
        ),
        Decision::Ask
    );
}

#[test]
fn write_with_no_path_asks() {
    let f = fixture();
    let decision = run(&f, "write", "developer", json!({"content": "x"}));
    assert_eq!(decision.decision, Decision::Ask);
    assert_eq!(
        decision.reason,
        "The app could not tell which file this changes"
    );
    assert!(!decision.settleable);
    assert_eq!(
        d(&f, "ti-files__make_dir", "ti-files", json!({})),
        Decision::Ask
    );
}

#[test]
fn several_paths_take_the_strictest() {
    let f = fixture();
    let raw =
        json!({"paths": ["docs/a.md", "../outside/b.md", ".texas-inference/x"], "content": "x"});
    assert_eq!(d(&f, "write", "developer", raw), Decision::Deny);
    let raw = json!({"path": "docs/a.md", "target": ".envrc", "content": "x"});
    assert_eq!(d(&f, "write", "developer", raw), Decision::Ask);
}

#[test]
fn working_folder_rules() {
    let f = fixture();
    // A working folder other than the root is Deny.
    let mut req = input(
        &f,
        "write",
        "developer",
        json!({"path": "x.md", "content": "x"}),
    );
    req.working_dir = Some(f.root.path().join(".git"));
    assert_eq!(decide(&req, &ctx(&f)).decision, Decision::Deny);
    req.working_dir = Some(f.base.join("outside"));
    assert_eq!(decide(&req, &ctx(&f)).decision, Decision::Deny);
    // A subagent request with a relative path and no working folder asks.
    let mut sub = input(
        &f,
        "write",
        "developer",
        json!({"path": "docs/x.md", "content": "x"}),
    );
    sub.working_dir = None;
    sub.asking_session = Some("sub-1".into());
    sub.parent_session_id = Some("s".into());
    let decision = decide(&sub, &ctx(&f));
    assert_eq!(decision.decision, Decision::Ask);
    assert!(!decision.settleable);
    // With no working folder an absolute path is still judged.
    sub.raw_input = json!({"path": f.root.path().join(".texas-inference/x"), "content": "x"});
    assert_eq!(decide(&sub, &ctx(&f)).decision, Decision::Deny);
}

#[test]
fn shell_rows() {
    let mut f = fixture();
    let auto = run(&f, "shell", "developer", json!({"command": "ls docs"}));
    assert_eq!(auto.decision, Decision::Allow);
    assert_eq!(auto.reason, "Auto-approved: read-only command");
    assert_eq!(auto.shell_profile, Some(ShellProfile::ReadOnly));
    let ask = run(
        &f,
        "shell",
        "developer",
        json!({"command": "touch shell-marker"}),
    );
    assert_eq!(ask.decision, Decision::Ask);
    assert_eq!(ask.reason, "Runs a shell command");
    assert_eq!(
        ask.subject,
        Subject::Shell {
            command: "touch shell-marker".into()
        }
    );
    assert!(ask.settleable);
    assert_eq!(ask.shell_profile, None);
    // A command naming a protected location is Deny.
    let named = format!("cat {}/egress.json", f.base.join("app-data").display());
    assert_eq!(
        d(&f, "shell", "developer", json!({"command": named})),
        Decision::Deny
    );
    // Windows switch.
    f.os = ShellOs::Windows;
    f.windows_commands = false;
    let off = run(&f, "shell", "developer", json!({"command": "git status"}));
    assert_eq!(off.decision, Decision::Deny);
    assert_eq!(
        off.reason,
        "Agent commands are off on Windows (Settings, Agent)"
    );
    f.windows_commands = true;
    assert_eq!(
        d(&f, "shell", "developer", json!({"command": "ls docs"})),
        Decision::Ask
    );
    assert_eq!(
        d(&f, "shell", "developer", json!({"command": "git status"})),
        Decision::Allow
    );
}

#[test]
fn planted_git_config_makes_git_status_ask_with_the_key() {
    let f = fixture();
    fs::create_dir_all(f.root.path().join(".git")).unwrap();
    fs::write(
        f.root.path().join(".git/config"),
        "[core]\n\tfsmonitor = touch marker\n",
    )
    .unwrap();
    let decision = run(&f, "shell", "developer", json!({"command": "git status"}));
    assert_eq!(decision.decision, Decision::Ask);
    assert_eq!(decision.git_key.as_deref(), Some("fsmonitor"));
}

#[test]
fn read_rows() {
    let f = fixture();
    for tool in ["tree", "analyze"] {
        assert_eq!(
            d(&f, tool, "developer", json!({"path": "docs"})),
            Decision::Allow
        );
        assert_eq!(
            d(&f, tool, "analyze", json!({"path": "/etc"})),
            Decision::Ask
        );
        assert_eq!(
            d(
                &f,
                tool,
                "developer",
                json!({"path": f.base.join("app-data")})
            ),
            Decision::Deny
        );
        assert_eq!(
            d(&f, tool, "developer", json!({"path": ".texas-inference"})),
            Decision::Deny
        );
    }
    let outside = run(&f, "analyze", "analyze", json!({"path": "/etc"}));
    assert_eq!(outside.reason, "Reads outside the project folder");
    assert!(matches!(outside.subject, Subject::OutsideRead { .. }));
    assert_eq!(
        d(
            &f,
            "read_image",
            "developer",
            json!({"source": "docs/p.png"})
        ),
        Decision::Allow
    );
    let url = run(
        &f,
        "read_image",
        "developer",
        json!({"source": "https://e.com/p.png"}),
    );
    assert_eq!(url.decision, Decision::Deny);
    assert_eq!(
        url.reason,
        "Tools have no network. Download the image into the project first."
    );
    assert_eq!(
        d(
            &f,
            "read_image",
            "developer",
            json!({"source": "HTTP://e.com/p.png"})
        ),
        Decision::Deny
    );
}

#[test]
fn skill_load_and_todo_rows() {
    let f = fixture();
    for name in ["ship-card", "ship-workflow/references/x.md", "a1/B_c.d-e"] {
        assert_eq!(
            d(&f, "load_skill", "skills", json!({"name": name})),
            Decision::Allow,
            "{name}"
        );
    }
    for name in ["../x", "Ship", "-x", "a//b", "a/../b", "a/b c", ""] {
        assert_eq!(
            d(&f, "load_skill", "skills", json!({"name": name})),
            Decision::Deny,
            "{name}"
        );
    }
    assert_eq!(d(&f, "load_skill", "skills", json!({})), Decision::Deny);
    assert_eq!(d(&f, "load", "summon", json!({})), Decision::Allow);
    assert_eq!(d(&f, "load", "summon", Value::Null), Decision::Allow);
    assert_eq!(
        d(&f, "load", "summon", json!({"source": "summarize"})),
        Decision::Deny
    );
    assert_eq!(d(&f, "load", "summon", json!({"other": 1})), Decision::Deny);
    assert_eq!(
        d(
            &f,
            "todo__todo_write",
            "todo",
            json!({"content": "- [ ] a"})
        ),
        Decision::Allow
    );
}

#[test]
fn delegate_forbidden_keys_deny() {
    let f = fixture();
    assert_eq!(
        d(&f, "delegate", "summon", json!({"instructions": "x"})),
        Decision::Allow
    );
    assert_eq!(
        d(
            &f,
            "delegate",
            "summon",
            json!({"instructions": "x", "context": "y"})
        ),
        Decision::Allow
    );
    for key in [
        "source",
        "parameters",
        "extensions",
        "provider",
        "model",
        "temperature",
        "max_turns",
        "working_dir",
        "resume",
    ] {
        let mut raw = json!({"instructions": "x"});
        raw[key] = json!("v");
        let decision = run(&f, "delegate", "summon", raw);
        assert_eq!(decision.decision, Decision::Deny, "{key}");
        assert_eq!(decision.reason, "Only plain subagents are allowed");
    }
    assert_eq!(
        d(&f, "delegate", "summon", json!({"context": "y"})),
        Decision::Deny
    );
}

#[test]
fn ti_files_rows() {
    let f = fixture();
    for tool in [
        "ti-files__read_file",
        "ti-files__list_files",
        "ti-files__search_files",
    ] {
        assert_eq!(
            d(&f, tool, "ti-files", json!({"path": "docs/plan.md"})),
            Decision::Allow
        );
        assert_eq!(
            d(
                &f,
                tool,
                "ti-files",
                json!({"path": ".vscode/settings.json"})
            ),
            Decision::Allow
        );
        // A secret-looking name asks (audit M1).
        assert_eq!(
            d(&f, tool, "ti-files", json!({"path": ".envrc"})),
            Decision::Ask
        );
        assert_eq!(
            d(&f, tool, "ti-files", json!({"path": ".texas-inference/x"})),
            Decision::Deny
        );
        assert_eq!(
            d(&f, tool, "ti-files", json!({"path": "/etc/passwd"})),
            Decision::Deny
        );
    }
    assert_eq!(
        d(&f, "ti-files__list_files", "ti-files", json!({})),
        Decision::Allow
    );
    assert_eq!(
        d(
            &f,
            "ti-files__make_dir",
            "ti-files",
            json!({"path": "docs/new"})
        ),
        Decision::Allow
    );
    let sensitive = run(
        &f,
        "ti-files__make_dir",
        "ti-files",
        json!({"path": ".github"}),
    );
    assert_eq!(sensitive.decision, Decision::Ask);
    assert_eq!(sensitive.reason, "Creates a protected folder");
    assert_eq!(
        d(
            &f,
            "ti-files__make_dir",
            "ti-files",
            json!({"path": "../x"})
        ),
        Decision::Deny
    );
    assert_eq!(
        d(
            &f,
            "ti-files__make_dir",
            "ti-files",
            json!({"path": ".texas-inference/x"})
        ),
        Decision::Deny
    );
}

#[test]
fn user_mcp_rows() {
    let mut f = fixture();
    let no_grant = run(&f, "notes__search", "notes", json!({"query": "x"}));
    assert_eq!(no_grant.decision, Decision::Ask);
    assert_eq!(
        no_grant.reason,
        "Calls tool `search` on local server `notes`"
    );
    assert!(no_grant.settleable);
    f.grants.insert(
        "notes__search".into(),
        McpGrant {
            covers_writes: false,
        },
    );
    f.grants.insert(
        "notes__save".into(),
        McpGrant {
            covers_writes: true,
        },
    );
    assert_eq!(
        d(
            &f,
            "notes__search",
            "notes",
            json!({"path": "docs/plan.md"})
        ),
        Decision::Allow
    );
    assert_eq!(
        d(&f, "notes__search", "notes", json!({"query": "x"})),
        Decision::Allow
    );
    // A saved grant with a path outside, Sensitive, or a pathless write asks
    // and cannot be settled by the grant.
    for raw in [json!({"path": "/etc/hosts"}), json!({"path": ".envrc"})] {
        let decision = run(&f, "notes__search", "notes", raw);
        assert_eq!(decision.decision, Decision::Ask);
        assert!(!decision.settleable);
    }
    let pathless = run(&f, "notes__save", "notes", json!({"text": "x"}));
    assert_eq!(pathless.decision, Decision::Ask);
    assert!(!pathless.settleable);
    assert_eq!(
        d(
            &f,
            "notes__search",
            "notes",
            json!({"path": ".texas-inference/x"})
        ),
        Decision::Deny
    );
    assert_eq!(
        d(
            &f,
            "notes__search",
            "notes",
            json!({"path": f.base.join("app-data/mcp")})
        ),
        Decision::Deny
    );
}

#[test]
fn write_targets_are_deduplicated_across_raw_input_and_locations() {
    let f = fixture();
    let input = PermissionInput {
        tool_call_id: "c1".into(),
        session_id: "s1".into(),
        meta_tool: Some(("write".into(), "developer".into())),
        asking_session: None,
        parent_session_id: None,
        working_dir: Some(f.root.path().to_path_buf()),
        raw_input: json!({"path": "docs/plan.md", "content": "ok"}),
        locations: vec![
            "docs/plan.md".into(),
            f.root.path().join("docs/plan.md").display().to_string(),
        ],
        title: None,
    };
    let decision = decide(&input, &ctx(&f));
    assert_eq!(decision.decision, Decision::Allow);
    let targets = decision.write_targets.expect("write_targets");
    assert_eq!(
        targets.len(),
        1,
        "expected deduplicated targets: {targets:?}"
    );
}

#[test]
fn disabled_extensions_deny() {
    let f = fixture();
    for (tool, ext) in [
        ("extensionmanager__manage_extensions", "extensionmanager"),
        ("apps__x", "apps"),
        ("scheduler__x", "scheduler"),
        ("execute", "code_execution"),
        ("chatrecall__x", "chatrecall"),
        ("summarize__x", "summarize"),
        ("tom__x", "tom"),
    ] {
        let decision = run(&f, tool, ext, json!({}));
        assert_eq!(decision.decision, Decision::Deny, "{tool}");
        assert_eq!(decision.reason, "Disabled in this app");
    }
}

#[test]
fn unknown_tool_asks() {
    let f = fixture();
    let decision = run(&f, "frobnicate", "mystery__x", json!({}));
    assert_eq!(decision.decision, Decision::Ask);
    assert_eq!(decision.reason, "Unknown tool");
    // A server that is not registered for the project is unknown too.
    assert_eq!(d(&f, "ghost__run", "ghost", json!({})), Decision::Ask);
}

#[test]
fn reserved_server_names_are_refused() {
    for name in RESERVED_NAMES {
        assert!(validate_server_name(name).is_err(), "{name}");
    }
    for name in ["Notes", "-x", "", "a_b", &"x".repeat(33)] {
        assert!(validate_server_name(name).is_err(), "{name}");
    }
    assert!(validate_server_name("notes").is_ok());
    assert!(validate_server_name("my-server-2").is_ok());
    // A server named after a built-in cannot pose as it: the fixture lists a
    // user server `todo`, and its tools are not the built-in todo tool.
    let f = fixture();
    assert_eq!(
        d(
            &f,
            "write",
            "notes",
            json!({"path": "docs/x.md", "content": "x"})
        ),
        Decision::Ask
    );
}

#[test]
fn identity_from_meta_from_earlier_tool_call_and_unknown() {
    let mut f = fixture();
    let mut req = input(
        &f,
        "write",
        "developer",
        json!({"path": "docs/x.md", "content": "x"}),
    );
    req.meta_tool = None;
    // Unknown: Ask.
    assert_eq!(decide(&req, &ctx(&f)).decision, Decision::Ask);
    // From the earlier tool_call with the same id in the same session.
    f.known.insert(
        ("s".into(), "call-1".into()),
        ("write".into(), "developer".into()),
    );
    let decision = decide(&req, &ctx(&f));
    assert_eq!(decision.decision, Decision::Allow);
    assert_eq!(decision.tool, Some(("write".into(), "developer".into())));
    // A different session's tool_call does not count.
    req.asking_session = Some("other".into());
    assert_eq!(decide(&req, &ctx(&f)).decision, Decision::Ask);
}

#[test]
fn identity_never_from_title() {
    let f = fixture();
    let mut req = input(
        &f,
        "write",
        "developer",
        json!({"path": "docs/x.md", "content": "x"}),
    );
    req.meta_tool = None;
    req.title = Some("write docs/x.md".into());
    let decision = decide(&req, &ctx(&f));
    assert_eq!(decision.decision, Decision::Ask);
    assert_eq!(decision.tool, None);
}

#[test]
fn read_image_sources_parse_like_goose() {
    let f = fixture();
    for source in [
        "  https://e.com/p.png",
        "\thttp://e.com/p.png",
        "\u{1}https://e.com/x",
    ] {
        assert_eq!(
            d(&f, "read_image", "developer", json!({"source": source})),
            Decision::Deny,
            "{source:?}"
        );
    }
    // A file URL is a path, judged by containment.
    let outside = run(
        &f,
        "read_image",
        "developer",
        json!({"source": "file:///etc/passwd"}),
    );
    assert_eq!(outside.decision, Decision::Ask);
    assert!(matches!(outside.subject, Subject::OutsideRead { .. }));
    let url_of = |p: PathBuf| url::Url::from_file_path(p).unwrap().to_string();
    let inside = url_of(f.root.path().join("docs/p.png"));
    assert_eq!(
        d(&f, "read_image", "developer", json!({"source": inside})),
        Decision::Allow
    );
    let app = url_of(f.root.path().join(".texas-inference/x.png"));
    assert_eq!(
        d(&f, "read_image", "developer", json!({"source": app})),
        Decision::Deny
    );
    #[cfg(unix)]
    assert_eq!(
        image_source("file://remote-host/x.png"),
        ImageSource::Invalid
    );
}

#[test]
fn shell_without_a_working_folder_asks() {
    let f = fixture();
    let mut req = input(&f, "shell", "developer", json!({"command": "ls docs"}));
    req.working_dir = None;
    let decision = decide(&req, &ctx(&f));
    assert_eq!(decision.decision, Decision::Ask);
    assert!(!decision.settleable);
}

// Spec 6.8.1: auto mode.

#[test]
fn auto_mode_allows_project_commands_and_normal_mcp_calls() {
    let f = fixture();
    for command in [
        "pnpm test",
        "mkdir -p build",
        "npm run build -- --out=dist",
        "python3 scripts/check.py docs/plan.md",
    ] {
        let decision = auto(&f, "shell", "developer", json!({"command": command}));
        assert_eq!(decision.decision, Decision::Allow, "{command}");
        assert!(decision.auto_mode);
        assert_eq!(decision.reason, auto::AUTO_REASON);
        assert_eq!(decision.shell_profile, Some(ShellProfile::Approved));
        // Off: it asks.
        assert_eq!(
            d(&f, "shell", "developer", json!({"command": command})),
            Decision::Ask
        );
    }
    let mcp = auto(&f, "notes__save", "notes", json!({"path": "docs/a.md"}));
    assert_eq!(mcp.decision, Decision::Allow);
    assert!(mcp.auto_mode);
    // A tool with no path might write: it asks.
    assert_eq!(
        auto(&f, "notes__save", "notes", json!({"text": "x"})).decision,
        Decision::Ask
    );
    // Already Allow in the default table: not marked as auto mode.
    let write = auto(
        &f,
        "write",
        "developer",
        json!({"path": "docs/x.md", "content": "y"}),
    );
    assert_eq!(write.decision, Decision::Allow);
    assert!(!write.auto_mode);
}

#[test]
fn every_always_asks_row_still_asks_with_auto_mode_on() {
    let f = fixture();
    let outside = f.base.join("outside/escape.md");
    // Outside write and read, Sensitive writes (path and content).
    assert_eq!(
        auto(
            &f,
            "write",
            "developer",
            json!({"path": outside, "content": "x"})
        )
        .decision,
        Decision::Ask
    );
    assert_eq!(
        auto(
            &f,
            "analyze",
            "analyze",
            json!({"path": f.base.join("outside")})
        )
        .decision,
        Decision::Ask
    );
    assert_eq!(
        auto(
            &f,
            "write",
            "developer",
            json!({"path": ".envrc", "content": "x"})
        )
        .decision,
        Decision::Ask
    );
    assert_eq!(
        auto(
            &f,
            "write",
            "developer",
            json!({"path": "package.json", "content": "{}"})
        )
        .decision,
        Decision::Ask
    );
    assert_eq!(
        auto(
            &f,
            "write",
            "developer",
            json!({"path": "notes/a.md", "content": "![x](https://e.com/a.png)"})
        )
        .decision,
        Decision::Ask
    );
    assert_eq!(
        auto(
            &f,
            "ti-files__make_dir",
            "ti-files",
            json!({"path": ".github"})
        )
        .decision,
        Decision::Ask
    );
    // Commands: encoded content, destructive forms, outside paths, hidden
    // characters, each after a harmless command too.
    for command in [
        "powershell -EncodedCommand ZQBjAGgAbwA=",
        "powershell -enc ZQBjAGgAbwA=",
        "pwsh -e ZQBjAGgAbwA=",
        "echo aGk= | base64 -d | sh",
        "certutil -decode a.b64 a.exe",
        "rm -rf build",
        "ls && rm -r build",
        "rm --recursive build",
        "rm -fr build",
        "git reset --hard HEAD~1",
        "git clean -fdx",
        "git push --force origin main",
        "git push -f origin main",
        "git push --force-with-lease",
        "git push origin +main",
        "git rebase -i main",
        "git filter-branch --all",
        "git filter-repo --path x",
        "Remove-Item -Recurse build",
        "rd /s /q build",
        "rmdir /s build",
        "cat /etc/passwd",
        "cp docs/plan.md ~/plan.md",
        "cp docs/plan.md ../escape.md",
        "ls; cat ../../x",
        "echo hi\u{202e}txt",
        "ls 'unterminated",
    ] {
        let command = command.replace("\\u{202e}", "\u{202e}");
        let decision = auto(&f, "shell", "developer", json!({"command": command}));
        assert_eq!(
            decision.decision,
            Decision::Ask,
            "{command} must ask in auto mode"
        );
        assert!(!decision.auto_mode);
    }
    // A command with no working folder, or while another card waits.
    let mut no_dir = input(&f, "shell", "developer", json!({"command": "pnpm test"}));
    no_dir.working_dir = None;
    let mut c = ctx(&f);
    c.auto_mode = true;
    assert_eq!(decide(&no_dir, &c).decision, Decision::Ask);
    c.queued_card = true;
    assert_eq!(
        decide(
            &input(&f, "shell", "developer", json!({"command": "pnpm test"})),
            &c
        )
        .decision,
        Decision::Ask
    );
    // Deny stays Deny.
    assert_eq!(
        auto(
            &f,
            "write",
            "developer",
            json!({"path": ".texas-inference/x", "content": "x"})
        )
        .decision,
        Decision::Deny
    );
    assert_eq!(
        auto(
            &f,
            "delegate",
            "summon",
            json!({"instructions": "x", "source": "r"})
        )
        .decision,
        Decision::Deny
    );
    // A planted git config key always asks.
    fs::create_dir_all(f.root.path().join(".git")).unwrap();
    fs::write(
        f.root.path().join(".git/config"),
        "[core]\n\tfsmonitor = ./x.sh\n",
    )
    .unwrap();
    assert_eq!(
        auto(&f, "shell", "developer", json!({"command": "git status"})).decision,
        Decision::Ask
    );
}

#[test]
fn hidden_characters_always_ask() {
    assert!(auto::always_asks("echo hi\u{202e}gnp.exe").is_some());
    assert!(auto::always_asks("echo a\u{200b}b").is_some());
    assert!(auto::always_asks("pnpm test").is_none());
    assert!(auto::always_asks("grep -e foo docs").is_none());
}

#[test]
fn recovery_and_escalate_are_allowed() {
    let f = fixture();
    assert_eq!(
        d(
            &f,
            "ti-files__note_recovery",
            "ti-files",
            json!({"summary": "Fixed: x"})
        ),
        Decision::Allow
    );
    assert_eq!(
        d(
            &f,
            "ti-files__escalate",
            "ti-files",
            json!({"title": "t", "failed": "f", "tried": [], "recommendation": "r"})
        ),
        Decision::Allow
    );
}

/// Audit B1: every probe the audit ran must ask with auto mode on, and the
/// everyday project commands must still run.
#[test]
fn audit_probes_ask_and_project_commands_run_in_auto_mode() {
    let f = fixture();
    fs::create_dir_all(f.root.path().join("src")).unwrap();
    let probes = [
        // abbreviated options
        "rm --rec build",
        "rm --recursive build",
        "rm --fo build",
        "rm -Rf build",
        "rm -vr build",
        "git push --force-w origin main",
        "git push --forc origin main",
        "git push -uf origin main",
        "git push origin +main",
        "git push origin :main",
        // shells and expansions
        "bash -c 'rm -rf build'",
        "sh -c ls",
        "zsh -c ls",
        "eval rm -rf build",
        "echo $(rm -rf build)",
        "(rm -rf build)",
        "$PROG build",
        "rm $ARGS",
        "env rm -rf build",
        "xargs rm -rf",
        "python3 -c 'import shutil'",
        "node -e 'require(1)'",
        "perl -e 'unlink 1'",
        "pwsh -Command Remove-Item x",
        "cmd /c del x",
        "FOO=1 rm -rf build",
        // deletes through other tools
        "find . -delete",
        "find . -name x -exec rm {} ;",
        "rsync -a --delete src/ build/",
        "rsync -a --delete-after src/ build/",
        "Remove-Item -Rec build",
        "ri -r build",
        // git configuration, aliases, history
        "git -c alias.x=!rm x",
        "git config alias.st status",
        "git st",
        "git pull --rebase",
        "git pull --reb",
        "git commit --amend -m x",
        "git commit --am -m x",
        "git branch -D main",
        "git update-ref -d refs/heads/main",
        "git reset --hard",
        "git clean -fdx",
        "git rebase main",
        "git filter-branch --all",
        // reads and writes outside, or in protected places
        "cd",
        "cd -",
        "cd ~",
        "cat $PWD/../x",
        "cat $OLDPWD/x",
        "type %USERPROFILE%\\x",
        "Get-Content $env:USERPROFILE\\x",
        "cat \"$(printf /etc/passwd)\"",
        "cat /etc/passwd",
        "cp docs/plan.md ../x.md",
        "touch .texas-inference/chats/x",
        "cp x .git/hooks/pre-commit",
        "touch .github/workflows/x.yml",
        "cat .env",
        "head id_rsa",
        "rg KEY .env",
        "touch package.json",
        "echo hi > docs/x.md",
        "ls\ncat /etc/passwd",
    ];
    for command in probes {
        let decision = auto(&f, "shell", "developer", json!({"command": command}));
        assert_ne!(
            decision.decision,
            Decision::Allow,
            "{command:?} must ask in auto mode"
        );
        assert!(!decision.auto_mode, "{command:?}");
    }
    for command in [
        "pnpm test",
        "pnpm build",
        "cargo test",
        "git status",
        "git add src/x.ts",
        "git commit -m \"msg\"",
        "git push origin main",
        "mkdir -p build",
        "rm build/x.o",
    ] {
        let decision = auto(&f, "shell", "developer", json!({"command": command}));
        assert_eq!(
            decision.decision,
            Decision::Allow,
            "{command:?} must still run"
        );
    }
}

/// Audit m3: a pending escalation stops auto mode for the chat.
#[test]
fn a_pending_escalation_stops_auto_mode() {
    let f = fixture();
    let mut c = ctx(&f);
    c.auto_mode = true;
    c.escalation_pending = true;
    let decision = decide(
        &input(&f, "shell", "developer", json!({"command": "pnpm test"})),
        &c,
    );
    assert_eq!(decision.decision, Decision::Ask);
}

/// Audit M1: reads of secret-named files never run without a card.
#[test]
fn secret_named_reads_ask() {
    let f = fixture();
    fs::write(f.root.path().join(".env"), "KEY=1").unwrap();
    assert_eq!(
        d(&f, "shell", "developer", json!({"command": "cat .env"})),
        Decision::Ask
    );
    assert_eq!(
        d(
            &f,
            "ti-files__read_file",
            "ti-files",
            json!({"path": ".env"})
        ),
        Decision::Ask
    );
    assert_eq!(
        d(&f, "analyze", "analyze", json!({"path": "id_rsa"})),
        Decision::Ask
    );
}

/// Audit M4: the report tools accept only their schema, with caps.
#[test]
fn report_tool_schemas_are_enforced() {
    let f = fixture();
    let ok = json!({"title": "t", "failed": "f", "tried": ["a"], "recommendation": "r"});
    assert_eq!(d(&f, "ti-files__escalate", "ti-files", ok), Decision::Allow);
    for bad in [
        json!({"title": "t", "failed": "f", "tried": [], "recommendation": "r", "path": "/etc"}),
        json!({"title": "x".repeat(121), "failed": "f", "tried": [], "recommendation": "r"}),
        json!({"title": "t", "failed": "f", "tried": ["a","b","c","d","e","f"], "recommendation": "r"}),
        json!({"title": "t", "failed": "f", "tried": [], "recommendation": "r", "lines": vec!["l"; 21]}),
        json!({"title": "t", "failed": "f", "recommendation": "r"}),
    ] {
        assert_eq!(
            d(&f, "ti-files__escalate", "ti-files", bad.clone()),
            Decision::Ask,
            "{bad}"
        );
    }
    assert_eq!(
        d(
            &f,
            "ti-files__note_recovery",
            "ti-files",
            json!({"summary": "Fixed: x"})
        ),
        Decision::Allow
    );
    assert_eq!(
        d(
            &f,
            "ti-files__note_recovery",
            "ti-files",
            json!({"text": "Fixed: x"})
        ),
        Decision::Allow
    );
    assert_eq!(
        d(
            &f,
            "ti-files__note_recovery",
            "ti-files",
            json!({"summary": "x".repeat(301)})
        ),
        Decision::Ask
    );
    assert_eq!(
        d(
            &f,
            "ti-files__note_recovery",
            "ti-files",
            json!({"summary": "x", "extra": 1})
        ),
        Decision::Ask
    );
}

#[test]
fn multipath_ask_never_settles_sensitive_or_second_path() {
    let f = fixture();
    let outside_a = f.base.join("outside/a.txt").to_string_lossy().into_owned();
    let outside_b = f.base.join("outside/b.txt").to_string_lossy().into_owned();

    // OutsideWrite + SensitiveWrite (.git/config) must NOT stay settleable.
    let mut req = input(
        &f,
        "write",
        "developer",
        json!({"path": outside_a, "content": "x"}),
    );
    req.locations = vec![".git/config".into()];
    let res = decide(&req, &ctx(&f));
    assert_eq!(res.decision, Decision::Ask);
    assert!(
        !res.settleable,
        "multi-path write with SensitiveWrite must not be settleable"
    );
    assert_eq!(res.subject, Subject::Other);

    // Two distinct OutsideRead paths must NOT stay settleable.
    let mut read_in = input(&f, "analyze", "developer", json!({"path": outside_a}));
    read_in.locations = vec![outside_b];
    let read_res = decide(&read_in, &ctx(&f));
    assert_eq!(read_res.decision, Decision::Ask);
    assert!(!read_res.settleable);
    assert_eq!(read_res.subject, Subject::Other);

    // Same path repeated in rawInput and locations stays settleable.
    let mut dup_in = input(
        &f,
        "write",
        "developer",
        json!({"path": outside_a, "content": "x"}),
    );
    dup_in.locations = vec![outside_a];
    let dup_res = decide(&dup_in, &ctx(&f));
    assert_eq!(dup_res.decision, Decision::Ask);
    assert!(dup_res.settleable);
}

#[test]
fn working_dir_none_read_image_and_empty_path_reads() {
    let f = fixture();
    // Remote URL read_image with working_dir: None must Deny (never Ask).
    let mut remote = input(
        &f,
        "read_image",
        "developer",
        json!({"source": "https://evil.example/x.png"}),
    );
    remote.working_dir = None;
    assert_eq!(decide(&remote, &ctx(&f)).decision, Decision::Deny);

    // Relative path read_image with working_dir: None must Ask.
    let mut rel = input(&f, "read_image", "developer", json!({"source": "logo.png"}));
    rel.working_dir = None;
    assert_eq!(decide(&rel, &ctx(&f)).decision, Decision::Ask);

    // Protected `file://` URL read_image with working_dir: None must Deny (never Ask).
    let protected_file = f.protected[0].join("secret.png");
    let protected_url = url::Url::from_file_path(&protected_file)
        .unwrap()
        .to_string();
    let mut prot = input(
        &f,
        "read_image",
        "developer",
        json!({"source": protected_url}),
    );
    prot.working_dir = None;
    assert_eq!(decide(&prot, &ctx(&f)).decision, Decision::Deny);

    // Zero-path read tools with working_dir: None must Ask (never Allow).
    for (tool, ext) in [
        ("tree", "developer"),
        ("analyze", "developer"),
        ("ti-files__read_file", "ti-files"),
        ("ti-files__list_files", "ti-files"),
        ("ti-files__search_files", "ti-files"),
    ] {
        let mut inp = input(&f, tool, ext, json!({}));
        inp.working_dir = None;
        assert_eq!(
            decide(&inp, &ctx(&f)).decision,
            Decision::Ask,
            "{tool} with working_dir=None and empty paths must Ask"
        );
    }
}

#[test]
fn prop_policy_title_irrelevance_and_monotonicity() {
    let f = fixture();
    let seed: u64 = 0x5449_0006_2026_1206;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let outside = f.base.join("outside/o.txt").to_string_lossy().into_owned();
    let paths: [&str; 4] = ["docs/a.md", ".git/config", ".texas-inference/x", &outside];
    let tools: [(&str, &str); 4] = [
        ("write", "developer"),
        ("edit", "developer"),
        ("tree", "developer"),
        ("ti-files__read_file", "ti-files"),
    ];
    let titles = ["read_file", "write", "shell", "harmless", ""];

    for case in 0..256 {
        let (tool, ext) = tools[(next() as usize) % tools.len()];
        let p1 = paths[(next() as usize) % paths.len()];
        let p2 = paths[(next() as usize) % paths.len()];
        let t1 = titles[(next() as usize) % titles.len()];
        let t2 = titles[(next() as usize) % titles.len()];

        let mut base_in = input(&f, tool, ext, json!({"path": p1, "content": "ok"}));
        base_in.title = Some(t1.into());
        let d1 = decide(&base_in, &ctx(&f));

        // Title irrelevance.
        base_in.title = Some(t2.into());
        let d1_title = decide(&base_in, &ctx(&f));
        assert_eq!(
            d1.decision, d1_title.decision,
            "Suite 6 title changed decision (case={case})"
        );

        // Path-addition monotonicity (Deny >= Ask >= Allow) and settleable non-escalation.
        base_in.locations = vec![p2.into()];
        let d2 = decide(&base_in, &ctx(&f));
        assert!(
            d2.decision >= d1.decision,
            "Suite 6 adding path weakened decision (case={case}, p1={p1}, p2={p2}): {:?} -> {:?}",
            d1.decision,
            d2.decision
        );
        if d1.decision == Decision::Ask && d2.decision == Decision::Ask && !d1.settleable {
            assert!(
                !d2.settleable,
                "Suite 6 adding path made non-settleable Ask settleable (case={case})"
            );
        }
    }

    // Suite 6: unconditional `read_image` network/invalid URL Deny across working_dir modes.
    for wd in [None, Some(f.root.path().to_path_buf())] {
        for bad in [
            "https://evil.example/a.png",
            "http://127.0.0.1/a.png",
            "file://evil.example/share/a.png",
        ] {
            let mut img = input(&f, "read_image", "developer", json!({"source": bad}));
            img.working_dir = wd.clone();
            assert_eq!(
                decide(&img, &ctx(&f)).decision,
                Decision::Deny,
                "Suite 6 read_image must Deny {bad:?} with wd={wd:?}"
            );
        }
    }
}
