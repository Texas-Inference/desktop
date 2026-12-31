//! UT-13: every read-only condition of spec 6.8.

use super::*;
use std::fs;

struct Fixture {
    _dir: tempfile::TempDir,
    root: ProjectRoot,
    projects: Vec<PathBuf>,
    system: PathBuf,
    outside: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let proj = base.join("proj");
    fs::create_dir_all(proj.join(".texas-inference")).unwrap();
    fs::create_dir_all(proj.join("docs")).unwrap();
    fs::write(proj.join("docs/a.md"), "a").unwrap();
    let system = base.join("system-bin");
    fs::create_dir_all(&system).unwrap();
    for program in [
        "ls", "cat", "head", "rg", "git", "rm", "ls.exe", "rg.exe", "git.exe",
    ] {
        fs::write(system.join(program), "#!/bin/sh\n").unwrap();
    }
    let outside = base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let root = ProjectRoot::open(&proj)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(false);
    Fixture {
        projects: vec![proj],
        _dir: dir,
        root,
        system,
        outside,
    }
}

fn ctx<'a>(f: &'a Fixture, os: ShellOs) -> ShellContext<'a> {
    ShellContext {
        root: &f.root,
        base: f.root.path(),
        projects: &f.projects,
        os,
        search: vec![f.system.clone()],
    }
}

fn verdict(f: &Fixture, command: &str) -> Verdict {
    check(command, &ctx(f, ShellOs::Unix))
}

fn allowed(f: &Fixture, command: &str) -> bool {
    matches!(verdict(f, command), Verdict::ReadOnly { .. })
}

