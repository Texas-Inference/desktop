//! Read-only shell commands (spec 6.8, BE-4). A `shell` call is auto-allowed
//! only when all six conditions hold. Anything else is an Ask.

use std::collections::{HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use ti_pathguard::{ProjectRoot, Zone, contain};

/// Characters that make a command more than one simple command, or expand.
const FORBIDDEN: [char; 21] = [
    '\n', '\r', ';', '&', '|', '<', '>', '$', '`', '(', ')', '{', '}', '*', '?', '[', ']', '~',
    '!', '\t', '\0',
];

const UNIX_PROGRAMS: [&str; 5] = ["ls", "cat", "head", "rg", "git"];
/// On Windows `ls`, `cat`, and `head` are PowerShell aliases, not programs.
const WINDOWS_PROGRAMS: [&str; 2] = ["rg", "git"];
const GIT_SUBCOMMANDS: [&str; 3] = ["status", "diff", "log"];
const RG_FORBIDDEN: [&str; 7] = [
    "--pre",
    "--pre-glob",
    "-z",
    "--search-zip",
    "--hostname-bin",
    "-f",
    "--file",
];
/// Flags that let `rg` follow symlinks outside the project or descend into
/// hidden/ignored `.texas-inference` app data.
const RG_ESCAPE_FLAGS: [&str; 10] = [
    "-L",
    "--follow",
    "--hidden",
    "-.",
    "-u",
    "--unrestricted",
    "--no-ignore",
    "--no-ignore-dot",
    "--no-ignore-vcs",
    "--no-ignore-parent",
];
const GIT_FORBIDDEN: [&str; 12] = [
    "-c",
    "-C",
    "--exec-path",
    "--git-dir",
    "--work-tree",
    "--output",
    "--ext-diff",
    "--textconv",
    "--upload-pack",
    "--paginate",
    "-p",
    "-O",
];
/// Characters PowerShell 5.1 reads differently from a POSIX shell.
const POWERSHELL_SPECIAL: [char; 17] = [
    '\\', ',', '@', '#', '\'', '"', '`', '$', ';', '(', ')', '{', '}', '<', '>', '|', '&',
];

/// The pieces a word could split into under another shell's rules (commas,
/// backslashes, and blanks), checked as well as the word itself.
fn pieces(word: &str) -> Vec<&str> {
    let mut out = vec![word];
    if !ti_break!("shellcheck-windows-split") {
        out.extend(
            word.split([',', '\\', ' ', '\t'])
                .filter(|piece| !piece.is_empty() && *piece != word),
        );
    }
    out
}

/// The macOS (and Linux CI) folders searched for the program.
pub const UNIX_SEARCH: [&str; 4] = ["/usr/bin", "/bin", "/opt/homebrew/bin", "/usr/local/bin"];

/// Git config keys that can run a program or change what runs (spec 6.8
/// condition 6). `*` stands for one subsection name.
const GIT_KEYS: [&str; 23] = [
    "core.fsmonitor",
    "core.hookspath",
    "core.pager",
    "core.sshcommand",
    "core.editor",
    "core.askpass",
    "core.attributesfile",
    "core.worktree",
    "diff.external",
    "diff.*.textconv",
    "diff.*.command",
    "filter.*",
    "pager.*",
    "alias.*",
    "include.*",
    "includeif.*",
    "credential.*",
    "gpg.*",
    "merge.*.driver",
    "sequence.editor",
    "interactive.difffilter",
    "uploadpack.*",
    "protocol.*",
];

/// Key names distinctive enough to refuse on sight in the raw text, so a
/// config the parser reads differently from git still asks.
const RAW_MARKERS: [&str; 9] = [
    "fsmonitor",
    "hookspath",
    "sshcommand",
    "askpass",
    "attributesfile",
    "textconv",
    "difffilter",
    "uploadpack",
    "includeif",
];

/// Most entries walked when looking for `.gitattributes` files.
pub const ATTRIBUTE_WALK_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellOs {
    Unix,
    Windows,
}

impl ShellOs {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }
}

