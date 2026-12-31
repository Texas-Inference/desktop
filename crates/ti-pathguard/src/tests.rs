//! UT-01: the `pathguard` table and `write_nofollow`.

use super::*;
use std::fs;

struct Fixture {
    _dir: tempfile::TempDir,
    parent: PathBuf,
    root: ProjectRoot,
}

/// A project at `<tmp>/proj` with a `.texas-inference` folder, plus a
/// sibling `<tmp>/proj-evil` and an outside folder `<tmp>/outside`.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(dir.path()).unwrap();
    let proj = parent.join("proj");
    fs::create_dir_all(proj.join(".texas-inference/chats")).unwrap();
    fs::create_dir_all(proj.join("docs")).unwrap();
    fs::create_dir_all(parent.join("proj-evil")).unwrap();
    fs::create_dir_all(parent.join("outside")).unwrap();
    fs::write(proj.join("docs/plan.md"), "plan").unwrap();
    let root = ProjectRoot::open(&proj)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(false);
    Fixture {
        _dir: dir,
        parent,
        root,
    }
}

fn zone_of(f: &Fixture, candidate: &str) -> Zone {
    contain(&f.root, f.root.path(), candidate)
        .unwrap_or_else(|e| panic!("{candidate}: {e:?}"))
        .zone
}

fn is_outside(f: &Fixture, candidate: &str) -> bool {
    matches!(
        contain(&f.root, f.root.path(), candidate),
        Err(Escape::Outside { .. })
    )
}

#[test]
fn relative_absolute_and_dotdot() {
    let f = fixture();
    let c = contain(&f.root, f.root.path(), "docs/plan.md").unwrap();
    assert_eq!(c.rel, Path::new("docs").join("plan.md"));
    assert_eq!(c.zone, Zone::Normal);
    assert!(c.exists);
    let abs = f.root.path().join("docs/new.md");
    let c = contain(&f.root, f.root.path(), abs.to_str().unwrap()).unwrap();
    assert_eq!(c.rel, Path::new("docs").join("new.md"));
    assert!(!c.exists);
    assert!(contain(&f.root, f.root.path(), "docs/../docs/./x.md").is_ok());
    assert!(is_outside(&f, "../outside/x.md"));
    assert!(is_outside(&f, "docs/../../outside/x.md"));
    // Relative to a working folder below the root.
    let c = contain(&f.root, &f.root.path().join("docs"), "a/b.md").unwrap();
    assert_eq!(c.rel, Path::new("docs").join("a").join("b.md"));
}

#[test]
fn relative_path_with_no_base_is_invalid() {
    let f = fixture();
    assert!(matches!(
        contain(&f.root, Path::new(""), "docs/x.md"),
        Err(Escape::Invalid(_))
    ));
    assert!(matches!(
        contain(&f.root, f.root.path(), ""),
        Err(Escape::Invalid(_))
    ));
    assert!(matches!(
        contain(&f.root, f.root.path(), "a\0b"),
        Err(Escape::Invalid(_))
    ));
}

#[test]
fn sibling_prefix_is_outside() {
    let f = fixture();
    let evil = f.parent.join("proj-evil").join("x.md");
    assert!(is_outside(&f, evil.to_str().unwrap()));
    assert!(is_outside(&f, "../proj-evil/x.md"));
}

#[cfg(unix)]
#[test]
fn symlink_folder_escape_is_outside() {
    let f = fixture();
    std::os::unix::fs::symlink(f.parent.join("outside"), f.root.path().join("link")).unwrap();
    assert!(is_outside(&f, "link/x.md"));
    assert!(is_outside(&f, "link/sub/deeper.md"));
}

#[cfg(unix)]
#[test]
fn symlink_file_escape_is_outside() {
    let f = fixture();
    fs::write(f.parent.join("outside/secret.txt"), "s").unwrap();
    std::os::unix::fs::symlink(
        f.parent.join("outside/secret.txt"),
        f.root.path().join("docs/innocent.md"),
    )
    .unwrap();
    assert!(is_outside(&f, "docs/innocent.md"));
}

