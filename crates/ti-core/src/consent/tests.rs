//! UT-03: the consent lattice and grants.

use super::*;
use crate::egress::GrantStore;

fn key() -> zeroize::Zeroizing<Vec<u8>> {
    zeroize::Zeroizing::new(vec![3u8; 32])
}

fn store(dir: &Path) -> Consent {
    let paths = AppPaths::new(dir.join("app"), dir.join("logs"));
    let versions = paths.integrity_versions();
    Consent::new(paths, Integrity::new(key(), None, versions))
}

fn shell(command: &str) -> Subject {
    Subject::Shell {
        command: command.to_string(),
    }
}

fn mcp(tool: &str) -> Subject {
    Subject::McpTool {
        server: "notes".into(),
        tool: tool.into(),
    }
}

#[test]
fn lattice_deny_beats_every_grant() {
    let dir = tempfile::tempdir().unwrap();
    let consent = store(dir.path());
    assert_eq!(Decision::Allow.and(Decision::Ask), Decision::Ask);
    assert_eq!(Decision::Ask.and(Decision::Deny), Decision::Deny);
    assert_eq!(Decision::Deny.and(Decision::Allow), Decision::Deny);
    consent
        .record("p", "c", &mcp("search"), Answer::AllowAlways)
        .unwrap();
    consent
        .record("p", "c", &shell("make"), Answer::AllowChat)
        .unwrap();
    // A grant settles an Ask, never a Deny.
    assert_eq!(
        consent.settle(Decision::Deny, "p", "c", &mcp("search")),
        Decision::Deny
    );
    assert_eq!(
        consent.settle(Decision::Deny, "p", "c", &shell("make")),
        Decision::Deny
    );
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &mcp("search")),
        Decision::Allow
    );
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("make")),
        Decision::Allow
    );
    // Allow stays Allow.
    assert_eq!(
        consent.settle(Decision::Allow, "p", "c", &Subject::Other),
        Decision::Allow
    );
}

#[test]
fn chat_grants_die_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Subject::OutsideWrite {
        path: PathBuf::from("/elsewhere/x.md"),
    };
    {
        let consent = store(dir.path());
        consent
            .record("p", "c", &shell("make"), Answer::AllowChat)
            .unwrap();
        consent
            .record("p", "c", &outside, Answer::AllowChat)
            .unwrap();
        consent
            .record("p", "c", &mcp("search"), Answer::AllowChat)
            .unwrap();
        assert_eq!(
            consent.settle(Decision::Ask, "p", "c", &outside),
            Decision::Allow
        );
    }
    let restarted = store(dir.path());
    assert_eq!(
        restarted.settle(Decision::Ask, "p", "c", &shell("make")),
        Decision::Ask
    );
    assert_eq!(
        restarted.settle(Decision::Ask, "p", "c", &outside),
        Decision::Ask
    );
    assert_eq!(
        restarted.settle(Decision::Ask, "p", "c", &mcp("search")),
        Decision::Ask
    );
}

#[test]
fn no_always_for_shell_sensitive_or_outside() {
    let dir = tempfile::tempdir().unwrap();
    let consent = store(dir.path());
    for kind in [
        ApprovalKind::Shell,
        ApprovalKind::SensitiveWrite,
        ApprovalKind::OutsideWrite,
    ] {
        assert!(
            options(kind)
                .iter()
                .all(|o| o.kind != ApprovalOptionKind::AllowAlways),
            "{kind:?} offers always"
        );
    }
    let sensitive = Subject::SensitiveWrite {
        path: PathBuf::from("/p/.envrc"),
    };
    let outside = Subject::OutsideWrite {
        path: PathBuf::from("/x"),
    };
    for subject in [shell("make"), sensitive.clone(), outside] {
        assert_eq!(
            consent.record("p", "c", &subject, Answer::AllowAlways),
            Err(ConsentError::OptionNotOffered)
        );
    }
    // A Sensitive write has no chat grant either: Allow once and Deny only.
    assert_eq!(
        consent.record("p", "c", &sensitive, Answer::AllowChat),
        Err(ConsentError::OptionNotOffered)
    );
    let kinds: Vec<_> = options(ApprovalKind::SensitiveWrite)
        .iter()
        .map(|o| o.kind)
        .collect();
    assert_eq!(
        kinds,
        [ApprovalOptionKind::AllowOnce, ApprovalOptionKind::Deny]
    );
}

#[test]
fn options_match_the_spec_table() {
    let ids = |kind| options(kind).into_iter().map(|o| o.id).collect::<Vec<_>>();
    assert_eq!(
        ids(ApprovalKind::OutsideWrite),
        ["allow_once", "allow_chat", "deny"]
    );
    assert_eq!(
        ids(ApprovalKind::Shell),
        ["allow_once", "allow_chat", "deny"]
    );
    assert_eq!(
        ids(ApprovalKind::OutsideRead),
        ["allow_once", "allow_chat", "deny"]
    );
    assert_eq!(
        ids(ApprovalKind::McpTool),
        ["allow_once", "allow_chat", "allow_always", "deny"]
    );
    assert_eq!(ids(ApprovalKind::Other), ["allow_once", "deny"]);
}