/// What the check needs to know.
pub struct ShellContext<'a> {
    pub root: &'a ProjectRoot,
    /// The session's working folder (always the project root, spec 6.8).
    pub base: &'a Path,
    /// Canonical roots of every registered project.
    pub projects: &'a [PathBuf],
    pub os: ShellOs,
    /// Folders searched for the program, in order.
    pub search: Vec<PathBuf>,
}

impl<'a> ShellContext<'a> {
    /// The search folders of spec 6.8 condition 5 for this OS.
    pub fn new(root: &'a ProjectRoot, base: &'a Path, projects: &'a [PathBuf]) -> Self {
        let os = ShellOs::current();
        let search = match os {
            ShellOs::Unix => UNIX_SEARCH.iter().map(PathBuf::from).collect(),
            ShellOs::Windows => std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
        };
        Self {
            root,
            base,
            projects,
            os,
            search,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Auto-allowed. `program` is the resolved absolute path.
    ReadOnly { program: PathBuf },
    /// Ask. `git_key` names the planted git key when that is the reason.
    Ask {
        reason: String,
        git_key: Option<String>,
    },
}

fn ask(reason: impl Into<String>) -> Verdict {
    Verdict::Ask {
        reason: reason.into(),
        git_key: None,
    }
}

fn is_formatting(c: char) -> bool {
    matches!(c,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        | '\u{061c}' | '\u{feff}' | '\u{2028}' | '\u{2029}')
}

/// Spec 6.8 conditions 1 to 6.
pub fn check(command: &str, ctx: &ShellContext<'_>) -> Verdict {
    // 1. One simple command with no metacharacters.
    let allow_pipe = ti_break!("shellcheck-allow-pipe");
    if let Some(c) = command.chars().find(|c| {
        (FORBIDDEN.contains(c) && !(allow_pipe && *c == '|')) || c.is_control() || is_formatting(*c)
    }) {
        return ask(format!("the command contains {c:?}"));
    }
    // PowerShell 5.1 does not split like a POSIX shell: `\` is not an
    // escape, `,` builds arrays, `@` splats, `#` starts a comment, and the
    // quotes and backtick follow other rules. A command with any of these
    // characters is never auto-allowed on Windows.
    let windows_split = ti_break!("shellcheck-windows-split");
    if ctx.os == ShellOs::Windows
        && !windows_split
        && let Some(c) = command.chars().find(|c| POWERSHELL_SPECIAL.contains(c))
    {
        return ask(format!(
            "the command contains {c:?}, which PowerShell reads differently"
        ));
    }
    let Ok(words) = shell_words::split(command) else {
        return ask("the command does not split into words");
    };
    let Some(program) = words.first() else {
        return ask("empty command");
    };
    if program.contains('=') {
        return ask("the command sets a variable");
    }
    // 2. The program list.
    let allowed: &[&str] = match ctx.os {
        ShellOs::Unix => &UNIX_PROGRAMS,
        ShellOs::Windows => &WINDOWS_PROGRAMS,
    };
    if !allowed.contains(&program.as_str()) {
        return ask(format!("`{program}` is not a read-only command"));
    }
    let args = &words[1..];
    if program == "git"
        && !args
            .first()
            .is_some_and(|sub| GIT_SUBCOMMANDS.contains(&sub.as_str()))
    {
        return ask("only git status, git diff, and git log run without a prompt");
    }
    // 3. Forbidden flags.
    if let Some(flag) = forbidden_flag(program, args) {
        return ask(format!("the flag `{flag}` can run other programs"));
    }
    // 4. Every path argument inside the project and not in AppData.
    let skip_short_flag_paths = ti_break!("shellcheck-short-flag-path");
    let mut path_args = Vec::new();
    for arg in args
        .iter()
        .skip(usize::from(program == "git"))
        .flat_map(|arg| pieces(arg))
    {
        if arg.starts_with('-') {
            if let Some((_, value)) = arg.split_once('=') {
                if !value.is_empty() {
                    path_args.push(value);
                }
            } else if !skip_short_flag_paths
                && !arg.starts_with("--")
                && (arg.contains('/') || arg.contains('\\') || arg.contains(".."))
            {
                // Any single-dash option or flag cluster with an attached path
                // (e.g. `-f/etc/passwd`, `-ig../secret`, `-é/etc/passwd`) fails
                // closed without byte-index slicing.
                return ask(format!("the flag `{arg}` carries a path"));
            }
        } else if !arg.is_empty() {
            path_args.push(arg);
        }
    }
    for value in path_args {
        match contain(ctx.root, ctx.base, value) {
            Ok(contained) if contained.zone != Zone::AppData => {}
            Ok(_) => return ask(format!("`{value}` is the app's own data")),
            Err(_) => return ask(format!("`{value}` is outside the project")),
        }
    }
    // 5. The program resolves to a file outside every registered project.
    let resolved = match resolve_program(program, ctx) {
        Some(path) => path,
        None => return ask(format!("`{program}` was not found in the system folders")),
    };
    // 6. No planted git config or attributes.
    if program == "git"
        && !ti_break!("shellcheck-skip-git-scan")
        && !ti_break!("it-skip-git-scan")
        && let Some((key, reason)) = git_hazard(ctx.base, ctx.root.path())
    {
        return Verdict::Ask {
            reason,
            git_key: Some(key),
        };
    }
    Verdict::ReadOnly { program: resolved }
}

fn forbidden_flag(program: &str, args: &[String]) -> Option<String> {
    let skip_short_flag_paths = ti_break!("shellcheck-short-flag-path");
    let skip_rg_escape = ti_break!("shellcheck-rg-escape-flags");
    let (list, shorts): (&[&str], &[char]) = match program {
        "rg" => (
            &RG_FORBIDDEN,
            match (skip_short_flag_paths, skip_rg_escape) {
                (true, true) => &['z'],
                (false, true) => &['z', 'f'],
                (true, false) => &['z', 'L', '.', 'u'],
                (false, false) => &['z', 'f', 'L', '.', 'u'],
            },
        ),
        "git" => (
            &GIT_FORBIDDEN,
            if skip_short_flag_paths {
                &['c', 'C', 'p']
            } else {
                &['c', 'C', 'p', 'O']
            },
        ),
        _ => return None,
    };
    for word in args {
        if word == "--" {
            break;
        }
        for arg in pieces(word) {
            let name = arg.split_once('=').map_or(arg, |(name, _)| name);
            if list.contains(&name) {
                return Some(arg.to_string());
            }
            if program == "rg"
                && !skip_rg_escape
                && (RG_ESCAPE_FLAGS.contains(&name) || name.starts_with("--no-ignore"))
            {
                return Some(arg.to_string());
            }
            // A cluster of short flags such as `-iz`, `-pS`, or `-uuu`.
            if let Some(cluster) = arg.strip_prefix('-')
                && !cluster.starts_with('-')
                && cluster.chars().any(|c| shorts.contains(&c))
            {
                return Some(arg.to_string());
            }
        }
    }
    None
}

fn inside_any(path: &Path, projects: &[PathBuf], case_insensitive: bool) -> bool {
    let fold = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let text = c.as_os_str().to_string_lossy();
                if case_insensitive {
                    ti_pathguard::fold(&text)
                } else {
                    text.into_owned()
                }
            })
            .collect()
    };
    let target = fold(path);
    projects.iter().any(|project| {
        let root = fold(project);
        target.len() >= root.len() && target.iter().zip(&root).all(|(a, b)| a == b)
    })
}