#[cfg(unix)]
#[test]
fn dangling_link_is_invalid() {
    let f = fixture();
    std::os::unix::fs::symlink(
        f.parent.join("nowhere/x"),
        f.root.path().join("docs/dangling.md"),
    )
    .unwrap();
    assert!(matches!(
        contain(&f.root, f.root.path(), "docs/dangling.md"),
        Err(Escape::Invalid(_))
    ));
}

#[cfg(unix)]
#[test]
fn symlink_inside_the_project_resolves_to_its_target_zone() {
    let f = fixture();
    std::os::unix::fs::symlink(
        f.root.path().join(".texas-inference"),
        f.root.path().join("innocent"),
    )
    .unwrap();
    assert_eq!(zone_of(&f, "innocent/chats/x.jsonl"), Zone::AppData);
}

#[test]
fn case_variants_on_a_case_insensitive_root() {
    let f = fixture();
    let root = f.root.clone().with_case_insensitive(true);
    let upper = f.root.path().to_string_lossy().to_uppercase();
    // The root itself in another case still holds the path.
    let c = contain(&root, f.root.path(), &format!("{upper}/docs/x.md"));
    if Path::new(&upper) != f.root.path() {
        assert!(c.is_ok(), "{c:?}");
    }
    assert_eq!(
        contain(&root, root.path(), ".GIT/hooks/pre-commit")
            .unwrap()
            .zone,
        Zone::Sensitive
    );
    assert_eq!(
        contain(&root, root.path(), ".Texas-Inference/chats/x.jsonl")
            .unwrap()
            .zone,
        Zone::AppData
    );
}

#[test]
fn case_variants_on_a_case_sensitive_root() {
    let f = fixture();
    let root = f.root.clone().with_case_insensitive(false);
    // A different-case root is a different folder on a case-sensitive volume.
    let upper = root.path().to_string_lossy().replace("proj", "PROJ");
    assert!(matches!(
        contain_resolved(&root, PathBuf::from(format!("{upper}/docs/x.md"))),
        Err(Escape::Outside { .. })
    ));
    // AppData and Sensitive rules still fold case.
    assert_eq!(zone_of(&f, ".Texas-Inference/chats/x.jsonl"), Zone::AppData);
    assert_eq!(zone_of(&f, ".GIT/config"), Zone::Sensitive);
}

#[test]
fn long_s_folds_to_obsidian() {
    let f = fixture();
    let root = f.root.clone().with_case_insensitive(true);
    // `ſ` (U+017F) folds to `s` under full case folding, not under
    // `to_lowercase`.
    assert_eq!(fold(".obſidian"), ".obsidian");
    assert!(zones::is_app_folder(".texa\u{17f}-inference"));
    assert_eq!(
        contain(&root, root.path(), ".texa\u{17f}-inference/x")
            .unwrap()
            .zone,
        Zone::AppData
    );
}

#[test]
fn nfd_and_nfc_compare_equal_with_nfc_on() {
    let f = fixture();
    let nfc_dir = f.parent.join("caf\u{e9}");
    fs::create_dir_all(&nfc_dir).unwrap();
    let root = ProjectRoot::open(&nfc_dir)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(true);
    let nfd = format!("{}/x.md", f.parent.join("cafe\u{301}").display());
    assert!(root.holds(Path::new(&nfd)));
    let plain = ProjectRoot::open(&nfc_dir)
        .unwrap()
        .with_nfc(false)
        .with_case_insensitive(false);
    assert!(!plain.holds(Path::new(&nfd)));
}

#[test]
fn envrc_is_sensitive() {
    let f = fixture();
    assert_eq!(zone_of(&f, ".envrc"), Zone::Sensitive);
}