#[test]
fn saved_grants_only_in_app_data_and_keyed_by_registry_id() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    {
        let consent = store(dir.path());
        consent
            .record("proj-a", "c", &mcp("search"), Answer::AllowAlways)
            .unwrap();
    }
    assert!(dir.path().join("app/consent/proj-a.json").exists());
    assert_eq!(
        std::fs::read_dir(&project).unwrap().count(),
        0,
        "nothing in the project"
    );
    let restarted = store(dir.path());
    assert_eq!(
        restarted.settle(Decision::Ask, "proj-a", "c2", &mcp("search")),
        Decision::Allow
    );
    assert_eq!(
        restarted.settle(Decision::Ask, "proj-b", "c2", &mcp("search")),
        Decision::Ask
    );
    assert_eq!(
        restarted.settle(Decision::Ask, "proj-a", "c2", &mcp("other")),
        Decision::Ask
    );
}

#[test]
fn command_grant_void_after_write() {
    let dir = tempfile::tempdir().unwrap();
    let consent = store(dir.path());
    consent.open_chat("p", "c");
    consent
        .record("p", "c", &shell("bash scripts/a.sh"), Answer::AllowChat)
        .unwrap();
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("bash scripts/a.sh")),
        Decision::Allow
    );
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("bash scripts/b.sh")),
        Decision::Ask
    );
    // A write by another chat does not void it.
    consent.open_chat("p", "other");
    consent.note_write("other");
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("bash scripts/a.sh")),
        Decision::Allow
    );
    consent.note_write("c");
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("bash scripts/a.sh")),
        Decision::Ask
    );
    // A new grant after the write applies again.
    consent
        .record("p", "c", &shell("bash scripts/a.sh"), Answer::AllowChat)
        .unwrap();
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c", &shell("bash scripts/a.sh")),
        Decision::Allow
    );
}

#[test]
fn chat_grants_are_per_chat_and_project() {
    let dir = tempfile::tempdir().unwrap();
    let consent = store(dir.path());
    let read = Subject::OutsideRead {
        path: PathBuf::from("/etc/hosts"),
    };
    consent.record("p", "c", &read, Answer::AllowChat).unwrap();
    assert_eq!(
        consent.settle(
            Decision::Ask,
            "p",
            "c",
            &Subject::OutsideRead {
                path: "/etc/ssl/x".into()
            }
        ),
        Decision::Allow,
        "the folder of the file is granted"
    );
    assert_eq!(
        consent.settle(
            Decision::Ask,
            "p",
            "c",
            &Subject::OutsideRead {
                path: "/var/x".into()
            }
        ),
        Decision::Ask
    );
    assert_eq!(
        consent.settle(Decision::Ask, "p", "c2", &read),
        Decision::Ask
    );
    assert_eq!(
        consent.settle(Decision::Ask, "q", "c", &read),
        Decision::Ask
    );
}

#[test]
fn tampered_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    {
        let consent = store(dir.path());
        consent
            .record("p", "c", &mcp("search"), Answer::AllowAlways)
            .unwrap();
    }
    // A plain write without the key: add a tool and keep the old HMAC.
    let path = dir.path().join("app/consent/p.json");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("notes__search", "notes__delete")).unwrap();
    let restarted = store(dir.path());
    assert_eq!(
        restarted.settle(Decision::Ask, "p", "c", &mcp("delete")),
        Decision::Ask
    );
    assert_eq!(
        restarted.settle(Decision::Ask, "p", "c", &mcp("search")),
        Decision::Ask
    );
    assert!(dir.path().join("app/consent/p.json.rejected").exists());
}

#[test]
fn egress_grant_file_round_trip_and_tamper() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(dir.path().join("app"), dir.path().join("logs"));
    let file = EgressGrantFile::new(
        &paths,
        Integrity::new(key(), None, paths.integrity_versions()),
    );
    let mut grants = HashMap::new();
    grants.insert("p".to_string(), BTreeSet::from(["github.com".to_string()]));
    file.save(&grants);
    assert_eq!(file.load(), grants);
    let egress = crate::egress::EgressGrants::new(Some(file.clone()));
    assert!(egress.is_granted("p", "github.com"));
    assert!(!egress.is_granted("q", "github.com"));
    let text = std::fs::read_to_string(paths.egress_grants()).unwrap();
    std::fs::write(
        paths.egress_grants(),
        text.replace("github.com", "evil.example"),
    )
    .unwrap();
    assert!(file.load().is_empty());
}