/// Spec 6.8 condition 5: search only the system folders (Windows: the
/// absolute, non-project `PATH` entries), then require the canonical file to
/// lie outside every registered project.
pub fn resolve_program(program: &str, ctx: &ShellContext<'_>) -> Option<PathBuf> {
    let case_insensitive = ctx.os == ShellOs::Windows || ctx.root.case_insensitive();
    let file_name = match ctx.os {
        ShellOs::Unix => program.to_string(),
        ShellOs::Windows => format!("{program}.exe"),
    };
    for folder in &ctx.search {
        if !folder.is_absolute() || inside_any(folder, ctx.projects, case_insensitive) {
            continue;
        }
        let candidate = folder.join(&file_name);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let canonical = dunce::canonicalize(&candidate).ok()?;
        if inside_any(&canonical, ctx.projects, case_insensitive) {
            return None;
        }
        return Some(canonical);
    }
    None
}

const MAX_GIT_HAZARD_CACHE_ENTRIES: usize = 16;
const RACY_WINDOW: Duration = Duration::from_secs(2);

static GIT_HAZARD_GEN: AtomicU64 = AtomicU64::new(0);
static GIT_HAZARD_CACHE: OnceLock<Mutex<VecDeque<Arc<GitHazardCacheEntry>>>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static GIT_HAZARD_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn git_hazard_scans() -> u64 {
    GIT_HAZARD_SCANS.with(|c| c.get())
}