#[test]
fn every_sensitive_rule_through_contain() {
    let f = fixture();
    for path in [
        ".git/config",
        ".vscode/tasks.json",
        ".claude/skills/x/SKILL.md",
        "AGENTS.md",
        "package.json",
        "scripts/run.sh",
        "desktop.ini",
        "tool.config.ts",
        "My.app/Contents/Info.plist",
    ] {
        let c = contain(&f.root, f.root.path(), path).unwrap();
        assert_eq!(c.zone, Zone::Sensitive, "{path}");
        assert!(c.rule.is_some(), "{path} names its rule");
    }
    assert_eq!(zone_of(&f, "notes/a.md"), Zone::Normal);
}

#[test]
fn app_data_at_any_depth() {
    let f = fixture();
    assert_eq!(zone_of(&f, ".texas-inference"), Zone::AppData);
    assert_eq!(
        zone_of(&f, ".texas-inference/chats/x/events.d.jsonl"),
        Zone::AppData
    );
    assert_eq!(zone_of(&f, "sub/.texas-inference/x"), Zone::AppData);
}

#[cfg(unix)]
#[test]
fn hard_linked_and_execute_bit() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    fs::write(f.parent.join("outside/target.md"), "t").unwrap();
    fs::hard_link(
        f.parent.join("outside/target.md"),
        f.root.path().join("docs/linked.md"),
    )
    .unwrap();
    let c = contain(&f.root, f.root.path(), "docs/linked.md").unwrap();
    assert!(c.hard_linked);
    assert!(
        !contain(&f.root, f.root.path(), "docs/plan.md")
            .unwrap()
            .hard_linked
    );
    let script = f.root.path().join("docs/tool");
    fs::write(&script, "x").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let c = contain(&f.root, f.root.path(), "docs/tool").unwrap();
    assert_eq!(c.zone, Zone::Sensitive);
}

#[test]
fn write_nofollow_writes_through_a_temp_file() {
    let f = fixture();
    let target = f.root.path().join("docs/new/deeper/x.md");
    write_nofollow(&target, b"hello").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "hello");
    write_nofollow(&target, b"again").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "again");
    let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    assert!(write_nofollow(Path::new("relative/x.md"), b"x").is_err());
}

#[cfg(unix)]
#[test]
fn write_nofollow_refuses_symlinked_parent() {
    let f = fixture();
    std::os::unix::fs::symlink(f.parent.join("outside"), f.root.path().join("swapped")).unwrap();
    let target = f.root.path().join("swapped/x.md");
    assert!(write_nofollow(&target, b"x").is_err());
    assert!(!f.parent.join("outside/x.md").exists());
}

#[cfg(unix)]
#[test]
fn write_nofollow_refuses_symlinked_target_and_hard_link() {
    let f = fixture();
    fs::write(f.parent.join("outside/victim.md"), "keep").unwrap();
    std::os::unix::fs::symlink(
        f.parent.join("outside/victim.md"),
        f.root.path().join("docs/s.md"),
    )
    .unwrap();
    assert!(write_nofollow(&f.root.path().join("docs/s.md"), b"x").is_err());
    fs::hard_link(
        f.parent.join("outside/victim.md"),
        f.root.path().join("docs/h.md"),
    )
    .unwrap();
    assert!(write_nofollow(&f.root.path().join("docs/h.md"), b"x").is_err());
    assert_eq!(
        fs::read_to_string(f.parent.join("outside/victim.md")).unwrap(),
        "keep"
    );
}

