//! Spec 6.7 step 7: the AppData and Sensitive rules on a project-relative
//! path, and the content rules `policy` applies to written content.

/// The app's own folder inside every project.
pub const APP_FOLDER: &str = ".texas-inference";

const SENSITIVE_NAMES: [&str; 3] = ["agents.md", "claude.md", "desktop.ini"];

/// Package manifests, lockfiles, and build scripts (compared case-folded).
const MANIFESTS: [&str; 39] = [
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "yarn.lock",
    "bun.lockb",
    "bun.lock",
    "cargo.toml",
    "cargo.lock",
    "build.rs",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "conftest.py",
    "pipfile",
    "pipfile.lock",
    "poetry.lock",
    "uv.lock",
    "gemfile",
    "gemfile.lock",
    "rakefile",
    "go.mod",
    "go.sum",
    "composer.json",
    "composer.lock",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "pom.xml",
    "makefile",
    "gnumakefile",
    "cmakelists.txt",
    "justfile",
    "taskfile.yml",
    "flake.nix",
    "dockerfile",
    "docker-compose.yml",
    "compose.yaml",
];

/// Script, executable, and shortcut extensions (compared case-folded).
const SCRIPT_EXTENSIONS: [&str; 22] = [
    "sh", "bash", "zsh", "fish", "command", "tool", "ps1", "psm1", "bat", "cmd", "exe", "com",
    "msi", "scr", "vbs", "lnk", "url", "webloc", "desktop", "scpt", "workflow", "app",
];

/// Full Unicode case folding, the comparison for case-insensitive volumes
/// and for every name rule.
pub fn fold(text: &str) -> String {
    if ti_break!("pathguard-lowercase") {
        return text.to_lowercase();
    }
    caseless::default_case_fold_str(text)
}

/// True when a component names the app's own folder in any case.
pub fn is_app_folder(component: &str) -> bool {
    fold(component) == APP_FOLDER
}

/// The Sensitive rule a project-relative path matches, by path alone.
pub fn sensitive_rule(components: &[String]) -> Option<String> {
    for component in components {
        if component.starts_with('.') && !ti_break!("pathguard-no-dotfile-rule") {
            return Some(format!("dotfile or dot folder `{component}`"));
        }
        if fold(component).ends_with(".app") {
            return Some(format!("application bundle `{component}`"));
        }
    }
    let name = components.last()?;
    let folded = fold(name);
    if SENSITIVE_NAMES.contains(&folded.as_str()) {
        return Some(format!("agent or system file `{name}`"));
    }
    if MANIFESTS.contains(&folded.as_str())
        || (folded.starts_with("requirements") && folded.ends_with(".txt"))
    {
        return Some(format!(
            "package manifest, lockfile, or build script `{name}`"
        ));
    }
    if let Some((stem, extension)) = folded.rsplit_once('.') {
        if SCRIPT_EXTENSIONS.contains(&extension) {
            return Some(format!("script, program, or shortcut `{name}`"));
        }
        if matches!(extension, "js" | "ts" | "mjs" | "cjs")
            && (stem.contains(".config") || stem.ends_with("rc") || stem.contains("rc."))
        {
            return Some(format!("tool configuration script `{name}`"));
        }
    }
    None
}

fn is_markdown_name(folded: &str) -> bool {
    folded.ends_with(".md")
        || folded.ends_with(".markdown")
        || folded.ends_with(".mdx")
        || folded.ends_with(".mkd")
}

/// Content rules: a write is Sensitive when its new content starts with
/// `#!`, when a Markdown file embeds a remote image, or when any content
/// holds a UNC path or a `file:` URL.
pub fn content_rule(file_name: &str, content: &str) -> Option<&'static str> {
    if content.trim_start_matches('\u{feff}').starts_with("#!") {
        return Some("content starts with #! (a script)");
    }
    if is_markdown_name(&fold(file_name)) && embeds_remote_image(content) {
        return Some("Markdown embeds a remote image");
    }
    let folded = content.to_ascii_lowercase();
    if folded.contains("file:") {
        return Some("content holds a file: URL");
    }
    if holds_unc_path(content) {
        return Some("content holds a UNC path");
    }
    None
}

const MAX_PERCENT_PASSES: usize = 8;

fn is_remote_url_once(lower: &str) -> bool {
    lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("//")
        || lower.starts_with("\\\\")
        || lower.starts_with("/\\")
        || lower.starts_with("\\/")
        || lower.contains('&')
}