/// Invalidates all cached clean `git_hazard` scans immediately. Called
/// unconditionally whenever a file write or approved shell command runs.
pub fn invalidate_git_hazard_cache() {
    GIT_HAZARD_GEN.fetch_add(1, Ordering::Release);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime: SystemTime,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

impl Stamp {
    fn from_meta(meta: &std::fs::Metadata) -> Option<Self> {
        let mtime = meta.modified().ok()?;
        let len = meta.len();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Some(Self {
                mtime,
                len,
                dev: meta.dev(),
                ino: meta.ino(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self { mtime, len })
        }
    }

    /// True only if the metadata timestamp(s) are settled at least `window`
    /// before `scan_start` (failing closed on clock skew or invalid timestamps).
    fn is_settled(&self, scan_start: SystemTime, window: Duration) -> bool {
        if !scan_start
            .duration_since(self.mtime)
            .is_ok_and(|d| d >= window)
        {
            return false;
        }
        #[cfg(unix)]
        {
            if self.ctime < 0 || !(0..1_000_000_000).contains(&self.ctime_nsec) {
                return false;
            }
            let Some(ctime_sys) = std::time::UNIX_EPOCH
                .checked_add(Duration::new(self.ctime as u64, self.ctime_nsec as u32))
            else {
                return false;
            };
            if !scan_start
                .duration_since(ctime_sys)
                .is_ok_and(|d| d >= window)
            {
                return false;
            }
        }
        true
    }
}

struct GitHazardCacheEntry {
    generation: u64,
    base: PathBuf,
    project_root: PathBuf,
    bare_check_dirs: Vec<PathBuf>,
    watched_dirs: Vec<(PathBuf, Stamp)>,
    watched_files: Vec<(PathBuf, Option<Stamp>)>,
}

impl GitHazardCacheEntry {
    fn is_valid(&self, current_gen: u64) -> bool {
        if self.generation != current_gen {
            return false;
        }
        for dir in &self.bare_check_dirs {
            if looks_like_git_dir(dir) {
                return false;
            }
        }
        for (dir, expected) in &self.watched_dirs {
            let Ok(meta) = std::fs::symlink_metadata(dir) else {
                return false;
            };
            if !meta.is_dir() || Stamp::from_meta(&meta) != Some(*expected) {
                return false;
            }
        }
        for (file, expected) in &self.watched_files {
            match expected {
                Some(stamp) => {
                    let Ok(meta) = std::fs::symlink_metadata(file) else {
                        return false;
                    };
                    if !meta.is_file() || Stamp::from_meta(&meta) != Some(*stamp) {
                        return false;
                    }
                }
                None => match std::fs::symlink_metadata(file) {
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    _ => return false,
                },
            }
        }
        true
    }
}

fn git_hazard_cache() -> &'static Mutex<VecDeque<Arc<GitHazardCacheEntry>>> {
    GIT_HAZARD_CACHE
        .get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_GIT_HAZARD_CACHE_ENTRIES)))
}

