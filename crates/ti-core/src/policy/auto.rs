//! Auto mode (spec 6.8.1). While a chat's switch is on, the policy settles
//! some calls the default table makes Ask. It never turns a Deny into an
//! Allow, and it never settles an always-asks row.
//!
//! The shell rule is an allowlist (audit B1): a command is auto-allowed only
//! when it is one plain command with no shell syntax at all, its program is
//! not a shell or interpreter, it names no path outside the project, in the
//! app's folder, in `.git` or `.github`, in the Sensitive zone, or with a
//! secret-looking name, and none of the destructive or history-rewriting
//! forms below matches, however abbreviated. Anything the core cannot read
//! is Ask.

use std::path::Path;

use ti_pathguard::{Zone, contain};

use crate::consent::{Decision, Subject};

use super::{PolicyContext, PolicyDecision, ShellProfile};

pub const AUTO_REASON: &str = "Auto-approved (auto mode)";

/// Characters that hide what a command does: controls (newlines included),
/// bidirectional formatting, and zero-width characters (spec 10.2).
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')
}

/// Shell syntax that could run something other than the one plain command
/// the user reads: expansions, subshells, chaining, redirection, history,
/// and Windows variables.
const SYNTAX: [char; 13] = [
    '$', '`', '(', ')', '{', '}', ';', '|', '&', '<', '>', '%', '!',
];

/// Programs that run other code: shells, interpreters with inline code,
/// and wrappers that run their arguments as a command.
fn runs_code(program: &str, args: &[String]) -> bool {
    let has = |flags: &[&str]| {
        args.iter().any(|a| {
            let lower = a.to_ascii_lowercase();
            flags
                .iter()
                .any(|f| lower == *f || lower.starts_with(&format!("{f}=")))
        })
    };
    match program {
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "csh" | "tcsh" | "eval" | "exec"
        | "env" | "xargs" | "nohup" | "sudo" | "doas" | "su" | "source" | "." | "command"
        | "builtin" | "time" | "timeout" | "nice" | "watch" | "strace" | "osascript"
        | "start-process" | "invoke-expression" | "iex" | "invoke-command" | "icm" | "cmd"
        | "pwsh" | "powershell" => true,
        "node" | "nodejs" | "deno" | "bun" => {
            has(&["-e", "--eval", "-p", "--print", "eval", "-r", "--require"])
        }
        "perl" | "ruby" => args.iter().any(|a| {
            a.starts_with('-') && !a.starts_with("--") && (a.contains('e') || a.contains('E'))
        }),
        p if p.starts_with("python") => args
            .iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c')),
        _ => false,
    }
}

/// True when `token` (before any `=`) is a prefix, three characters or
/// more with the dashes, of one of the long options.
fn long_prefix(token: &str, longs: &[&str]) -> bool {
    let name = token.split('=').next().unwrap_or(token);
    name.starts_with("--") && name.len() >= 3 && longs.iter().any(|l| l.starts_with(name))
}

/// A short option cluster (`-rf`) holding any of `letters`.
fn short_cluster(token: &str, letters: &[char]) -> bool {
    token.starts_with('-')
        && !token.starts_with("--")
        && token.chars().skip(1).any(|c| letters.contains(&c))
}

/// Git subcommands auto mode may run. Anything else (an alias among them)
/// asks.
const GIT_SUBCOMMANDS: [&str; 26] = [
    "status",
    "diff",
    "log",
    "show",
    "add",
    "commit",
    "push",
    "pull",
    "fetch",
    "checkout",
    "switch",
    "restore",
    "branch",
    "merge",
    "tag",
    "init",
    "clone",
    "rm",
    "mv",
    "blame",
    "grep",
    "ls-files",
    "rev-parse",
    "remote",
    "describe",
    "shortlog",
];

