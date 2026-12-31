//! Deterministic, zero-dependency property-test suites (RFC-AB267 T02)
//! covering all historical `ti-pathguard` bug classes:
//! - Suite 1: Path containment and symlink-before-`..` resolution vs an
//!   independent component-by-component reference oracle, plus `write_nofollow`.
//! - Suite 2: Windows lexical path normalization (device names, ADS, UNC,
//!   verbatim, trailing dot/space, panic-freedom, and idempotence).
//! - Suite 3: Zone classification (full Unicode case-folding equivalence,
//!   dotfile non-Normal) and Markdown/HTML remote-media detection.
//!
//! Override defaults with `TI_PROPTEST_SEED` (decimal or `0x`-prefixed hex)
//! and `TI_PROPTEST_CASES` (default 512).

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::lexical::windows_lexical;
use crate::zones::{content_rule, fold, is_app_folder, sensitive_rule};
use crate::{Escape, ProjectRoot, contain, same_name, write_nofollow};

const DEFAULT_SEED: u64 = 0x5449_5047_2026_1205;
const DEFAULT_CASES: usize = 512;

fn prop_seed() -> u64 {
    match std::env::var("TI_PROPTEST_SEED") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).unwrap_or(DEFAULT_SEED)
            } else {
                trimmed.parse::<u64>().unwrap_or(DEFAULT_SEED)
            }
        }
        Err(_) => DEFAULT_SEED,
    }
}

fn prop_cases() -> usize {
    std::env::var("TI_PROPTEST_CASES")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_CASES)
}

#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(items.len())]
    }

    fn gen_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn gen_utf8_string(&mut self, max_len: usize) -> String {
        const ALPHABET: &[char] = &[
            'a', 'Z', '0', '9', '.', '/', '\\', ':', '%', '&', '=', '<', '>', '"', '\'', ' ', '\t',
            '\r', '\n', '_', '-', '$', '\u{0000}', '\u{0001}', '\u{00b9}', '\u{00df}', '\u{017f}',
            '\u{212a}', '\u{20ac}', '\u{0301}',
        ];
        let len = self.range(max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            s.push(*self.choose(ALPHABET));
        }
        s
    }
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

/// Independent reference oracle for Suite 1: resolves every existing component
/// on disk using `dunce::canonicalize` without any `missing_depth` caching,
/// then tests whether the resulting path stays inside `root`.
fn reference_is_contained(root: &Path, base: &Path, candidate: &str) -> Result<bool, ()> {
    let joined = base.join(candidate);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() && out.file_name().is_some() {
                    out.pop();
                }
            }
            Component::Normal(name) => {
                out.push(name);
                if let Ok(meta) = fs::symlink_metadata(&out)
                    && (meta.file_type().is_symlink() || is_reparse_oracle(&meta))
                {
                    out = dunce::canonicalize(&out).map_err(|_| ())?;
                }
            }
        }
    }
    // Canonicalize deepest existing ancestor.
    let mut existing = out.as_path();
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if fs::symlink_metadata(existing).is_ok() {
            let mut resolved = dunce::canonicalize(existing).map_err(|_| ())?;
            for part in tail.into_iter().rev() {
                resolved.push(part);
            }
            return Ok(resolved.starts_with(root));
        }
        if let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) {
            tail.push(name);
            existing = parent;
        } else {
            return Ok(out.starts_with(root));
        }
    }
}