/// True when a URL would make a viewer fetch from the network: `http:`,
/// `https:`, protocol-relative `//` or `\\`, or anything with an entity
/// or escape a viewer may decode into one.
fn is_remote_url(url: &str) -> bool {
    let mut current = url.to_string();
    for _ in 0..MAX_PERCENT_PASSES {
        let cleaned: String = current
            .chars()
            .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
            .collect();
        let trimmed = cleaned
            .trim_matches(|c: char| c.is_whitespace() || c.is_control() || c == '<' || c == '>');
        let lower = trimmed.to_ascii_lowercase();
        if is_remote_url_once(&lower) {
            return true;
        }
        if !lower.contains('%') {
            return false;
        }
        let next = percent_decoded(&lower);
        if next == lower {
            return false;
        }
        current = next;
    }
    // Deeply nested `%25` chains still changing after the cap fail closed.
    true
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if ti_break!("pathguard-malformed-html-percent") {
        return String::from_utf8(out).unwrap_or_else(|_| text.to_string());
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Every Markdown image destination (inline, reference-style, any line
/// breaks) and every `src` or `srcset` of an `<img>` in inline or block
/// HTML, parsed with a real Markdown parser and an attribute tokenizer.
fn embeds_remote_image(content: &str) -> bool {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    if ti_break!("pathguard-naive-image-scan") {
        return naive_image_scan(content);
    }
    let parser = Parser::new_ext(content, Options::all());
    for event in parser {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) if is_remote_url(&dest_url) => return true,
            Event::Html(html) | Event::InlineHtml(html) if html_embeds_remote_image(&html) => {
                return true;
            }
            _ => {}
        }
    }
    // HTML the parser splits across events: scan the raw text too.
    html_embeds_remote_image(content)
}

/// Parses every remote-capable media tag's attributes (quoted, unquoted,
/// any order, any case) and checks URL attributes.
fn html_embeds_remote_image(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    const TAGS: [(&str, &[&str]); 6] = [
        ("<img", &["src", "srcset"]),
        ("<source", &["src", "srcset"]),
        ("<image", &["href", "xlink:href", "src"]),
        ("<video", &["poster", "src"]),
        ("<iframe", &["src"]),
        ("<input", &["src"]),
    ];
    TAGS.iter()
        .any(|(tag, attrs)| html_tag_embeds_remote(&lower, tag, attrs))
}

fn html_tag_embeds_remote(lower: &str, open_tag: &str, url_attrs: &[&str]) -> bool {
    let bytes = lower.as_bytes();
    let mut search = 0;
    while let Some(found) = lower[search..].find(open_tag) {
        let mut i = search + found + open_tag.len();
        search = i;
        // `<imgx` or `<sourcex` is another tag.
        if i < bytes.len()
            && !(bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'>')
        {
            continue;
        }
        loop {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b'>' {
                break;
            }
            let name_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/')
            {
                i += 1;
            }
            let name = &lower[name_start..i];
            if name.is_empty()
                && i < bytes.len()
                && bytes[i] == b'='
                && !ti_break!("pathguard-malformed-html-percent")
            {
                return true;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut value = "";
            let mut unclosed_quote = false;
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    let start = i + 1;
                    let end = match lower[start..].find(quote as char) {
                        Some(e) => start + e,
                        None => {
                            unclosed_quote = true;
                            bytes.len()
                        }
                    };
                    value = &lower[start..end];
                    i = (end + 1).min(bytes.len());
                } else {
                    let start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    value = &lower[start..i];
                }
            }
            let is_url_attr = url_attrs.contains(&name);
            if is_url_attr {
                if name == "srcset" {
                    if value.split(',').any(|item| is_remote_url(item.trim())) {
                        return true;
                    }
                } else if is_remote_url(value) {
                    return true;
                }
            }
            if unclosed_quote
                && (is_url_attr
                    || value.contains(':')
                    || value.contains("//")
                    || value.contains("\\\\")
                    || value.contains("/\\")
                    || value.contains("\\/")
                    || value.contains('&')
                    || value.contains('%'))
            {
                return true;
            }
        }
    }
    false
}

/// The step 5 scan the audit broke (kept for the break only).
fn naive_image_scan(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    if let Some(index) = lower.find("](")
        && is_remote_url(&lower[index + 2..lower.len().min(index + 12)])
    {
        return true;
    }
    lower.contains("<img src=\"http")
}