fn git_asks(args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        if args[i] == "-C" {
            i += 2;
            continue;
        }
        // `-c`, `--config-env`, `--git-dir`, `--work-tree`, `--exec-path`,
        // and any other option before the subcommand.
        return Some("Changes git's configuration or folders");
    }
    let Some(sub) = args.get(i) else {
        return Some("The app could not tell which git command this is");
    };
    let rest = &args[i + 1..];
    if !GIT_SUBCOMMANDS.contains(&sub.as_str()) {
        return Some(
            "Runs a git command auto mode does not run (config, alias, or a history rewrite)",
        );
    }
    let any = |f: &dyn Fn(&str) -> bool| rest.iter().any(|a| f(a));
    match sub.as_str() {
        "commit" if any(&|a| long_prefix(a, &["--amend", "--fixup", "--squash"])) => {
            Some("Rewrites git history")
        }
        "pull" if any(&|a| long_prefix(a, &["--rebase"]) || short_cluster(a, &['r'])) => {
            Some("Rewrites git history")
        }
        "branch"
            if any(&|a| {
                short_cluster(a, &['D', 'f', 'd', 'm', 'M', 'c', 'C'])
                    || long_prefix(a, &["--delete", "--force", "--move", "--copy"])
            }) =>
        {
            Some("Deletes or moves a git branch")
        }
        "tag"
            if any(&|a| {
                short_cluster(a, &['d', 'f']) || long_prefix(a, &["--delete", "--force"])
            }) =>
        {
            Some("Deletes or moves a git tag")
        }
        "push"
            if any(&|a| {
                long_prefix(
                    a,
                    &[
                        "--force",
                        "--force-with-lease",
                        "--force-if-includes",
                        "--mirror",
                        "--delete",
                        "--prune",
                    ],
                ) || short_cluster(a, &['f', 'd'])
                    || a.starts_with('+')
                    || a.contains(":+")
                    || (!a.starts_with('-') && a.starts_with(':'))
            }) =>
        {
            Some("Force-pushes or deletes a remote branch")
        }
        "checkout" | "restore" | "switch"
            if any(&|a| {
                long_prefix(a, &["--force", "--discard-changes"]) || short_cluster(a, &['f'])
            }) =>
        {
            Some("Discards changes")
        }
        "remote"
            if rest
                .first()
                .is_some_and(|a| a != "-v" && a != "show" && a != "get-url") =>
        {
            Some("Changes git remotes")
        }
        _ => None,
    }
}

/// Why auto mode must ask for this program with these arguments.
fn destructive(program: &str, args: &[String]) -> Option<&'static str> {
    match program {
        "rm" | "del" | "erase" | "rd" | "rmdir" | "ri" | "remove-item" => {
            let recursive = args.iter().any(|a| {
                long_prefix(a, &["--recursive", "--force"])
                    || short_cluster(a, &['r', 'R'])
                    || (a.starts_with('-')
                        && a.len() >= 2
                        && "-recurse".starts_with(&a.to_ascii_lowercase()))
                    || a.eq_ignore_ascii_case("/s")
            });
            recursive.then_some("Deletes recursively")
        }
        "find" => args
            .iter()
            .any(|a| {
                matches!(
                    a.as_str(),
                    "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fls"
                )
            })
            .then_some("Deletes or runs commands through find"),
        "rsync" => args
            .iter()
            .any(|a| {
                a.starts_with("--del")
                    || a.starts_with("--remove-source")
                    || a.starts_with("--rsh")
                    || short_cluster(a, &['e'])
            })
            .then_some("Deletes or runs commands through rsync"),
        "git" => git_asks(args),
        "certutil" | "base64" => Some("The command carries encoded content"),
        "chmod" | "chown" | "ln" | "mklink" => Some("Changes permissions or makes links"),
        _ => None,
    }
}