fn lookup_git_hazard_cache(base: &Path, project_root: &Path) -> bool {
    if cfg!(feature = "breaks") {
        return false;
    }
    let gen_now = GIT_HAZARD_GEN.load(Ordering::Acquire);
    let candidate = {
        let cache = crate::lock(git_hazard_cache());
        cache
            .iter()
            .find(|e| e.base == base && e.project_root == project_root)
            .cloned()
    };
    candidate.is_some_and(|entry| entry.is_valid(gen_now))
}

fn store_git_hazard_cache(entry: GitHazardCacheEntry) {
    if cfg!(feature = "breaks") {
        return;
    }
    let mut cache = crate::lock(git_hazard_cache());
    if GIT_HAZARD_GEN.load(Ordering::Acquire) != entry.generation {
        return;
    }
    cache.retain(|e| !(e.base == entry.base && e.project_root == entry.project_root));
    while cache.len() >= MAX_GIT_HAZARD_CACHE_ENTRIES {
        cache.pop_front();
    }
    cache.push_back(Arc::new(entry));
}

#[allow(clippy::too_many_arguments)]
fn try_build_cache_entry(
    gen_before: u64,
    scan_start: SystemTime,
    base: &Path,
    project_root: &Path,
    bare_check_dirs: Vec<PathBuf>,
    dir_paths: Vec<PathBuf>,
    file_paths: Vec<PathBuf>,
    absent_paths: Vec<PathBuf>,
) -> Option<GitHazardCacheEntry> {
    if cfg!(feature = "breaks") || GIT_HAZARD_GEN.load(Ordering::Acquire) != gen_before {
        return None;
    }
    let mut seen_dirs = HashSet::with_capacity(dir_paths.len());
    let mut watched_dirs = Vec::with_capacity(dir_paths.len());
    for dir in dir_paths {
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let stamp = Stamp::from_meta(&meta)?;
        if !stamp.is_settled(scan_start, RACY_WINDOW) {
            return None;
        }
        watched_dirs.push((dir, stamp));
    }
    let mut seen_files = HashSet::with_capacity(file_paths.len() + absent_paths.len());
    let mut watched_files = Vec::with_capacity(file_paths.len() + absent_paths.len());
    for absent in absent_paths {
        if !seen_files.insert(absent.clone()) {
            continue;
        }
        match std::fs::symlink_metadata(&absent) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                watched_files.push((absent, None));
            }
            _ => return None,
        }
    }
    for file in file_paths {
        if !seen_files.insert(file.clone()) {
            continue;
        }
        match std::fs::symlink_metadata(&file) {
            Ok(meta) => {
                if !meta.is_file() {
                    return None;
                }
                let stamp = Stamp::from_meta(&meta)?;
                if !stamp.is_settled(scan_start, RACY_WINDOW) {
                    return None;
                }
                watched_files.push((file, Some(stamp)));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                watched_files.push((file, None));
            }
            Err(_) => return None,
        }
    }
    Some(GitHazardCacheEntry {
        generation: gen_before,
        base: base.to_path_buf(),
        project_root: project_root.to_path_buf(),
        bare_check_dirs,
        watched_dirs,
        watched_files,
    })
}