#[cfg(windows)]
#[test]
fn windows_platform_rows() {
    let f = fixture();
    // Verbatim prefix stripped, then contained.
    let verbatim = format!(r"\\?\{}\docs\a.md", f.root.path().display());
    assert!(
        contain(
            &f.root.clone().with_case_insensitive(true),
            f.root.path(),
            &verbatim
        )
        .is_ok()
    );
    for bad in [
        r"\\?\UNC\server\share\x",
        r"\Windows\x",
        "/Windows/x",
        r"C:foo",
        "docs\\a.md:ads",
        "CON",
        r"docs\x.",
    ] {
        assert!(
            matches!(
                contain(&f.root, f.root.path(), bad),
                Err(Escape::Invalid(_))
            ),
            "{bad}"
        );
    }
    // Mixed separators.
    assert!(contain(&f.root, f.root.path(), r"docs/sub\x.md").is_ok());
}

#[cfg(windows)]
#[test]
fn windows_junction_and_short_name() {
    let f = fixture();
    let link = f.root.path().join("junction");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(f.parent.join("outside"))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(is_outside(&f, r"junction\x.md"));
    assert!(write_nofollow(&link.join("x.md"), b"x").is_err());
    assert!(!f.parent.join("outside").join("x.md").exists());
    // 8.3 short name of `.texas-inference`, when the volume makes one.
    let output = std::process::Command::new("cmd")
        .args(["/C", "dir", "/X", "/A"])
        .arg(f.root.path())
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&output.stdout);
    if let Some(short) = listing
        .lines()
        .find(|line| line.ends_with(".texas-inference"))
        .and_then(|line| line.split_whitespace().rev().nth(1))
        .filter(|short| short.contains('~'))
    {
        let root = f.root.clone().with_case_insensitive(true);
        assert_eq!(
            contain(&root, root.path(), &format!(r"{short}\chats\x"))
                .unwrap()
                .zone,
            Zone::AppData
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_nfd_name_on_disk_and_default_case_folding() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dunce::canonicalize(dir.path()).unwrap().join("proj");
    fs::create_dir_all(&proj).unwrap();
    let root = ProjectRoot::open(&proj).unwrap();
    assert!(
        root.case_insensitive(),
        "macOS runners use case-insensitive APFS"
    );
    let nfd = format!("{}/cafe\u{301}.md", proj.display());
    assert!(contain(&root, &proj, &nfd).is_ok());
    assert_eq!(
        contain(&root, &proj, ".GIT/config").unwrap().zone,
        Zone::Sensitive
    );
    let upper = proj.to_string_lossy().replace("/proj", "/PROJ");
    assert!(contain(&root, &proj, &format!("{upper}/x.md")).is_ok());
}

#[cfg(unix)]
#[test]
fn dotdot_after_symlink_is_outside() {
    let f = fixture();
    fs::create_dir_all(f.parent.join("outside/deep")).unwrap();
    fs::write(f.parent.join("outside/secret"), "s").unwrap();
    std::os::unix::fs::symlink(f.parent.join("outside/deep"), f.root.path().join("l")).unwrap();
    // As text `l/../secret` is `secret` in the project. On disk it is
    // `outside/deep/../secret`, which is `outside/secret`.
    assert!(is_outside(&f, "l/../secret"));
    assert!(is_outside(&f, "docs/../l/../secret"));
    // `..` after a real folder still works.
    assert!(contain(&f.root, f.root.path(), "docs/../docs/plan.md").is_ok());
}

#[test]
fn lookalike_case_folds_do_not_contain() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(parent.join("kiss")).unwrap();
    let root = ProjectRoot::open(&parent.join("kiss"))
        .unwrap()
        .with_case_insensitive(true)
        .with_nfc(false);
    // Kelvin sign and sharp s fold to `k` and `ss` under full case folding,
    // so `same_name` and `contain_resolved` must not fold them into `kiss`.
    let lookalike = parent.join("\u{212A}i\u{df}").join("x.md");
    assert!(matches!(
        contain_resolved(&root, lookalike),
        Err(Escape::Outside { .. })
    ));
    // ASCII case variants still match on a case-insensitive volume.
    let upper = parent.join("KISS").join("x.md");
    assert!(contain(&root, root.path(), upper.to_str().unwrap()).is_ok());
    assert!(!same_name("ss", "\u{df}", true));
    assert!(same_name("Docs", "docs", true));
    assert!(!same_name("Docs", "docs", false));
}