/// True for a path outside the project, `~`, the app's folder, `.git`,
/// `.github`, a Sensitive path, a hard-linked file, or a file whose name
/// suggests secrets.
pub fn names_bad_path(candidate: &str, ctx: &PolicyContext<'_>, base: &Path) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if candidate.starts_with('~') {
        return true;
    }
    let lower = candidate.to_ascii_lowercase().replace('\\', "/");
    if lower
        .split('/')
        .any(|part| matches!(part, ".texas-inference" | ".git" | ".github"))
    {
        return true;
    }
    if crate::store::snapshots::is_secret_name(Path::new(candidate)) {
        return true;
    }
    match contain(ctx.root, base, candidate) {
        Ok(c) => c.zone != Zone::Normal || c.hard_linked,
        Err(_) => true,
    }
}

fn program_of(first: &str) -> String {
    let base = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

/// The reason a command asks in auto mode, paths aside.
pub fn always_asks(command: &str) -> Option<&'static str> {
    if command.chars().any(hidden) {
        return Some("The command has hidden characters");
    }
    if command.chars().any(|c| SYNTAX.contains(&c)) && !ti_break!("auto-allow-syntax") {
        return Some("The command uses shell syntax auto mode never runs");
    }
    let Ok(tokens) = shell_words::split(command) else {
        return Some("The app could not read this command");
    };
    let Some((first, args)) = tokens.split_first() else {
        return Some("The app could not read this command");
    };
    if first.contains('=') {
        return Some("The command sets variables");
    }
    let program = program_of(first);
    if runs_code(&program, args) {
        return Some("Runs a shell or interpreter with code auto mode cannot read");
    }
    if matches!(
        program.as_str(),
        "cd" | "pushd" | "popd" | "chdir" | "set-location" | "sl"
    ) && (args.len() != 1 || args[0] == "-" || args[0].starts_with('~'))
    {
        return Some("Changes to a folder outside the project");
    }
    destructive(&program, args)
}

/// The always-asks reason of a command under auto mode, or `None` when the
/// allowlist accepts it. `base` is its working folder (inside the project).
pub fn ask_reason(command: &str, ctx: &PolicyContext<'_>, base: &Path) -> Option<&'static str> {
    if let Some(reason) = always_asks(command) {
        return Some(reason);
    }
    let tokens = shell_words::split(command).ok()?;
    let (first, args) = tokens.split_first()?;
    if first.contains(['/', '\\']) && names_bad_path(first, ctx, base) {
        return Some("Names a path outside the project or a protected path");
    }
    for arg in args {
        let mut candidates = vec![arg.as_str()];
        if let Some((_, value)) = arg.split_once('=') {
            candidates.push(value);
        }
        for candidate in candidates {
            if candidate.starts_with('-') {
                continue;
            }
            if names_bad_path(candidate, ctx, base) {
                return Some("Names a path outside the project or a protected path");
            }
        }
    }
    None
}

/// Settles an Ask under auto mode, or returns `None` to keep it Ask.
pub fn settle(
    decision: &PolicyDecision,
    ctx: &PolicyContext<'_>,
    working_dir_known: bool,
    paths: &[String],
) -> Option<PolicyDecision> {
    if decision.decision != Decision::Ask || ctx.queued_card || ctx.escalation_pending {
        return None;
    }
    match &decision.subject {
        Subject::Shell { command } => {
            if !working_dir_known || decision.git_key.is_some() {
                return None;
            }
            if ask_reason(command, ctx, ctx.root.path()).is_some() {
                return None;
            }
            let mut settled = decision.clone();
            settled.decision = Decision::Allow;
            settled.reason = AUTO_REASON.into();
            settled.shell_profile = Some(ShellProfile::Approved);
            settled.auto_mode = true;
            Some(settled)
        }
        Subject::McpTool { .. } => {
            if !decision.settleable
                || paths.is_empty()
                || paths
                    .iter()
                    .any(|p| names_bad_path(p, ctx, ctx.root.path()))
            {
                return None;
            }
            let mut settled = decision.clone();
            settled.decision = Decision::Allow;
            settled.reason = AUTO_REASON.into();
            settled.auto_mode = true;
            Some(settled)
        }
        _ => None,
    }
}
