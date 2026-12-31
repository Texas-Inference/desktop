//! Path containment, zones, and no-follow rooted writes (spec 6.7), shared
//! by `ti-core` and `ti-mcp-files`.
//!
//! `contain` decides whether a path the agent names lies inside a project
//! and which zone it is in. `write_nofollow` writes a file so that a symlink,
//! junction, or hard link swapped in after the decision makes the write fail
//! instead of redirecting it.

#[macro_use]
mod breaks;

pub mod identity;
pub mod lexical;
pub mod nofollow;
pub mod zones;

use std::path::{Component, Path, PathBuf};

pub use identity::{FileFacts, FileId};
pub use lexical::windows_lexical;
pub use nofollow::write_nofollow;
pub use zones::{APP_FOLDER, content_rule, fold, sensitive_rule};

/// Why a path was not contained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Escape {
    /// The text is not an acceptable path at all (spec 6.7 step 1, a
    /// relative path with no base, or a dangling link).
    Invalid(&'static str),
    /// A valid path outside the project, resolved as far as the disk allows.
    Outside { abs: PathBuf },
}

/// The zone of a contained path (spec 6.7 step 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Zone {
    Normal,
    Sensitive,
    AppData,
}

/// A path inside the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contained {
    /// Absolute, with every existing ancestor canonicalized.
    pub abs: PathBuf,
    /// Relative to the project root.
    pub rel: PathBuf,
    pub zone: Zone,
    /// The Sensitive rule that matched, shown on the approval card.
    pub rule: Option<String>,
    /// An existing file with more than one link.
    pub hard_linked: bool,
    pub exists: bool,
    pub is_dir: bool,
}

/// A project root as `pathguard` sees it: canonical, with its case rule and
/// the file identity of `<root>/.texas-inference` (spec 6.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoot {
    root: PathBuf,
    case_insensitive: bool,
    nfc: bool,
    app_folder_id: Option<FileId>,
}

impl ProjectRoot {
    /// Canonicalizes `path`, probes case sensitivity on it, and records the
    /// identity of its `.texas-inference` folder when present.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let root = dunce::canonicalize(path)?;
        let case_insensitive = identity::case_insensitive(&root);
        let mut this = Self {
            root,
            case_insensitive,
            nfc: cfg!(target_os = "macos"),
            app_folder_id: None,
        };
        this.refresh_app_folder();
        Ok(this)
    }

    /// Re-reads the identity of `<root>/.texas-inference` (after the core
    /// creates it).
    pub fn refresh_app_folder(&mut self) {
        self.app_folder_id = identity::facts(&self.root.join(APP_FOLDER))
            .ok()
            .filter(|facts| facts.is_dir)
            .map(|facts| facts.id);
    }

    /// Overrides the probed case rule (tests, and volumes the probe cannot
    /// read).
    pub fn with_case_insensitive(mut self, value: bool) -> Self {
        self.case_insensitive = value;
        self
    }

    /// Overrides Unicode NFC normalization (on by default on macOS).
    pub fn with_nfc(mut self, value: bool) -> Self {
        self.nfc = value;
        self
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn case_insensitive(&self) -> bool {
        self.case_insensitive
    }

    /// True when `abs` (already resolved) is the root or inside it.
    pub fn holds(&self, abs: &Path) -> bool {
        relative_to(&self.root, abs, self.case_insensitive, self.nfc).is_some()
    }
}

/// Spec 6.7 steps 1 to 4: lexical checks (Windows), join to `base`, resolve
/// `.` and `..`, and canonicalize the longest existing ancestor.
pub fn resolve(base: &Path, candidate: &str) -> Result<PathBuf, Escape> {
    if candidate.is_empty() {
        return Err(Escape::Invalid("empty path"));
    }
    if candidate.contains('\0') {
        return Err(Escape::Invalid("NUL byte in path"));
    }
    let text = if cfg!(windows) {
        windows_lexical(candidate)?
    } else {
        candidate.to_string()
    };
    let candidate = Path::new(&text);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        if !base.is_absolute() {
            return Err(Escape::Invalid(
                "relative path with no known working folder",
            ));
        }
        base.join(candidate)
    };
    if ti_break!("pathguard-dotdot-lexical") {
        return canonicalize_existing_ancestor(&normalize_lexically(&joined));
    }
    let walked = walk_resolving_links(&joined)?;
    canonicalize_existing_ancestor(&walked)
}

/// Walks the components in order. Each existing link is resolved (through
/// the canonical path of everything walked so far) before a later `..` is
/// applied, so `link/../x` is judged where the link really points, not as
/// text.
fn walk_resolving_links(path: &Path) -> Result<PathBuf, Escape> {
    let mut out = PathBuf::new();
    let mut missing_depth = 0usize;
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() && out.file_name().is_some() {
                    out.pop();
                    missing_depth = missing_depth.saturating_sub(1);
                }
            }
            Component::Normal(name) => {
                out.push(name);
                if ti_break!("pathguard-skip-canonicalize") {
                    continue;
                }
                if missing_depth > 0 {
                    missing_depth = missing_depth.saturating_add(1);
                    continue;
                }
                match std::fs::symlink_metadata(&out) {
                    Ok(meta) if meta.file_type().is_symlink() || is_reparse(&meta) => {
                        out = dunce::canonicalize(&out)
                            .map_err(|_| Escape::Invalid("dangling or unreadable link in path"))?;
                    }
                    Ok(_) => {}
                    // Nothing exists below here, so deeper components are text until
                    // `..` climbs back to an existing ancestor.
                    Err(_) => {
                        missing_depth = if ti_break!("pathguard-missing-prefix-symlink") {
                            usize::MAX / 2
                        } else {
                            1
                        };
                    }
                }
            }
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn is_reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_REPARSE_POINT: junctions and other links. Cloud
    // placeholders count as regular files (spec 6.7 step 4).
    const REPARSE: u32 = 0x400;
    const CLOUD_ATTRIBUTES: u32 = 0x0040_0000 | 0x0004_0000;
    meta.file_attributes() & REPARSE != 0 && meta.file_attributes() & CLOUD_ATTRIBUTES == 0
}