/// The first planted git key or attribute that can run a program, and the
/// reason to show. `None` when the repository is clean or there is none.
pub fn git_hazard(base: &Path, project_root: &Path) -> Option<(String, String)> {
    if lookup_git_hazard_cache(base, project_root) {
        return None;
    }
    #[cfg(test)]
    GIT_HAZARD_SCANS.with(|c| c.set(c.get() + 1));

    let gen_before = GIT_HAZARD_GEN.load(Ordering::Acquire);
    let scan_start = SystemTime::now();

    let mut dir = Some(base);
    let mut repo = None;
    let mut bare_check_dirs = Vec::new();
    let mut watched_dir_paths = Vec::new();
    while let Some(current) = dir {
        watched_dir_paths.push(current.to_path_buf());
        let dot_git = current.join(".git");
        if let Ok(meta) = std::fs::symlink_metadata(&dot_git) {
            if !meta.is_dir() {
                return Some((
                    ".git".into(),
                    "this repository's .git is a link or a file (worktree or submodule) the app does not scan".into(),
                ));
            }
            if dot_git.join("commondir").exists() && !ti_break!("shellcheck-skip-bare-scan") {
                return Some((
                    ".git/commondir".into(),
                    "this repository shares its git folder (commondir) with another, which the app does not scan".into(),
                ));
            }
            repo = Some(current.to_path_buf());
            break;
        }
        // Git also takes a folder that is itself a git folder (a bare
        // repository), whose config can set `core.worktree` and filters.
        if looks_like_git_dir(current) && !ti_break!("shellcheck-skip-bare-scan") {
            return Some((
                "bare repository".into(),
                format!(
                    "{} is a bare git repository, whose config the app does not scan",
                    current.display()
                ),
            ));
        }
        bare_check_dirs.push(current.to_path_buf());
        dir = current.parent();
    }
    let repo = repo?;
    let git_dir = repo.join(".git");
    watched_dir_paths.push(git_dir.clone());
    let mut absent_paths = vec![git_dir.join("commondir")];
    let mut watched_file_paths = Vec::new();
    let info_dir = git_dir.join("info");
    if std::fs::symlink_metadata(&info_dir).is_ok_and(|m| m.is_dir()) {
        watched_dir_paths.push(info_dir);
    } else {
        absent_paths.push(info_dir);
    }
    for name in ["config", "config.worktree"] {
        let path = git_dir.join(name);
        watched_file_paths.push(path.clone());
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(key) = config_hazard(&text) {
                return Some((
                    key.clone(),
                    format!("This repository's git config can run programs: `{key}`"),
                ));
            }
        } else if path.exists() {
            return Some((
                name.into(),
                "this repository's git config cannot be read".into(),
            ));
        }
    }
    let mut attribute_files = vec![git_dir.join("info").join("attributes")];
    // `.gitattributes` in the repository root and every folder down to the
    // project, then every one inside the project.
    let mut ancestor = project_root.to_path_buf();
    while ancestor.starts_with(&repo) {
        watched_dir_paths.push(ancestor.clone());
        attribute_files.push(ancestor.join(".gitattributes"));
        if !ancestor.pop() {
            break;
        }
    }
    match project_attribute_files(project_root) {
        Some((found, visited_dirs)) => {
            watched_dir_paths.extend(visited_dirs);
            attribute_files.extend(found);
        }
        None => {
            return Some((
                ".gitattributes".into(),
                "the project is too large to scan its .gitattributes files".into(),
            ));
        }
    }
    for path in attribute_files {
        watched_file_paths.push(path.clone());
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                if let Some(attribute) = attributes_hazard(&text) {
                    return Some((
                        attribute.clone(),
                        format!("This repository's git attributes can run programs: `{attribute}`"),
                    ));
                }
            }
            Err(err)
                if err.kind() != std::io::ErrorKind::NotFound
                    && !ti_break!("shellcheck-gitattributes-variants") =>
            {
                return Some((
                    "unreadable .gitattributes".into(),
                    "This repository has an unreadable .gitattributes file".into(),
                ));
            }
            Err(_) => {}
        }
    }
    if let Some(entry) = try_build_cache_entry(
        gen_before,
        scan_start,
        base,
        project_root,
        bare_check_dirs,
        watched_dir_paths,
        watched_file_paths,
        absent_paths,
    ) {
        store_git_hazard_cache(entry);
    }
    None
}