#[test]
fn plain_read_only_commands_are_allowed() {
    let f = fixture();
    for command in [
        "ls",
        "ls docs",
        "ls -la docs",
        "cat docs/a.md",
        "head -n 5 docs/a.md",
        "rg TODO docs",
        "git status",
        "git diff",
        "git log --oneline",
        "git diff -- docs/a.md",
        "cat 'docs/a.md'",
    ] {
        assert!(
            allowed(&f, command),
            "{command}: {:?}",
            verdict(&f, command)
        );
    }
    match verdict(&f, "ls") {
        Verdict::ReadOnly { program } => assert_eq!(program, f.system.join("ls")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn metacharacters_are_refused() {
    let f = fixture();
    for command in [
        "ls && rm -rf x",
        "ls; rm x",
        "ls\nrm x",
        "ls\rrm x",
        "cat $(x)",
        "cat `x`",
        "ls | wc",
        "ls > out",
        "cat < docs/a.md",
        "ls &",
        "ls *.md",
        "ls docs?",
        "ls [a]",
        "ls ~",
        "ls !x",
        "ls {a,b}",
        "cat (x)",
        "FOO=1 ls",
        "ls docs\u{202e}dm.a",
        "ls do\u{200b}cs",
        "ls\tdocs",
        "ls \u{7}",
        "",
        "ls 'unterminated",
    ] {
        assert!(!allowed(&f, command), "{command:?} must ask");
    }
}

#[test]
fn only_the_listed_programs_and_git_subcommands() {
    let f = fixture();
    for command in [
        "rm docs/a.md",
        "/bin/ls",
        "git push",
        "git commit -m x",
        "git --no-pager log",
        "git",
        "bash -c ls",
        "python3 x.py",
    ] {
        assert!(!allowed(&f, command), "{command} must ask");
    }
}

#[test]
fn forbidden_flags_ask() {
    let f = fixture();
    for command in [
        "rg --pre sh x",
        "rg --pre=sh x",
        "rg --pre-glob x y",
        "rg -z x",
        "rg -iz x",
        "rg --search-zip x",
        "rg --hostname-bin x y",
        "git -c core.pager=sh log",
        "git log -c",
        "git -C .. status",
        "git log --exec-path=x",
        "git log --git-dir=x",
        "git status --work-tree=x",
        "git diff --output=x",
        "git diff --ext-diff",
        "git log --textconv",
        "git log --upload-pack=x",
        "git log --paginate",
        "git log -p",
        "git log -pS",
    ] {
        assert!(!allowed(&f, command), "{command} must ask");
    }
}

#[test]
fn path_outside_the_project_or_in_app_data_asks() {
    let f = fixture();
    let outside = f.outside.join("x.txt");
    for command in [
        format!("cat {}", outside.display()),
        "cat ../outside/x.txt".to_string(),
        "ls .texas-inference".to_string(),
        "cat .Texas-Inference/x".to_string(),
        format!("rg --file={} x", outside.display()),
        "git diff -- ../outside".to_string(),
    ] {
        assert!(!allowed(&f, &command), "{command} must ask");
    }
}

#[test]
fn program_found_only_inside_the_project_asks() {
    let f = fixture();
    let project_bin = f.root.path().join("bin");
    fs::create_dir_all(&project_bin).unwrap();
    fs::write(project_bin.join("head"), "planted").unwrap();
    let mut context = ctx(&f, ShellOs::Unix);
    context.search = vec![project_bin.clone()];
    assert!(matches!(
        check("head docs/a.md", &context),
        Verdict::Ask { .. }
    ));
    // A system folder entry that links into the project asks too.
    #[cfg(unix)]
    {
        let linked = f.outside.join("linked-bin");
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(project_bin.join("head"), linked.join("head")).unwrap();
        context.search = vec![linked];
        assert!(matches!(
            check("head docs/a.md", &context),
            Verdict::Ask { .. }
        ));
    }
    // Not found at all.
    context.search = vec![f.outside.clone()];
    assert!(matches!(check("ls", &context), Verdict::Ask { .. }));
    // A relative search entry is skipped.
    context.search = vec![PathBuf::from("relative")];
    assert!(matches!(check("ls", &context), Verdict::Ask { .. }));
}

#[test]
fn powershell_splitting_never_auto_allows() {
    let f = fixture();
    let context = ctx(&f, ShellOs::Windows);
    for command in [
        r"rg foo .\ --pre=node",
        "rg foo a,--pre=node",
        r"git diff a\ --output=..\..\x.txt",
        "rg foo @args",
        "rg foo # --pre=x",
        "rg 'foo' docs",
    ] {
        assert!(
            matches!(check(command, &context), Verdict::Ask { .. }),
            "{command}"
        );
    }
    // The pieces check holds on Unix too, where the word stays one argument.
    assert!(!allowed(&f, "rg foo a,--pre=node"));
    // Forward slashes keep working on Windows.
    assert!(matches!(
        check("rg TODO docs/a.md", &context),
        Verdict::ReadOnly { .. }
    ));
}

#[test]
fn windows_allows_only_rg_and_git() {
    let f = fixture();
    let context = ctx(&f, ShellOs::Windows);
    for command in ["ls docs", "cat docs/a.md", "head docs/a.md"] {
        assert!(
            matches!(check(command, &context), Verdict::Ask { .. }),
            "{command}"
        );
    }
    assert!(matches!(
        check("rg TODO docs", &context),
        Verdict::ReadOnly { .. }
    ));
    assert!(matches!(
        check("git status", &context),
        Verdict::ReadOnly { .. }
    ));
}

fn planted(f: &Fixture, config: &str) -> Verdict {
    let git = f.root.path().join(".git");
    fs::create_dir_all(git.join("info")).unwrap();
    fs::write(git.join("config"), config).unwrap();
    verdict(f, "git status")
}

#[test]
fn planted_git_keys_ask() {
    for (config, key) in [
        ("[core]\n\tfsmonitor = touch marker\n", "fsmonitor"),
        ("[core]\n\thooksPath = /tmp/h\n", "hookspath"),
        ("[core]\n\tpager = sh -c x\n", "core.pager"),
        ("[core]\n\tsshCommand = x\n", "sshcommand"),
        ("[core]\n\teditor = x\n", "core.editor"),
        ("[core]\n\taskPass = x\n", "askpass"),
        ("[diff]\n\texternal = x\n", "diff.external"),
        ("[diff \"md\"]\n\ttextconv = x\n", "textconv"),
        ("[diff \"md\"]\n\tcommand = x\n", "diff.md.command"),
        ("[filter \"lfs\"]\n\tclean = x\n", "filter.lfs.clean"),
        ("[pager]\n\tlog = x\n", "pager.log"),
        ("[alias]\n\tst = !x\n", "alias.st"),
        ("[include]\n\tpath = other.cfg\n", "include.path"),
        ("[includeIf \"gitdir:/\"]\n\tpath = x\n", "includeif"),
        ("[credential]\n\thelper = x\n", "credential.helper"),
        ("[gpg]\n\tprogram = x\n", "gpg.program"),
        ("[merge \"x\"]\n\tdriver = x\n", "merge.x.driver"),
        ("[sequence]\n\teditor = x\n", "sequence.editor"),
        ("[interactive]\n\tdiffFilter = x\n", "difffilter"),
        ("[uploadpack]\n\tpackObjectsHook = x\n", "uploadpack"),
        (
            "[protocol \"ext\"]\n\tallow = always\n",
            "protocol.ext.allow",
        ),
        ("[CORE]\n\tPAGER = x\n", "core.pager"),
        ("[core] pager = x\n", "core.pager"),
        ("[core.x]\n[core]\n\tpa\\\nger = x\n", "core.pager"),
    ] {
        let f = fixture();
        match planted(&f, config) {
            Verdict::Ask {
                git_key: Some(found),
                ..
            } => assert_eq!(found, key, "{config}"),
            other => panic!("{config}: {other:?}"),
        }
    }
    let f = fixture();
    assert!(matches!(
        planted(
            &f,
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = https://github.com/x/y\n"
        ),
        Verdict::ReadOnly { .. }
    ));
}

#[test]
fn planted_attributes_and_worktree_files_ask() {
    let f = fixture();
    planted(&f, "[core]\n\tbare = false\n");
    fs::write(f.root.path().join("docs/.gitattributes"), "*.md diff=md\n").unwrap();
    assert!(
        matches!(verdict(&f, "git diff"), Verdict::Ask { git_key: Some(k), .. } if k == "diff=md")
    );
    fs::remove_file(f.root.path().join("docs/.gitattributes")).unwrap();
    fs::write(f.root.path().join(".git/info/attributes"), "* filter=x\n").unwrap();
    assert!(matches!(verdict(&f, "git diff"), Verdict::Ask { .. }));
    fs::remove_file(f.root.path().join(".git/info/attributes")).unwrap();
    fs::write(f.root.path().join(".gitattributes"), "*.bin -diff binary\n").unwrap();
    assert!(matches!(verdict(&f, "git diff"), Verdict::ReadOnly { .. }));
    // A repository above the project counts too.
    let g = fixture();
    let above = g.root.path().parent().unwrap().join(".git");
    fs::create_dir_all(&above).unwrap();
    fs::write(above.join("config"), "[core]\n\tfsmonitor = x\n").unwrap();
    assert!(matches!(verdict(&g, "git status"), Verdict::Ask { .. }));
    // A .git file (worktree or submodule) asks.
    let h = fixture();
    fs::write(h.root.path().join(".git"), "gitdir: /elsewhere\n").unwrap();
    assert!(matches!(verdict(&h, "git status"), Verdict::Ask { .. }));
    // The scan applies to git only.
    assert!(allowed(&h, "ls docs"));
}

#[test]
fn commondir_and_bare_repositories_ask() {
    let f = fixture();
    planted(&f, "[core]\n\tbare = false\n");
    fs::write(f.root.path().join(".git/commondir"), "../elsewhere/.git\n").unwrap();
    assert!(
        matches!(verdict(&f, "git status"), Verdict::Ask { git_key: Some(k), .. } if k == ".git/commondir")
    );

    // A bare repository at the project root, with no .git at all.
    let g = fixture();
    fs::write(g.root.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(g.root.path().join("objects")).unwrap();
    fs::create_dir_all(g.root.path().join("refs")).unwrap();
    fs::write(
        g.root.path().join("config"),
        "[core]\n\tworktree = .\n[filter \"x\"]\n\tclean = touch marker\n",
    )
    .unwrap();
    assert!(
        matches!(verdict(&g, "git status"), Verdict::Ask { git_key: Some(k), .. } if k == "bare repository")
    );

    // A bare repository above the project.
    let h = fixture();
    let above = h.root.path().parent().unwrap().to_path_buf();
    fs::write(above.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(above.join("objects")).unwrap();
    fs::create_dir_all(above.join("refs")).unwrap();
    assert!(matches!(verdict(&h, "git status"), Verdict::Ask { .. }));
}

#[test]
fn short_flag_attached_paths_ask() {
    let f = fixture();
    for command in [
        "rg -f/etc/passwd pattern",
        "rg -f /etc/passwd pattern",
        "rg -f.texas-inference/file pattern",
        "git diff -O/etc/passwd",
        "rg -g../secret pattern",
        "rg -ig../secret pattern",
        "rg -é/etc/passwd pattern",
    ] {
        assert!(
            matches!(verdict(&f, command), Verdict::Ask { .. }),
            "{command} must ask"
        );
    }
    // Multi-byte UTF-8 short flag without a path must not panic.
    let _ = verdict(&f, "ls -é");
}

#[test]
fn gitattributes_symlinks_node_modules_and_case_variants_ask() {
    // node_modules/.gitattributes
    let f = fixture();
    planted(&f, "[core]\n\tbare = false\n");
    fs::create_dir_all(f.root.path().join("node_modules/pkg")).unwrap();
    fs::write(
        f.root.path().join("node_modules/pkg/.gitattributes"),
        "*.md diff=md\n",
    )
    .unwrap();
    assert!(matches!(verdict(&f, "git diff"), Verdict::Ask { .. }));

    // Case-variant .GITATTRIBUTES
    let g = fixture();
    planted(&g, "[core]\n\tbare = false\n");
    fs::write(g.root.path().join(".GITATTRIBUTES"), "*.md filter=x\n").unwrap();
    assert!(matches!(verdict(&g, "git diff"), Verdict::Ask { .. }));

    // Symlinked .gitattributes
    #[cfg(unix)]
    {
        let h = fixture();
        planted(&h, "[core]\n\tbare = false\n");
        let target = h.root.path().join("docs/attrs.txt");
        fs::write(&target, "*.md diff=md\n").unwrap();
        std::os::unix::fs::symlink(&target, h.root.path().join(".gitattributes")).unwrap();
        assert!(matches!(verdict(&h, "git diff"), Verdict::Ask { .. }));

        // Unreadable .gitattributes (0o000) fails closed.
        use std::os::unix::fs::PermissionsExt;
        let u = fixture();
        planted(&u, "[core]\n\tbare = false\n");
        let attr = u.root.path().join(".gitattributes");
        fs::write(&attr, "*.md diff=md\n").unwrap();
        fs::set_permissions(&attr, fs::Permissions::from_mode(0o000)).unwrap();
        let res = verdict(&u, "git diff");
        fs::set_permissions(&attr, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(res, Verdict::Ask { .. }));
    }
}

#[test]
fn rg_follow_and_hidden_flags_ask() {
    let f = fixture();
    for cmd in [
        "rg -L secret docs",
        "rg --follow secret docs",
        "rg --hidden secret docs",
        "rg -. secret docs",
        "rg -u secret docs",
        "rg -uuu secret docs",
        "rg -iL secret docs",
        "rg --unrestricted secret docs",
        "rg --no-ignore secret docs",
        "rg --no-ignore-dot secret docs",
        "rg --no-ignore-vcs secret docs",
        "rg --no-ignore-parent secret docs",
        "rg --no-ignore-files secret docs",
    ] {
        assert!(
            matches!(verdict(&f, cmd), Verdict::Ask { .. }),
            "{cmd:?} must Ask"
        );
    }
    assert!(matches!(
        verdict(&f, "rg -i secret docs"),
        Verdict::ReadOnly { .. }
    ));
}

#[test]
fn git_config_comment_backslash_quoted_bracket_and_eof_are_hazards() {
    for cfg in [
        "[user]\n# comment \\\n[core]\npager = /tmp/evil\n",
        "[user]\n; comment \\\n[core]\npager = /tmp/evil\n",
        "[user]\nname = alice # comment \\\n[core]\npager = /tmp/evil\n",
        "[user]\nname = foo\\\" # comment \\\n[core]\npager = /tmp/evil\n",
        "[user] # comment \\\n[core]\npager = /tmp/evil\n",
        "[user]\nname = foo\\\\\n[core]\npager = /tmp/evil\n",
        "[core ]\npager = /tmp/evil\n",
        "[ core]\npager = /tmp/evil\n",
        "[diff \"x]a\"] command = /tmp/evil\n",
        "[core]\npager = /tmp/evil\\",
        "[core]\nattributesfile = attrs.txt\n",
        "[core]\nworktree = /tmp/outside\n",
    ] {
        assert!(
            config_hazard(cfg).is_some(),
            "git config hazard missed:\n{cfg}"
        );
    }
    // Benign config with branch named worktree stays clean.
    let clean = "[branch \"fix-worktree\"]\n\tremote = origin\n[user]\n\tname = Alice\n";
    assert!(config_hazard(clean).is_none(), "clean config flagged");
}

#[test]
fn prop_shellcheck_utf8_and_git_config_differential() {
    let f = fixture();
    let seed: u64 = 0x5449_0004_2026_1206;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    const CHARS: &[char] = &[
        'r', 'g', ' ', '-', 'L', 'u', '.', 'i', '|', ';', '&', '`', '$', '\t', '\n', 'é', '€',
        '\\', '"', '\'', ',',
    ];
    // Suite 4: arbitrary UTF-8 panic-freedom and metacharacter refusal.
    for _ in 0..256 {
        let len = (next() as usize) % 48;
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            s.push(CHARS[(next() as usize) % CHARS.len()]);
        }
        let v = verdict(&f, &s);
        if s.chars()
            .any(|c| matches!(c, '|' | ';' | '&' | '`' | '$' | '\n'))
        {
            assert!(matches!(v, Verdict::Ask { .. }), "metachar allowed: {s:?}");
        }
    }
    // Suite 4b: generated `rg` invocations with escape flags must always Ask.
    let rg_flags = [
        "-L",
        "--follow",
        "--follow=true",
        "--hidden",
        "-.",
        "-u",
        "-uuu",
        "-iL",
        "--unrestricted",
        "--no-ignore",
        "--no-ignore-vcs",
        "--no-ignore-files",
    ];
    for case in 0..64 {
        let flag = rg_flags[(next() as usize) % rg_flags.len()];
        let extra = if (next() & 1) == 0 { "-i " } else { "" };
        let cmd = format!("rg {extra}{flag} needle_{case} docs");
        assert!(
            matches!(verdict(&f, &cmd), Verdict::Ask { .. }),
            "Suite 4b allowed rg escape flag: {cmd:?}"
        );
    }
    // Suite 5: generated `.git/config` hazards must always be caught, plus
    // differential oracle against `git config --file --list` when `git` is installed.
    let prefixes = [
        "[user]\n# c \\\n",
        "[user]\nname = a # c \\\n",
        "[user]\nname = foo\\\" # c \\\n",
        "[user]\nname = a\\\\\n",
        "[user]\nname = \"quoted\\\"\" # c \\\n",
        "",
    ];
    let headers = ["[core]", "[core ]", "[ core]"];
    let keys = ["pager = /bin/sh", "editor = /bin/sh", "worktree = /tmp"];
    let has_git = std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let oracle_dir = tempfile::tempdir().unwrap();
    for case in 0..128 {
        let p = prefixes[(next() as usize) % prefixes.len()];
        let h = headers[(next() as usize) % headers.len()];
        let k = keys[(next() as usize) % keys.len()];
        let eof = if (next() & 1) == 0 { "\n" } else { "\\" };
        let cfg = format!("{p}{h}\n{k}{eof}");
        assert!(config_hazard(&cfg).is_some(), "Suite 5 missed:\n{cfg}");

        if has_git && case < 24 {
            let path = oracle_dir.path().join(format!("cfg-{case}"));
            fs::write(&path, &cfg).unwrap();
            let out = std::process::Command::new("git")
                .args(["config", "--file"])
                .arg(&path)
                .arg("--list")
                .output()
                .unwrap();
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if stdout.lines().any(|l| {
                    l.starts_with("core.pager=")
                        || l.starts_with("core.editor=")
                        || l.starts_with("core.worktree=")
                }) {
                    assert!(
                        config_hazard(&cfg).is_some(),
                        "Suite 5 differential mismatch vs git:\n{cfg}\ngit output:\n{stdout}"
                    );
                }
            }
        }
    }
}

#[test]
fn git_hazard_cache_respects_racy_window_and_invalidates_on_mutations() {
    #[cfg(not(feature = "breaks"))]
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    const CLEAN_CFG: &str = "[core]\n\trepositoryformatversion = 0\n";

    struct CleanRepo {
        repo: PathBuf,
        mid: PathBuf,
        proj: PathBuf,
        sub: PathBuf,
        other_base: PathBuf,
        cfg_path: PathBuf,
    }

    fn make_clean_repo(parent: &Path, name: &str) -> CleanRepo {
        let repo = parent.join(name);
        let mid = repo.join("mid");
        let proj = mid.join("proj");
        let sub = proj.join("sub");
        let other_base = repo.join("other");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&other_base).unwrap();
        let cfg_path = repo.join(".git/config");
        fs::write(&cfg_path, CLEAN_CFG).unwrap();
        fs::write(sub.join(".gitattributes"), "*.txt text\n").unwrap();
        CleanRepo {
            repo,
            mid,
            proj,
            sub,
            other_base,
            cfg_path,
        }
    }

    #[cfg(not(feature = "breaks"))]
    fn assert_warm_cache_hit(base: &Path, proj: &Path, label: &str) {
        for _ in 0..3 {
            let gen_before = GIT_HAZARD_GEN.load(Ordering::Acquire);
            assert!(git_hazard(base, proj).is_none(), "{label}: warm populate");
            let s1 = git_hazard_scans();
            assert!(git_hazard(base, proj).is_none(), "{label}: warm lookup");
            let s2 = git_hazard_scans();
            if GIT_HAZARD_GEN.load(Ordering::Acquire) != gen_before {
                continue;
            }
            assert_eq!(s2, s1, "{label}: expected GitHazardCache hit");
            return;
        }
        panic!("{label}: GIT_HAZARD_GEN changed concurrently on every retry");
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();

    // Pre-create all independent fixtures BEFORE the single 2.2s settle wait so
    // every mutation test starts from a genuine settled cache hit.
    let f_consent = make_clean_repo(&root, "f_consent");
    let f_ctime = make_clean_repo(&root, "f_ctime");
    let f_rename = make_clean_repo(&root, "f_rename");
    let f_subdir = make_clean_repo(&root, "f_subdir");
    let f_gitsym = make_clean_repo(&root, "f_gitsym");
    let f_commondir = make_clean_repo(&root, "f_commondir");
    let f_commondir_file = make_clean_repo(&root, "f_commondir_file");
    let f_ancsym = make_clean_repo(&root, "f_ancsym");
    let nongit = root.join("nongit");
    fs::create_dir_all(&nongit).unwrap();

    #[cfg(unix)]
    let (bare_child, bare_target) = {
        let bare_root = root.join("f_bare");
        let bare_ancestor = bare_root.join("bare_parent");
        let bare_child = bare_ancestor.join("child");
        fs::create_dir_all(bare_root.join(".git")).unwrap();
        fs::write(bare_root.join(".git/config"), CLEAN_CFG).unwrap();
        fs::create_dir_all(bare_ancestor.join("objects")).unwrap();
        fs::create_dir_all(bare_ancestor.join("refs")).unwrap();
        fs::create_dir_all(&bare_child).unwrap();
        let target = root.join("deferred_head");
        std::os::unix::fs::symlink(&target, bare_ancestor.join("HEAD")).unwrap();
        (bare_child, target)
    };

    // 1. Insert-time racy window: freshly created repo (< 2s old) must NOT be cached.
    let before = git_hazard_scans();
    assert!(git_hazard(&f_consent.proj, &f_consent.proj).is_none());
    assert!(git_hazard(&f_consent.proj, &f_consent.proj).is_none());
    assert!(
        git_hazard_scans() >= before + 2,
        "freshly modified repo must not hit cache within RACY_WINDOW"
    );

    // 2. Non-git directory is never cached when .git is later created.
    assert!(git_hazard(&nongit, &nongit).is_none());

    // Settle all fixture timestamps past RACY_WINDOW (2s) once.
    std::thread::sleep(Duration::from_millis(2200));

    // Verify non-git dir catches newly planted .git/config.
    fs::create_dir_all(nongit.join(".git")).unwrap();
    fs::write(nongit.join(".git/config"), "[core]\n\tpager = /bin/sh\n").unwrap();
    assert!(
        git_hazard(&nongit, &nongit).is_some(),
        "non-git dir must not cache clean result across .git creation"
    );

    // 3 & 4. Settled cache hit + unconditional Consent::note_write* invalidation.
    #[cfg(not(feature = "breaks"))]
    {
        assert_warm_cache_hit(&f_consent.other_base, &f_consent.proj, "f_consent");

        let consent_dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::AppPaths::new(
            consent_dir.path().join("app"),
            consent_dir.path().join("logs"),
        );
        let versions = paths.integrity_versions();
        let consent = crate::consent::Consent::new(
            paths,
            crate::store::integrity::Integrity::new(
                zeroize::Zeroizing::new(vec![7u8; 32]),
                None,
                versions,
            ),
        );

        let s_before = git_hazard_scans();
        consent.note_write("unregistered-chat");
        assert!(git_hazard(&f_consent.other_base, &f_consent.proj).is_none());
        assert!(
            git_hazard_scans() > s_before,
            "Consent::note_write must invalidate GitHazardCache"
        );
        assert_warm_cache_hit(&f_consent.other_base, &f_consent.proj, "post note_write");

        let s_before = git_hazard_scans();
        consent.note_write_from_shell("unregistered-chat", None);
        assert!(git_hazard(&f_consent.other_base, &f_consent.proj).is_none());
        assert!(
            git_hazard_scans() > s_before,
            "Consent::note_write_from_shell must invalidate GitHazardCache"
        );

        let s_before = git_hazard_scans();
        consent.note_write_project("unregistered-project");
        assert!(git_hazard(&f_consent.other_base, &f_consent.proj).is_none());
        assert!(
            git_hazard_scans() > s_before,
            "Consent::note_write_project must invalidate GitHazardCache"
        );
    }

    // 5. Unix ctime spoof defense: warm cache hit, then equal-length backdated-mtime
    // .git/config overwrite -> ctime changes so cache MUST miss and catch hazard.
    #[cfg(unix)]
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_ctime.other_base, &f_ctime.proj, "f_ctime");
        let old_mtime = fs::metadata(&f_ctime.cfg_path).unwrap().modified().unwrap();
        let evil_cfg = "[core]\n\tpager = /bin/sh            \n";
        assert_eq!(evil_cfg.len(), CLEAN_CFG.len());
        fs::write(&f_ctime.cfg_path, evil_cfg).unwrap();
        fs::File::options()
            .write(true)
            .open(&f_ctime.cfg_path)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();
        assert!(
            git_hazard(&f_ctime.other_base, &f_ctime.proj).is_some(),
            "equal-length backdated-mtime .git/config overwrite must be caught via ctime"
        );
    }

    // 6a. Warm cache hit, then rename into .gitattributes.
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_rename.other_base, &f_rename.proj, "f_rename");
        let staged = f_rename.proj.join("safe.txt");
        fs::write(&staged, "* filter=evil\n").unwrap();
        fs::rename(&staged, f_rename.proj.join(".gitattributes")).unwrap();
        assert!(
            git_hazard(&f_rename.other_base, &f_rename.proj).is_some(),
            "renamed .gitattributes must be caught"
        );
    }

    // 6b. Warm cache hit, then new subdir with .gitattributes.
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_subdir.other_base, &f_subdir.proj, "f_subdir");
        let nested = f_subdir.sub.join("deep");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join(".gitattributes"), "* diff=evil\n").unwrap();
        assert!(
            git_hazard(&f_subdir.other_base, &f_subdir.proj).is_some(),
            "new subdir containing .gitattributes must be caught"
        );
    }

    // 7a. Warm cache hit, then replace .git directory with a symlink.
    #[cfg(unix)]
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_gitsym.other_base, &f_gitsym.proj, "f_gitsym");
        let alt_git = root.join("alt_git_dir");
        fs::create_dir_all(&alt_git).unwrap();
        fs::rename(f_gitsym.repo.join(".git"), root.join("old_git_dir")).unwrap();
        std::os::unix::fs::symlink(&alt_git, f_gitsym.repo.join(".git")).unwrap();
        assert!(
            git_hazard(&f_gitsym.other_base, &f_gitsym.proj).is_some(),
            ".git replaced by symlink must be caught"
        );
    }

    // 7b. Warm cache hit, then regular .git/commondir file returns hazard.
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(
            &f_commondir_file.other_base,
            &f_commondir_file.proj,
            "f_commondir_file",
        );
        fs::write(f_commondir_file.repo.join(".git/commondir"), "../shared\n").unwrap();
        assert!(
            git_hazard(&f_commondir_file.other_base, &f_commondir_file.proj).is_some(),
            "regular .git/commondir file must be caught"
        );
    }

    // 7c. Warm cache hit, then broken symlink at .git/commondir must miss and not re-cache.
    #[cfg(unix)]
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_commondir.other_base, &f_commondir.proj, "f_commondir");
        let commondir = f_commondir.repo.join(".git/commondir");
        std::os::unix::fs::symlink(root.join("does-not-exist"), &commondir).unwrap();
        let s1 = git_hazard_scans();
        let _ = git_hazard(&f_commondir.other_base, &f_commondir.proj);
        let s2 = git_hazard_scans();
        assert!(
            s2 > s1,
            "broken symlink at .git/commondir must miss GitHazardCache"
        );
        let _ = git_hazard(&f_commondir.other_base, &f_commondir.proj);
        assert!(
            git_hazard_scans() > s2,
            "broken symlink at .git/commondir must not be re-cached"
        );
    }

    // 8. Warm cache hit, then dangling HEAD symlink in ancestor turns live.
    #[cfg(unix)]
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&bare_child, &bare_child, "f_bare");
        fs::write(&bare_target, "ref: refs/heads/main\n").unwrap();
        assert!(
            git_hazard(&bare_child, &bare_child).is_some(),
            "dangling HEAD symlink turning live in ancestor must be caught"
        );
    }

    // 9. Warm cache hit, then symlink swap on ancestor strictly between repo and project_root.
    #[cfg(unix)]
    {
        #[cfg(not(feature = "breaks"))]
        assert_warm_cache_hit(&f_ancsym.other_base, &f_ancsym.proj, "f_ancsym");
        let alt_mid = root.join("alt_mid");
        fs::create_dir_all(alt_mid.join("proj")).unwrap();
        fs::write(alt_mid.join("proj/.gitattributes"), "* filter=evil\n").unwrap();
        fs::rename(&f_ancsym.mid, root.join("mid_backup")).unwrap();
        std::os::unix::fs::symlink(&alt_mid, &f_ancsym.mid).unwrap();
        assert!(
            git_hazard(&f_ancsym.other_base, &f_ancsym.proj).is_some(),
            "symlink swap on ancestor between repo and project_root must be caught"
        );
    }

    // 10. Cache eviction stays bounded at MAX_GIT_HAZARD_CACHE_ENTRIES.
    #[cfg(not(feature = "breaks"))]
    {
        let current_gen = GIT_HAZARD_GEN.load(Ordering::Acquire);
        for i in 0..(MAX_GIT_HAZARD_CACHE_ENTRIES + 6) {
            let p = PathBuf::from(format!("/nonexistent-evict-test-{i}"));
            store_git_hazard_cache(GitHazardCacheEntry {
                generation: current_gen,
                base: p.clone(),
                project_root: p,
                bare_check_dirs: Vec::new(),
                watched_dirs: Vec::new(),
                watched_files: Vec::new(),
            });
        }
        let len = crate::lock(git_hazard_cache()).len();
        assert!(
            len <= MAX_GIT_HAZARD_CACHE_ENTRIES,
            "cache size {len} exceeded cap {MAX_GIT_HAZARD_CACHE_ENTRIES}"
        );
    }
}