fn holds_unc_path(content: &str) -> bool {
    // `\\host\share` with a name after the two backslashes.
    content.match_indices("\\\\").any(|(index, _)| {
        content[index + 2..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '?' || c == '.')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(path: &str) -> Option<String> {
        let components: Vec<String> = path.split('/').map(str::to_string).collect();
        sensitive_rule(&components)
    }

    #[test]
    fn envrc_is_sensitive() {
        assert!(rule(".envrc").is_some());
        assert!(rule("notes/.env").is_some());
    }

    #[test]
    fn every_sensitive_rule() {
        for path in [
            ".git/config",
            ".claude/skills/x/SKILL.md",
            ".agents/a",
            ".goose/x",
            ".vscode/tasks.json",
            ".idea/x",
            ".obsidian/app.json",
            ".husky/pre-commit",
            ".github/workflows/ci.yml",
            ".devcontainer/devcontainer.json",
            ".config/goose/settings.json",
            ".goosehints",
            ".mcp.json",
            "AGENTS.md",
            "docs/Claude.md",
            "Desktop.ini",
            "package.json",
            "web/package-lock.json",
            "npm-shrinkwrap.json",
            "pnpm-lock.yaml",
            "pnpm-workspace.yaml",
            "yarn.lock",
            "bun.lockb",
            "bun.lock",
            "Cargo.toml",
            "Cargo.lock",
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
            "requirements-prod.txt",
            "Pipfile",
            "Pipfile.lock",
            "poetry.lock",
            "uv.lock",
            "Gemfile",
            "Gemfile.lock",
            "go.mod",
            "go.sum",
            "composer.json",
            "composer.lock",
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "pom.xml",
            "Makefile",
            "GNUmakefile",
            "justfile",
            "Taskfile.yml",
            "Dockerfile",
            "docker-compose.yml",
            "compose.yaml",
            "scripts/run.sh",
            "a.bash",
            "a.zsh",
            "a.fish",
            "a.command",
            "a.tool",
            "a.ps1",
            "a.psm1",
            "a.bat",
            "a.cmd",
            "a.exe",
            "a.com",
            "a.msi",
            "a.scr",
            "a.vbs",
            "vite.config.ts",
            "eslint.config.mjs",
            "babelrc.js",
            "prettierrc.cjs",
            "a.lnk",
            "a.url",
            "a.webloc",
            "a.desktop",
            "Thing.app/Contents/x",
            "a.scpt",
            "a.workflow",
            "RUN.SH",
        ] {
            assert!(rule(path).is_some(), "{path} must be Sensitive");
        }
        for path in [
            "docs/plan.md",
            "notes/a.txt",
            "src/main.rs",
            "src/app.ts",
            "data.json",
            "config.md",
        ] {
            assert!(rule(path).is_none(), "{path} must be Normal");
        }
    }

    #[test]
    fn content_rules() {
        assert!(content_rule("a.txt", "#!/bin/sh\necho").is_some());
        assert!(content_rule("a.md", "x ![i](https://e.com/p.png)").is_some());
        assert!(content_rule("a.md", "x ![i](http://e.com/p.png)").is_some());
        assert!(content_rule("a.md", "x ![i](//e.com/p.png)").is_some());
        assert!(content_rule("a.md", "<img src=\"https://e.com/p.png\">").is_some());
        assert!(content_rule("a.md", "<IMG alt=x src='//e.com/p.png'>").is_some());
        assert!(content_rule("a.txt", r"see \\server\share\x").is_some());
        assert!(content_rule("a.txt", "open file:///etc/passwd").is_some());
        assert!(content_rule("a.md", "![local](img/p.png) and [link](https://e.com)").is_none());
        assert!(content_rule("a.md", "<img alt=\"x\" src=\"img/p.png\">").is_none());
        assert!(content_rule("a.txt", "plain text").is_none());
    }

    #[test]
    fn remote_images_in_every_markdown_and_html_form() {
        for content in [
            "![x][logo]\n\n[logo]: https://evil.example/p.png",
            "![x][]\n\n[x]: //evil.example/p.png",
            "![x](\nhttps://evil.example/p.png)",
            "![x](  <https://evil.example/p.png>)",
            "<img alt=\"src\" src=\"https://evil.example/p.png\">",
            "<IMG\n  data-x='1'\n  SRC = //evil.example/p.png >",
            "<p>\n<img src='https://evil.example/p.png'/>\n</p>",
            "<img srcset=\"a.png 1x, https://evil.example/b.png 2x\">",
            "<img src=\"&#104;ttps://evil.example/p.png\">",
            "![x](%68ttps://evil.example)",
            "<img src=\"ht\ntps://evil.example/p.png\">",
            "<img src=\"ht\ttps://evil.example/p.png\">",
            "<picture><source srcset=\"https://evil.example/p.png\"><img src=\"local.png\"></picture>",
        ] {
            assert!(content_rule("a.md", content).is_some(), "{content:?}");
        }
        for content in ["![x](my%20image.png)", "![x](img/p.png)"] {
            assert!(content_rule("a.md", content).is_none(), "{content:?}");
        }
    }

    #[test]
    fn app_folder_in_any_case() {
        assert!(is_app_folder(".texas-inference"));
        assert!(is_app_folder(".Texas-Inference"));
        assert!(is_app_folder(".TEXAS-INFERENCE"));
        assert!(!is_app_folder(".texas-inference2"));
    }
}
