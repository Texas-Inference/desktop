//! UT-10: the harness env builder.

use super::*;

fn parent() -> Vec<(OsString, OsString)> {
    [
        ("HOME", "/Users/t"),
        ("USER", "t"),
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", "en_US.UTF-8"),
        ("LC_CTYPE", "UTF-8"),
        ("SHELL", "/bin/zsh"),
        ("TERM", "xterm"),
        ("TMPDIR", "/tmp/x"),
        ("GEMINI_API_KEY", "gemini-secret"),
        ("AWS_SECRET_ACCESS_KEY", "aws-secret"),
        ("GH_TOKEN", "gh-secret"),
        ("BASH_ENV", "/tmp/evil.sh"),
        ("NODE_OPTIONS", "--require /tmp/evil.js"),
        ("OPENAI_API_KEY", "parent-openai-key"),
        ("GOOSE_MODE", "auto"),
        ("GOOSE_TOOLSHIM", "true"),
        ("GOOSE_TOOLSHIM_OLLAMA_MODEL", "llama"),
        ("HTTPS_PROXY", "http://corp:8080"),
        ("PATH", "/usr/bin:/bin"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

fn input<'a>(os: Os, token: Option<&'a SecretString>) -> EnvInput<'a> {
    EnvInput {
        os,
        parent: parent(),
        agent_root: PathBuf::from("/app/agent"),
        model_port: 4567,
        model: "ti-large".into(),
        context_length: None,
        log_level: LogLevel::Warn,
        subagent_max_turns: SUBAGENT_MAX_TURNS,
        path_probe: Some(
            "/opt/homebrew/bin::relative/bin:/Users/t/proj/bin:/usr/bin:.:/bin".into(),
        ),
        project_roots: vec![PathBuf::from("/Users/t/proj")],
        bootstrap_handle: None,
        bootstrap_token: token,
    }
}

#[test]
fn parent_secrets_absent() {
    let env = build(&input(Os::MacOs, None));
    for name in [
        "GEMINI_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "GH_TOKEN",
        "BASH_ENV",
        "NODE_OPTIONS",
        "GOOSE_TOOLSHIM",
        "GOOSE_TOOLSHIM_OLLAMA_MODEL",
    ] {
        assert!(!env.contains_key(name), "{name} leaked");
    }
    assert_eq!(
        env["GOOSE_MODE"], "approve",
        "parent GOOSE_MODE=auto is not kept"
    );
    for value in env.values() {
        for secret in [
            "gemini-secret",
            "aws-secret",
            "gh-secret",
            "parent-openai-key",
            "evil",
        ] {
            assert!(!value.contains(secret), "{secret} in {value}");
        }
    }
    // Only allowlisted parent names, plus the names the builder sets.
    assert_eq!(env["HOME"], "/Users/t");
    assert_eq!(env["LC_ALL"], "en_US.UTF-8");
    assert_eq!(env["LC_CTYPE"], "UTF-8");
}

#[test]
fn no_openai_api_key_and_no_token() {
    let token = SecretString::new("model-token-canary-123");
    let env = build(&input(Os::MacOs, Some(&token)));
    assert!(!env.contains_key("OPENAI_API_KEY"));
    for (key, value) in &env {
        assert!(!value.contains("model-token-canary-123"), "token in {key}");
        assert!(!value.contains("parent-openai-key"), "key in {key}");
    }
}

#[test]
fn required_names_and_pinned_models() {
    let env = build(&input(Os::MacOs, None));
    let expect = [
        ("GOOSE_PATH_ROOT", "/app/agent"),
        ("GOOSE_PROVIDER", "openai"),
        ("GOOSE_MODEL", "ti-large"),
        ("GOOSE_SUBAGENT_PROVIDER", "openai"),
        ("GOOSE_SUBAGENT_MODEL", "ti-large"),
        ("OPENAI_BASE_URL", "http://127.0.0.1:4567/v1"),
        ("GOOSE_MODE", "approve"),
        ("GOOSE_DISABLE_KEYRING", "1"),
        ("GOOSE_TELEMETRY_OFF", "1"),
        ("GOOSE_CONTEXT_LIMIT", "128000"),
        ("GOOSE_MAX_TURNS", "200"),
        ("GOOSE_SUBAGENT_MAX_TURNS", "50"),
        ("GOOSE_DEFAULT_EXTENSION_TIMEOUT", "300"),
        ("CONTEXT_FILE_NAMES", "[\".goosehints\",\"AGENTS.md\"]"),
        ("OSV_ENDPOINT", "http://127.0.0.1:1/v1/query"),
        ("GOOSE_SHELL", "/bin/bash"),
        ("RUST_LOG", "warn"),
        ("RUST_BACKTRACE", "1"),
        ("NO_PROXY", "127.0.0.1,localhost,::1"),
        ("no_proxy", "127.0.0.1,localhost,::1"),
    ];
    for (name, value) in expect {
        assert_eq!(env.get(name).map(String::as_str), Some(value), "{name}");
    }
    // Every Goose model name the builder sets has the selected model, and
    // no other model name is set (the model proxy refuses any other).
    for (key, value) in &env {
        if key.starts_with("GOOSE_") && key.contains("MODEL") {
            assert_eq!(value, "ti-large", "{key}");
            assert!(
                ["GOOSE_MODEL", "GOOSE_SUBAGENT_MODEL"].contains(&key.as_str()),
                "{key}"
            );
        }
    }
    let mut with_context = input(Os::MacOs, None);
    with_context.context_length = Some(262_144);
    with_context.log_level = LogLevel::Debug;
    let env = build(&with_context);
    assert_eq!(env["GOOSE_CONTEXT_LIMIT"], "262144");
    assert_eq!(env["RUST_LOG"], "debug");
}

#[test]
fn proxies_point_at_the_closed_port() {
    let env = build(&input(Os::MacOs, None));
    for name in [
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "ALL_PROXY",
        "https_proxy",
        "http_proxy",
        "all_proxy",
    ] {
        assert_eq!(env[name], "http://127.0.0.1:1", "{name}");
    }
}

#[test]
fn path_without_empty_relative_or_in_project_entries() {
    let env = build(&input(Os::MacOs, None));
    assert_eq!(env["PATH"], "/opt/homebrew/bin:/usr/bin:/bin");
    let mut no_probe = input(Os::MacOs, None);
    no_probe.path_probe = None;
    assert_eq!(build(&no_probe)["PATH"], MAC_FALLBACK_PATH);
}

#[test]
fn windows_values() {
    let mut win = input(Os::Windows, None);
    win.parent = [
        ("SystemRoot", r"C:\Windows"),
        (
            "Path",
            r"C:\Windows\System32;;relative;C:\Users\t\proj\bin;C:\Program Files\Git\cmd",
        ),
        ("USERPROFILE", r"C:\Users\t"),
        ("GH_TOKEN", "gh-secret"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect();
    win.project_roots = vec![PathBuf::from(r"C:\Users\t\proj")];
    win.bootstrap_handle = Some(1234);
    let env = build(&win);
    assert_eq!(env["SYSTEMROOT"], r"C:\Windows");
    assert_eq!(
        env["GOOSE_SHELL"],
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    );
    assert_eq!(env["NoDefaultCurrentDirectoryInExePath"], "1");
    assert_eq!(env["TI_BOOTSTRAP_HANDLE"], "1234");
    assert!(!env.contains_key("GH_TOKEN"));
    let path = &env["PATH"];
    assert!(path.contains(r"C:\Windows\System32"));
    assert!(path.contains(r"C:\Program Files\Git\cmd"));
    assert!(!path.contains("relative"));
    assert!(!path.contains(";;"));
    #[cfg(windows)]
    assert!(!path.to_lowercase().contains(r"\proj\bin"));
}

#[test]
fn every_name_is_in_env_names_txt() {
    let listed = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../harness/env-names.txt"
    ))
    .unwrap();
    let names: Vec<&str> = listed
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    let mut win = input(Os::Windows, None);
    win.bootstrap_handle = Some(1);
    for env in [build(&input(Os::MacOs, None)), build(&win)] {
        for key in env.keys() {
            let ok = names.iter().any(|n| match n.strip_suffix('*') {
                Some(prefix) => key.starts_with(prefix),
                None => n == key,
            });
            assert!(ok, "{key} is not in harness/env-names.txt");
        }
    }
}