#[cfg(not(windows))]
fn is_reparse(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Resolves `.` and `..` without touching the disk. `..` at the root stays
/// at the root.
pub fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() && out.file_name().is_some() {
                    out.pop();
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

fn canonicalize_existing_ancestor(path: &Path) -> Result<PathBuf, Escape> {
    if ti_break!("pathguard-skip-canonicalize") {
        return Ok(path.to_path_buf());
    }
    let mut existing = path.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if std::fs::symlink_metadata(&existing).is_ok() {
            break;
        }
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut abs = match dunce::canonicalize(&existing) {
        Ok(abs) => abs,
        Err(_) => return Err(Escape::Invalid("dangling or unreadable link in path")),
    };
    for name in rest.iter().rev() {
        abs.push(name);
    }
    Ok(abs)
}

fn components_of(path: &Path, nfc: bool) -> Vec<String> {
    path.components()
        .map(|component| {
            let text = component.as_os_str().to_string_lossy().into_owned();
            if nfc {
                use unicode_normalization::UnicodeNormalization;
                text.nfc().collect()
            } else {
                text
            }
        })
        .collect()
}

/// The components of `abs` below `root`, compared component by component,
/// never by string prefix.
fn relative_to(root: &Path, abs: &Path, case_insensitive: bool, nfc: bool) -> Option<Vec<String>> {
    if ti_break!("pathguard-prefix-compare") {
        let (root, abs) = (root.to_string_lossy(), abs.to_string_lossy());
        return abs.starts_with(root.as_ref()).then(|| {
            components_of(
                Path::new(abs[root.len()..].trim_start_matches(['/', '\\'])),
                nfc,
            )
        });
    }
    let root_parts = components_of(root, nfc);
    let abs_parts = components_of(abs, nfc);
    if abs_parts.len() < root_parts.len() {
        return None;
    }
    if !root_parts
        .iter()
        .zip(&abs_parts)
        .all(|(a, b)| same_name(a, b, case_insensitive))
    {
        return None;
    }
    Some(abs_parts[root_parts.len()..].to_vec())
}

/// Whether two path components name the same entry, by the OS's own rule.
/// Containment never uses full Unicode case folding: `K` (Kelvin sign) or
/// `ß` must not match `K` or `ss`, because the file system keeps them
/// apart. Windows compares with `CompareStringOrdinal` ignoring case (the
/// NTFS upcase rule). Elsewhere a case-insensitive volume compares ASCII
/// letters without case and everything else exactly, which can only make a
/// path count as outside (an Ask), never as inside when it is not.
pub fn same_name(a: &str, b: &str, case_insensitive: bool) -> bool {
    if a == b {
        return true;
    }
    if !case_insensitive {
        return false;
    }
    if ti_break!("pathguard-full-fold-containment") {
        return fold(a) == fold(b);
    }
    #[cfg(windows)]
    {
        identity::ordinal_ignore_case_equal(a, b)
    }
    #[cfg(not(windows))]
    {
        a.eq_ignore_ascii_case(b)
    }
}

/// Spec 6.7: decides whether `candidate`, joined to `base` (the working
/// folder Goose reports for the session), lies inside `root`, and its zone.
pub fn contain(root: &ProjectRoot, base: &Path, candidate: &str) -> Result<Contained, Escape> {
    let abs = resolve(base, candidate)?;
    contain_resolved(root, abs)
}

/// `contain` for a path already resolved with `resolve`.
pub fn contain_resolved(root: &ProjectRoot, abs: PathBuf) -> Result<Contained, Escape> {
    let Some(rel_parts) = relative_to(&root.root, &abs, root.case_insensitive, root.nfc) else {
        return Err(Escape::Outside { abs });
    };
    let rel: PathBuf = rel_parts.iter().collect();
    let facts = identity::facts(&abs).ok();
    let mut zone = Zone::Normal;
    let mut rule = None;
    let by_name = rel_parts.iter().any(|part| zones::is_app_folder(part));
    let by_identity = root.app_folder_id.is_some_and(|id| {
        let mut path = root.root.clone();
        rel_parts.iter().any(|part| {
            path.push(part);
            identity::facts(&path).is_ok_and(|facts| facts.id == id)
        })
    });
    if by_name || by_identity {
        zone = Zone::AppData;
    } else if let Some(matched) = sensitive_rule(&rel_parts) {
        zone = Zone::Sensitive;
        rule = Some(matched);
    } else if facts.is_some_and(|facts| facts.owner_exec) {
        zone = Zone::Sensitive;
        rule = Some("existing file with the execute bit set".to_string());
    }
    Ok(Contained {
        abs,
        rel,
        zone,
        rule,
        hard_linked: facts.is_some_and(|facts| facts.is_file && facts.links > 1),
        exists: facts.is_some(),
        is_dir: facts.is_some_and(|facts| facts.is_dir),
    })
}

#[cfg(test)]
mod proptests;
#[cfg(test)]
mod tests;