#[test]
fn folder_grant_names_its_folder_and_refuses_broad_folders() {
    let dir = tempfile::tempdir().unwrap();
    let consent = store(dir.path());
    let etc = Subject::OutsideRead {
        path: PathBuf::from("/etc/hosts"),
    };
    let chat = options_for(&etc)
        .into_iter()
        .find(|o| o.kind == ApprovalOptionKind::AllowChat)
        .unwrap();
    assert!(
        chat.label
            .ends_with(&format!(": {}", Path::new("/etc").display())),
        "{}",
        chat.label
    );
    let home = dunce::canonicalize(dir.path()).unwrap().join("home");
    std::fs::create_dir_all(home.join("sub")).unwrap();
    assert!(folder_too_broad(Path::new("/"), Some(&home)));
    assert!(folder_too_broad(&home, Some(&home)));
    assert!(folder_too_broad(home.parent().unwrap(), Some(&home)));
    assert!(!folder_too_broad(&home.join("sub"), Some(&home)));
    // A file at a volume root asks for "/", which is never offered.
    let root_file = Subject::OutsideRead {
        path: PathBuf::from("/x.txt"),
    };
    assert!(
        options_for(&root_file)
            .iter()
            .all(|o| o.kind != ApprovalOptionKind::AllowChat)
    );
    assert_eq!(
        consent.record("p", "c", &root_file, Answer::AllowChat),
        Err(ConsentError::OptionNotOffered)
    );
}

#[test]
fn prop_consent_state_machine_soundness() {
    let dir = tempfile::tempdir().unwrap();
    let proj_dir = dunce::canonicalize(dir.path()).unwrap().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let root = ti_pathguard::ProjectRoot::open(&proj_dir)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(false);
    let consent = store(dir.path());
    consent.open_chat("p1", "c1");
    consent.open_chat("p1", "c2");

    let seed: u64 = 0x5449_0007_2026_1206;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };

    let cmds = ["cargo test", "npm run build", "./scripts/check.sh"];
    // Reference model of which commands are currently granted in c1.
    let mut c1_cmd_granted = [false; 3];
    let mut saved_mcp = false;

    for step in 0..128 {
        match next() % 6 {
            0 => {
                // Grant a shell command in c1.
                let idx = (next() as usize) % cmds.len();
                let subj = Subject::Shell {
                    command: cmds[idx].into(),
                };
                consent
                    .record("p1", "c1", &subj, Answer::AllowChat)
                    .unwrap();
                c1_cmd_granted[idx] = true;
            }
            1 => {
                // Plain write voids every command grant in c1.
                consent.note_write("c1");
                c1_cmd_granted = [false; 3];
            }
            2 => {
                // Approved shell command voids every OTHER command grant and never resurrects voided ones.
                let idx = (next() as usize) % cmds.len();
                let keep = if (next() & 1) == 0 {
                    Some(cmds[idx])
                } else {
                    None
                };
                let was_granted = c1_cmd_granted[idx];
                consent.note_write_from_shell("c1", keep);
                c1_cmd_granted = [false; 3];
                if keep.is_some() && was_granted {
                    c1_cmd_granted[idx] = true;
                }
            }
            3 => {
                // Save AllowAlways for notes__save and verify policy::decide pathless_write check (I-8).
                consent
                    .record("p1", "c1", &mcp("save"), Answer::AllowAlways)
                    .unwrap();
                saved_mcp = true;
            }
            4 => {
                // Verify c1_cmd_granted matches Consent::settle exactly.
                for (i, cmd) in cmds.iter().enumerate() {
                    let subj = Subject::Shell {
                        command: (*cmd).into(),
                    };
                    let got = consent.settle(Decision::Ask, "p1", "c1", &subj);
                    let want = if c1_cmd_granted[i] {
                        Decision::Allow
                    } else {
                        Decision::Ask
                    };
                    assert_eq!(got, want, "Suite 7 step={step} cmd={cmd}");
                    // Grants never leak across chats.
                    assert_eq!(
                        consent.settle(Decision::Ask, "p1", "c2", &subj),
                        Decision::Ask
                    );
                }
            }
            _ => {
                // Verify saved MCP grant prompts on pathless call via policy::decide.
                if saved_mcp {
                    let grants = consent.mcp_grants("p1");
                    let servers = vec!["notes".to_string()];
                    let known = std::collections::HashMap::new();
                    let ctx = crate::policy::PolicyContext {
                        root: &root,
                        protected: &[],
                        projects: std::slice::from_ref(&proj_dir),
                        os: crate::shellcheck::ShellOs::Unix,
                        windows_commands: true,
                        user_servers: &servers,
                        mcp_grants: &grants,
                        known_tools: &known,
                        shell_search: None,
                        auto_mode: false,
                        queued_card: false,
                        escalation_pending: false,
                    };
                    let inp = crate::policy::PermissionInput {
                        tool_call_id: "c".into(),
                        session_id: "s".into(),
                        meta_tool: Some(("notes__save".into(), "notes".into())),
                        asking_session: Some("s".into()),
                        working_dir: Some(proj_dir.clone()),
                        raw_input: serde_json::json!({}),
                        ..Default::default()
                    };
                    let dec = crate::policy::decide(&inp, &ctx);
                    assert_eq!(dec.decision, Decision::Ask, "Suite 7 I-8 pathless_write");
                    assert!(!dec.settleable);
                }
            }
        }
    }
}
