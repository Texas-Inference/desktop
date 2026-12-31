//! Node versions that honor `NODE_USE_ENV_PROXY` (spec 6.11). From the
//! Node.js "Enterprise network configuration" guide: `node:http`,
//! `node:https`, and `fetch()` honor it from v22.21.0 on the 22 line and
//! from v24.5.0 on the 24 line (`fetch()` alone from v24.0.0). Line 23 never
//! got it. Lines after 24 have it.

/// The first version of each release line that honors the variable for
/// every Node HTTP client.
pub const MIN_VERSIONS: [(u64, u64, u64); 2] = [(22, 21, 0), (24, 5, 0)];

/// Parses `node --version` output (`v24.11.1`).
pub fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim().trim_start_matches('v').splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

/// True when this Node honors `NODE_USE_ENV_PROXY`, so approved commands
/// that run Node reach the network through the egress proxy.
pub fn honors_env_proxy(version: &str) -> bool {
    let Some(v) = parse(version) else {
        return false;
    };
    if v.0 > 24 {
        return true;
    }
    MIN_VERSIONS
        .iter()
        .any(|min| min.0 == v.0 && (v.1, v.2) >= (min.1, min.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(honors_env_proxy("v22.21.0"));
        assert!(honors_env_proxy("v24.5.0\n"));
        assert!(honors_env_proxy("v25.0.0"));
        assert!(!honors_env_proxy("v22.20.9"));
        assert!(!honors_env_proxy("v23.11.0"));
        assert!(!honors_env_proxy("v24.4.1"));
        assert!(!honors_env_proxy("v20.18.0"));
        assert!(!honors_env_proxy("garbage"));
        assert_eq!(parse("v24.11.1-nightly"), Some((24, 11, 1)));
    }
}