#[cfg(windows)]
fn is_reparse_oracle(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_oracle(_meta: &fs::Metadata) -> bool {
    false
}

#[test]
fn prop_containment_matches_reference_oracle() {
    let seed = prop_seed();
    let cases = prop_cases();
    let mut rng = Rng::new(seed);

    let dir = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(dir.path()).unwrap();
    let proj = parent.join("proj");
    let proj_evil = parent.join("proj-evil");
    let outside = parent.join("outside/deep");
    fs::create_dir_all(proj.join("sub")).unwrap();
    fs::create_dir_all(&proj_evil).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(parent.join("outside/secret"), "s").unwrap();
    make_dir_link(&outside, &proj.join("link_out"));
    make_dir_link(&proj.join("sub"), &proj.join("link_sub"));

    let root = ProjectRoot::open(&proj).unwrap();

    // Prefix confusion must always be Outside.
    let sibling = proj_evil.join("file.txt");
    assert!(
        matches!(
            contain(&root, root.path(), sibling.to_str().unwrap()),
            Err(Escape::Outside { .. })
        ),
        "sibling prefix must never be contained"
    );

    // Non-ASCII case lookalikes must never match via `same_name`.
    for (a, b) in [("ss", "\u{00df}"), ("k", "\u{212a}"), ("s", "\u{017f}")] {
        assert!(!same_name(a, b, true), "{a:?} must not match {b:?}");
    }

    const TOKENS: &[&str] = &[
        "sub", "no_such", "link_out", "link_sub", "..", ".", "file.txt",
    ];
    for case in 0..cases {
        let len = 1 + rng.range(6);
        let mut parts = Vec::with_capacity(len);
        // Case 0 tests the canonical missing-prefix regression; cases 1..16
        // randomize prefix depth, link choice, and tail components.
        if case == 0 {
            parts.extend(["no_such", "..", "link_out", "..", "secret"]);
        } else if case < 16 {
            let depth = 1 + rng.range(3);
            parts.extend(std::iter::repeat_n("no_such", depth));
            parts.extend(std::iter::repeat_n("..", depth));
            parts.push(*rng.choose(&["link_out", "link_sub"]));
            parts.push("..");
            parts.push(*rng.choose(&["secret", "file.txt", "sub"]));
        } else {
            for _ in 0..len {
                parts.push(*rng.choose(TOKENS));
            }
        }
        let candidate = parts.join("/");
        let expected = reference_is_contained(root.path(), root.path(), &candidate);
        let actual = contain(&root, root.path(), &candidate);
        match (expected, actual) {
            (Ok(true), Ok(_)) => {}
            (Ok(false), Err(Escape::Outside { .. })) => {}
            (Err(()), Err(_)) => {}
            (exp, act) => panic!(
                "Suite 1 containment mismatch (seed={seed:#x}, case={case}, candidate={candidate:?}): expected={exp:?}, actual={act:?}"
            ),
        }
    }

    // `write_nofollow` must never write through `link_out` into `outside`.
    let escaped = proj.join("link_out").join("pwn.txt");
    assert!(write_nofollow(&escaped, b"bad").is_err());
    assert!(!outside.join("pwn.txt").exists());
}

#[test]
fn prop_windows_lexical_normalization() {
    let seed = prop_seed();
    let cases = prop_cases();
    let mut rng = Rng::new(seed ^ 0x2222);

    const DEVICES: &[&str] = &[
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "CONIN$",
        "CONOUT$",
        "COM0",
        "COM1",
        "COM9",
        "COM\u{00b9}",
        "COM\u{00b2}",
        "COM\u{00b3}",
        "LPT0",
        "LPT1",
        "LPT9",
        "LPT\u{00b9}",
        "LPT\u{00b2}",
        "LPT\u{00b3}",
    ];
    const BAD_PREFIXES: &[&str] = &[
        r"\\?\UNC\srv\sh",
        r"\\.\C:\x",
        r"\??\C:\x",
        r"\\srv\sh",
        r"//srv/sh",
        r"\rootrel",
        r"C:driverel",
    ];

    for case in 0..cases {
        // 1. Panic-freedom and idempotence on arbitrary UTF-8.
        let raw = rng.gen_utf8_string(32);
        if let Ok(norm) = windows_lexical(&raw) {
            assert!(
                !norm.contains('/'),
                "Suite 2 normalized path contains '/' (seed={seed:#x}, case={case}, raw={raw:?}, norm={norm:?})"
            );
            assert_eq!(
                windows_lexical(&norm),
                Ok(norm.clone()),
                "Suite 2 not idempotent (seed={seed:#x}, case={case}, raw={raw:?}, norm={norm:?})"
            );
        }

        // 2. Every device name (random case, optional .ext / trailing space) is refused.
        let dev = *rng.choose(DEVICES);
        let cased: String = dev
            .chars()
            .map(|c| {
                if rng.gen_bool() {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                }
            })
            .collect();
        let suffix = *rng.choose(&["", ".txt", ".md", " ", " .txt", ".tar.gz"]);
        let dev_path = format!(r"C:\proj\{cased}{suffix}");
        assert!(
            windows_lexical(&dev_path).is_err(),
            "Suite 2 accepted device name (seed={seed:#x}, case={case}, path={dev_path:?})"
        );

        // 3. ADS (`:` after drive prefix) is always refused.
        let ads = format!(r"C:\proj\file{case}.txt:stream");
        assert!(
            windows_lexical(&ads).is_err(),
            "Suite 2 accepted ADS (seed={seed:#x}, case={case}, path={ads:?})"
        );

        // 4. Disallowed prefixes are always refused.
        let bad = *rng.choose(BAD_PREFIXES);
        assert!(
            windows_lexical(bad).is_err(),
            "Suite 2 accepted bad prefix (seed={seed:#x}, case={case}, path={bad:?})"
        );
    }
}

#[test]
fn prop_zones_and_content_rules() {
    let seed = prop_seed();
    let cases = prop_cases();
    let mut rng = Rng::new(seed ^ 0x3333);

    const MD_NAMES: &[&str] = &["a.md", "A.MD", "doc.markdown", "page.mdx", "note.mkd"];
    const SCHEMES: &[&str] = &[
        "http://evil.example/p.png",
        "https://evil.example/p.png",
        "HTTP://EVIL.EXAMPLE/p.png",
        "//evil.example/p.png",
        "\\\\evil.example/p.png",
        "%68ttps://evil.example/p.png",
        "%48ttps://evil.example/p.png",
        "%68ttps://evil.example/%ff",
        "%68ttps://evil.example/%€",
        "ht%09tps://evil.example/p.png",
        "ht\ttps://evil.example/p.png",
        "&#104;ttps://evil.example/p.png",
    ];
    const HTML_TEMPLATES: &[&str] = &[
        r#"<img src="URL">"#,
        r#"<img = src="URL">"#,
        r#"<img srcset="URL 2x">"#,
        r#"<source src="URL">"#,
        r#"<svg><image href="URL"></svg>"#,
        r#"<svg><image xlink:href="URL"></svg>"#,
        r#"<video poster="URL"></video>"#,
        r#"<iframe src="URL"></iframe>"#,
        r#"<input type="image" src="URL">"#,
        "> <img\n> src=\"URL\">",
        "![alt](<URL>)",
        "![alt][ref]\n\n[ref]: <URL>",
    ];

    for case in 0..cases {
        // 1. Panic-freedom on arbitrary UTF-8.
        let fuzz = rng.gen_utf8_string(64);
        let _ = content_rule("a.md", &fuzz);
        let _ = sensitive_rule(std::slice::from_ref(&fuzz));
        let _ = is_app_folder(&fuzz);

        // 2. Dotfile invariant: any component starting with '.' is Sensitive.
        let dot = format!(".{}", rng.gen_utf8_string(12));
        assert!(
            sensitive_rule(std::slice::from_ref(&dot)).is_some(),
            "Suite 3 dotfile was Normal (seed={seed:#x}, case={case}, comp={dot:?})"
        );

        // 3. Case-folding invariance for `.texas-inference`.
        let app_variant: String = ".texas-inference"
            .chars()
            .map(|c| {
                if rng.gen_bool() {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        assert!(
            is_app_folder(&app_variant),
            "Suite 3 missed app folder variant (seed={seed:#x}, case={case}, name={app_variant:?})"
        );
        assert_eq!(fold(&app_variant), ".texas-inference");

        // 4. Every remote URL in every Markdown/HTML template is caught.
        let name = *rng.choose(MD_NAMES);
        let url = *rng.choose(SCHEMES);
        let tmpl = *rng.choose(HTML_TEMPLATES);
        let doc = tmpl.replace("URL", url);
        assert!(
            content_rule(name, &doc).is_some(),
            "Suite 3 missed remote media (seed={seed:#x}, case={case}, name={name:?}, doc={doc:?})"
        );
    }

    // 5. Deep `%25` chain fails closed with O(1) stack depth.
    let deep = format!("![x](%{})", "25".repeat(20_000));
    assert!(content_rule("a.md", &deep).is_some());
}
