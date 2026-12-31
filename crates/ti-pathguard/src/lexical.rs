//! Spec 6.7 step 1: the Windows lexical rules. A pure function, so every OS
//! tests it; `contain` applies it only on Windows.

use crate::Escape;

/// Device names Windows opens in every folder, with or without an extension.
/// The superscript forms (`COM¹`) are devices too.
const DEVICE_STEMS: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Normalizes `/` to `\`, strips a verbatim drive prefix, and refuses the
/// forms spec 6.7 step 1 lists. Returns the normalized text.
pub fn windows_lexical(candidate: &str) -> Result<String, Escape> {
    if candidate.is_empty() {
        return Err(Escape::Invalid("empty path"));
    }
    if candidate.contains('\0') {
        return Err(Escape::Invalid("NUL byte in path"));
    }
    let mut text = candidate.replace('/', "\\");
    let upper = text.to_ascii_uppercase();
    if upper.starts_with("\\\\?\\UNC\\") {
        return Err(Escape::Invalid("UNC path"));
    }
    if upper.starts_with("\\??\\") || upper.starts_with("\\\\.\\") {
        return Err(Escape::Invalid("device path"));
    }
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        if is_drive_root(rest) {
            text = rest.to_string();
        } else {
            return Err(Escape::Invalid("verbatim path"));
        }
    } else if text.starts_with("\\\\") {
        return Err(Escape::Invalid("UNC path"));
    }
    let bytes = text.as_bytes();
    let body = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if !is_drive_root(&text) {
            return Err(Escape::Invalid("drive-relative path"));
        }
        &text[3..]
    } else if text.starts_with('\\') {
        return Err(Escape::Invalid("root-relative path"));
    } else {
        &text[..]
    };
    for component in body.split('\\') {
        check_component(component)?;
    }
    Ok(text)
}

fn is_drive_root(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

fn check_component(component: &str) -> Result<(), Escape> {
    if component.is_empty() || component == "." || component == ".." {
        return Ok(());
    }
    if component.contains(':') {
        return Err(Escape::Invalid("alternate data stream"));
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return Err(Escape::Invalid("trailing dot or space"));
    }
    if is_device_name(component) {
        return Err(Escape::Invalid("Windows device name"));
    }
    Ok(())
}

/// `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM0` to `COM9`,
/// `LPT0` to `LPT9`, and `COM¹` to `COM³` and `LPT¹` to `LPT³`, with or
/// without an extension, any case.
pub fn is_device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    let old_list = ti_break!("pathguard-short-device-list");
    if DEVICE_STEMS
        .iter()
        .filter(|name| !(old_list && name.ends_with('$')))
        .any(|name| *name == upper)
    {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(digit), None) = (chars.next(), chars.next())
                && (matches!(digit, '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
                    || (digit == '0' && !old_list))
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invalid(text: &str) -> bool {
        matches!(windows_lexical(text), Err(Escape::Invalid(_)))
    }

    #[test]
    fn every_device_name_is_refused() {
        for name in [
            "CONIN$",
            "conout$.txt",
            "COM0",
            "lpt0.md",
            "COM\u{b9}",
            "LPT\u{b3}.x",
        ] {
            assert!(is_device_name(name), "{name}");
        }
    }

    #[test]
    fn windows_lexical_table() {
        assert_eq!(
            windows_lexical(r"\\?\C:\proj\a.md").unwrap(),
            r"C:\proj\a.md"
        );
        assert_eq!(windows_lexical("C:/proj/a.md").unwrap(), r"C:\proj\a.md");
        assert_eq!(windows_lexical(r"docs/sub\x.md").unwrap(), r"docs\sub\x.md");
        assert_eq!(windows_lexical(r"..\x.md").unwrap(), r"..\x.md");
        for bad in [
            "",
            "a\0b",
            r"\\server\share\x",
            "//server/share/x",
            r"\\?\UNC\server\share\x",
            r"\\?\Volume{123}\x",
            r"\\.\PhysicalDrive0",
            r"\??\C:\x",
            r"C:foo",
            "C:",
            r"\Windows\x",
            "/Windows/x",
            r"docs\a.md:stream",
            r"C:\proj\a.md:Zone.Identifier:$DATA",
            "CON",
            "nul.txt",
            r"docs\com1.md",
            r"docs\LPT9",
            "COM\u{b9}.txt",
            "lpt\u{b3}",
            "com\u{b2}.md",
            "COM0",
            "lpt0.txt",
            "CONIN$",
            "conout$.log",
            "aux .md",
            r"docs\x.",
            r"docs\x ",
            r"docs.\x",
        ] {
            assert!(invalid(bad), "{bad:?} must be refused");
        }
        for ok in [
            "console.md",
            "com10.md",
            "lpt.md",
            "nullable.txt",
            "auxiliary",
        ] {
            assert!(windows_lexical(ok).is_ok(), "{ok:?} is a normal name");
        }
    }
}