/// Git's own test for a git folder: `HEAD`, `objects/`, and `refs/`.
fn looks_like_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

fn project_attribute_files(root: &Path) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut found = Vec::new();
    let mut visited_dirs = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    let skip_variants = ti_break!("shellcheck-gitattributes-variants");
    while let Some(dir) = stack.pop() {
        visited_dirs.push(dir.clone());
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if !skip_variants => return None,
            Err(_) => continue,
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) if !skip_variants => return None,
                Err(_) => continue,
            };
            seen += 1;
            if seen > ATTRIBUTE_WALK_LIMIT {
                return None;
            }
            let name = entry.file_name();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) if !skip_variants => return None,
                Err(_) => continue,
            };
            let name_str = name.to_string_lossy();
            let is_attr = if skip_variants {
                name == ".gitattributes"
            } else {
                ti_pathguard::fold(&name_str) == ".gitattributes"
            };
            if is_attr {
                if !skip_variants && !kind.is_file() {
                    // Symlink or special file named `.gitattributes`: fail closed.
                    return None;
                }
                if kind.is_file() {
                    found.push(entry.path());
                }
            } else if kind.is_dir() && name != ".git" && (!skip_variants || name != "node_modules")
            {
                stack.push(entry.path());
            }
        }
    }
    Some((found, visited_dirs))
}

/// Parses git config text and returns the first execution key, in
/// `section.subsection.name` form with section and name lowercase.
fn has_odd_trailing_backslashes(s: &str) -> bool {
    let count = s.bytes().rev().take_while(|&b| b == b'\\').count();
    count % 2 == 1
}

/// Strips an unquoted `#` or `;` comment from `raw` while tracking quote
/// state across continued lines. Returns `(slice_before_comment, had_comment)`.
fn strip_unquoted_comment<'a>(raw: &'a str, in_quotes: &mut bool) -> (&'a str, bool) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                // Skip escaped character both inside and outside quotes (if any).
                i += 2;
                continue;
            }
            b'"' => {
                *in_quotes = !*in_quotes;
            }
            b'#' | b';' if !*in_quotes => {
                return (&raw[..i], true);
            }
            _ => {}
        }
        i += 1;
    }
    (raw, false)
}

/// Parses `[section]`, `[section.sub]`, or `[section "sub"]` (handling escaped
/// characters inside quotes and whitespace like `[core ]`). Returns
/// `Ok((section, subsection, trailing))` or `Err("unreadable section header")`.
fn parse_section_header(rest: &str) -> Result<(String, Option<String>, &str), &'static str> {
    let bytes = rest.as_bytes();
    let mut i = 1; // skip leading '['
    let mut in_quotes = false;
    let mut close = None;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_quotes => {
                i += 2;
                continue;
            }
            b'"' => in_quotes = !in_quotes,
            b']' if !in_quotes => {
                close = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    if in_quotes {
        return Err("unreadable section header");
    }
    let close = close.ok_or("unreadable section header")?;
    let header = rest[1..close].trim();
    if header.is_empty() {
        return Err("unreadable section header");
    }
    let trailing = rest[close + 1..].trim();
    if let Some((name, sub_raw)) = header.split_once(char::is_whitespace) {
        let sub_trimmed = sub_raw.trim();
        let inner = sub_trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or("unreadable section header")?;
        Ok((name.to_ascii_lowercase(), Some(inner.to_string()), trailing))
    } else if let Some((name, sub)) = header.split_once('.') {
        Ok((
            name.to_ascii_lowercase(),
            Some(sub.to_ascii_lowercase()),
            trailing,
        ))
    } else {
        Ok((header.to_ascii_lowercase(), None, trailing))
    }
}