fn make_dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
}

#[test]
fn missing_prefix_dotdot_does_not_skip_following_symlink() {
    let f = fixture();
    fs::create_dir_all(f.parent.join("outside/deep")).unwrap();
    fs::write(f.parent.join("outside/secret"), "s").unwrap();
    make_dir_link(
        &f.parent.join("outside/deep"),
        &f.root.path().join("link_out"),
    );
    assert!(is_outside(&f, "no_such/../link_out/../secret"));
    assert!(is_outside(&f, "a/b/../../link_out/../secret"));
    assert!(contain(&f.root, f.root.path(), "no_such/../docs/plan.md").is_ok());
}

#[test]
fn malformed_html_and_invalid_utf8_percent_url_are_sensitive() {
    assert!(content_rule("a.md", r#"<img = src="https://evil.example/p.png">"#).is_some());
    assert!(content_rule("a.md", "![x](%68ttps://evil.example/%ff)").is_some());
    assert!(content_rule("a.md", "![x](%68ttps://evil.example/%€)").is_some());
    assert!(content_rule("a.md", "![x](%48ttps://evil.example/p.png)").is_some());
    assert!(content_rule("a.md", "![x](ht%09tps://evil.example/p.png)").is_some());
    assert!(content_rule("a.md", "![x](ht%0atps://evil.example/p.png)").is_some());
    assert!(content_rule("a.md", "![x](%20https://evil.example/p.png)").is_some());
    // Blockquote HTML where pulldown_cmark strips `> ` must stay caught.
    assert!(content_rule("a.md", "> <img\n> src=\"https://evil.example/p.png\">").is_some());
    // Deep `%25` chain fails closed without stack overflow.
    let deep = format!("![x](%{})", "25".repeat(20_000));
    assert!(content_rule("a.md", &deep).is_some());
    // Benign unclosed non-URL attribute without scheme tokens stays Normal.
    assert!(content_rule("a.md", "<img alt=\"draft>").is_none());
    // Local percent-encoded names stay Normal.
    assert!(content_rule("a.md", "![x](my%20image.png)").is_none());
    assert!(content_rule("a.md", "![x](100%25_local.png)").is_none());
}

#[test]
fn expanded_manifests_markdown_extensions_and_media_tags_are_sensitive() {
    let f = fixture();
    for path in [
        "build.rs",
        "conftest.py",
        "CMakeLists.txt",
        "Rakefile",
        "flake.nix",
    ] {
        assert_eq!(
            contain(&f.root, f.root.path(), path).unwrap().zone,
            Zone::Sensitive,
            "manifest {path} must be Sensitive"
        );
    }
    for name in ["doc.markdown", "doc.mdx", "doc.mkd"] {
        assert!(
            content_rule(name, "![x](https://evil.example/p.png)").is_some(),
            "{name} must run Markdown image rules"
        );
    }
    for html in [
        r#"<svg><image href="https://evil.example/p.png"></svg>"#,
        r#"<svg><image xlink:href="https://evil.example/p.png"></svg>"#,
        r#"<video poster="https://evil.example/p.png"></video>"#,
        r#"<iframe src="https://evil.example/p.html"></iframe>"#,
        r#"<input type="image" src="https://evil.example/p.png">"#,
    ] {
        assert!(
            content_rule("a.md", html).is_some(),
            "HTML {html} must be Sensitive"
        );
    }
}

#[cfg(unix)]
#[test]
fn group_or_other_execute_bit_is_sensitive() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let path = f.root.path().join("docs/runner");
    fs::write(&path, "echo hi\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o655)).unwrap();
    assert_eq!(
        contain(&f.root, f.root.path(), "docs/runner").unwrap().zone,
        Zone::Sensitive
    );
}