fn inspect_config_line(
    line: &str,
    section: &mut String,
    subsection: &mut Option<String>,
    legacy: bool,
) -> Option<String> {
    let mut rest = line.trim();
    if rest.starts_with('[') {
        if legacy {
            let Some(close) = rest.find(']') else {
                return Some("unreadable section header".into());
            };
            let header = &rest[1..close];
            match header.split_once(char::is_whitespace) {
                Some((name, sub)) => {
                    *section = name.to_ascii_lowercase();
                    *subsection = Some(sub.trim().trim_matches('"').to_string());
                }
                None => match header.split_once('.') {
                    Some((name, sub)) => {
                        *section = name.to_ascii_lowercase();
                        *subsection = Some(sub.to_ascii_lowercase());
                    }
                    None => {
                        *section = header.to_ascii_lowercase();
                        *subsection = None;
                    }
                },
            }
            rest = rest[close + 1..].trim();
        } else {
            match parse_section_header(rest) {
                Ok((sec, sub, trailing)) => {
                    *section = sec;
                    *subsection = sub;
                    rest = trailing;
                }
                Err(why) => return Some(why.into()),
            }
        }
    }
    if rest.is_empty() || rest.starts_with('#') || rest.starts_with(';') {
        return None;
    }
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase();
    if name.is_empty() {
        return Some("unreadable git config line".into());
    }
    let key = match subsection {
        Some(sub) => format!("{section}.{sub}.{name}"),
        None => format!("{section}.{name}"),
    };
    if key_is_hazard(section, subsection.as_deref(), &name) {
        return Some(key);
    }
    None
}

pub fn config_hazard(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    if let Some(marker) = RAW_MARKERS.iter().find(|m| lower.contains(*m)) {
        return Some((*marker).to_string());
    }
    let legacy = ti_break!("shellcheck-git-config-bypass");
    let mut section = String::new();
    let mut subsection: Option<String> = None;
    let mut joined = String::new();
    let mut in_quotes = false;
    for raw in text.lines() {
        if legacy {
            if let Some(stripped) = raw.strip_suffix('\\') {
                joined.push_str(stripped);
                continue;
            }
            joined.push_str(raw);
            let line = std::mem::take(&mut joined);
            if let Some(hit) = inspect_config_line(&line, &mut section, &mut subsection, true) {
                return Some(hit);
            }
            continue;
        }
        let (part, had_comment) = strip_unquoted_comment(raw, &mut in_quotes);
        if !had_comment && has_odd_trailing_backslashes(part) {
            joined.push_str(&part[..part.len() - 1]);
            continue;
        }
        joined.push_str(part);
        in_quotes = false;
        let line = std::mem::take(&mut joined);
        if let Some(hit) = inspect_config_line(&line, &mut section, &mut subsection, false) {
            return Some(hit);
        }
    }
    if !legacy && !joined.is_empty() {
        let line = std::mem::take(&mut joined);
        if let Some(hit) = inspect_config_line(&line, &mut section, &mut subsection, false) {
            return Some(hit);
        }
    }
    None
}

fn key_is_hazard(section: &str, subsection: Option<&str>, name: &str) -> bool {
    GIT_KEYS.iter().any(|pattern| {
        let parts: Vec<&str> = pattern.split('.').collect();
        match parts.as_slice() {
            [s, "*"] => *s == section,
            [s, n] => *s == section && subsection.is_none() && *n == name,
            [s, "*", n] => *s == section && subsection.is_some() && *n == name,
            _ => false,
        }
    })
}

/// The first `diff=` or `filter=` attribute in `.gitattributes` text.
pub fn attributes_hazard(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        for token in line.split_whitespace().skip(1) {
            let lower = token.to_ascii_lowercase();
            if lower.starts_with("diff=") || lower.starts_with("filter=") {
                return Some(token.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
