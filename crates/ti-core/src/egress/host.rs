//! Host handling and refused address ranges for the egress proxy (spec 6.5).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A CONNECT target host after normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedHost {
    /// ASCII form (punycode for IDNs, canonical text for IP literals). This
    /// is what grants, groups, and the prompt use.
    pub ascii: String,
    /// The Unicode form, shown beside the ASCII form when they differ.
    pub unicode: Option<String>,
    /// Set when the host is an IP literal in any form the URL standard
    /// accepts (`127.1`, `0x7f.0.0.1`, `2130706433`, `[::1]`).
    pub ip: Option<IpAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid host")]
pub struct InvalidHost;

/// Lowercase, strip one trailing dot, convert to ASCII with IDNA (UTS 46
/// through the URL standard's host parser), and parse IP literals.
pub fn normalize(raw: &str) -> Result<NormalizedHost, InvalidHost> {
    if raw.is_empty() || raw.len() > 253 + 2 {
        return Err(InvalidHost);
    }
    if let Some(inner) = raw.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or(InvalidHost)?;
        let ip: Ipv6Addr = inner.parse().map_err(|_| InvalidHost)?;
        return Ok(NormalizedHost {
            ascii: ip.to_string(),
            unicode: None,
            ip: Some(IpAddr::V6(ip)),
        });
    }
    let lower = raw.to_lowercase();
    let had_ascii_dot = lower.ends_with('.');
    let stripped = lower.strip_suffix('.').unwrap_or(&lower);
    if stripped.is_empty()
        || stripped.ends_with('.')
        || (had_ascii_dot && stripped.ends_with(['\u{3002}', '\u{ff0e}', '\u{ff61}']))
        || stripped.contains(['%', '@', '/', '\\', ':', ' '])
    {
        return Err(InvalidHost);
    }
    if ti_break!("egress-skip-idna") {
        return Ok(NormalizedHost {
            ascii: stripped.to_string(),
            unicode: None,
            ip: None,
        });
    }
    match url::Host::parse(stripped).map_err(|_| InvalidHost)? {
        url::Host::Domain(mut ascii) => {
            if let Some(trimmed) = ascii.strip_suffix('.') {
                if had_ascii_dot {
                    return Err(InvalidHost);
                }
                ascii = trimmed.to_string();
            }
            if ascii.is_empty() || ascii.ends_with('.') || !ascii.is_ascii() {
                return Err(InvalidHost);
            }
            let (unicode, result) = idna::domain_to_unicode(&ascii);
            let unicode = (result.is_ok() && unicode != ascii).then_some(unicode);
            Ok(NormalizedHost {
                ascii,
                unicode,
                ip: None,
            })
        }
        url::Host::Ipv4(ip) => Ok(NormalizedHost {
            ascii: ip.to_string(),
            unicode: None,
            ip: Some(IpAddr::V4(ip)),
        }),
        url::Host::Ipv6(ip) => Ok(NormalizedHost {
            ascii: ip.to_string(),
            unicode: None,
            ip: Some(IpAddr::V6(ip)),
        }),
    }
}

/// True for every address the egress proxy never connects to: `0.0.0.0/8`,
/// loopback, private, link-local, unique-local, `100.64.0.0/10`, multicast,
/// broadcast and the rest of `240.0.0.0/4`, IPv4-mapped and IPv4-compatible
/// IPv6, NAT64 (`64:ff9b::/96` and `64:ff9b:1::/48`), 6to4, Teredo, and the
/// deprecated site-local range.
pub fn is_refused(ip: IpAddr) -> bool {
    if ti_break!("egress-skip-private-ip") {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => is_refused_v4(v4),
        IpAddr::V6(v6) => is_refused_v6(v6),
    }
}

fn is_refused_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (a == 100 && (64..128).contains(&b))
        || ip.is_multicast()
        || a >= 240
}

fn is_refused_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (s[0] & 0xffc0) == 0xfe80 // link-local
        || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
        || (s[0] & 0xfe00) == 0xfc00 // unique-local
        || ip.to_ipv4_mapped().is_some() // ::ffff:0:0/96
        || (s[..5] == [0, 0, 0, 0, 0xffff] && s[5] == 0) // IPv4-translated ::ffff:0:0:0/96
        || s[..6] == [0, 0, 0, 0, 0, 0] // IPv4-compatible ::/96
        || s[..4] == [0x0100, 0, 0, 0] // discard prefix 100::/64
        || (s[0] == 0x64 && s[1] == 0xff9b && (s[2..6] == [0, 0, 0, 0] || s[2] == 1)) // NAT64
        || s[0] == 0x2002 // 6to4
        || (s[0] == 0x2001 && s[1] == 0) // Teredo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_address_table() {
        for refused in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.0.9",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "240.0.0.1",
            "::",
            "::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "::127.0.0.1",
            "::8.8.8.8",
            "64:ff9b::7f00:1",
            "64:ff9b::808:808",
            "64:ff9b:1::1",
            "2002:7f00:1::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        ] {
            let ip: IpAddr = refused.parse().unwrap();
            assert!(is_refused(ip), "{refused} must be refused");
        }
        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "140.82.112.3",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "2606:4700::1111",
            "2a00:1450:4001::200e",
        ] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(!is_refused(ip), "{allowed} must be allowed");
        }
    }

    #[test]
    fn normalize_table() {
        let n = normalize("GitHub.COM.").unwrap();
        assert_eq!(n.ascii, "github.com");
        assert_eq!(n.unicode, None);
        assert_eq!(n.ip, None);
        // Cyrillic "і" in place of the Latin "i".
        let lookalike = normalize("g\u{456}thub.com").unwrap();
        assert!(lookalike.ascii.starts_with("xn--"), "{}", lookalike.ascii);
        assert_ne!(lookalike.ascii, "github.com");
        assert_eq!(lookalike.unicode.as_deref(), Some("g\u{456}thub.com"));
        let punycode = normalize(&lookalike.ascii).unwrap();
        assert_eq!(punycode.unicode.as_deref(), Some("g\u{456}thub.com"));
        for (raw, ip) in [
            ("127.0.0.1", "127.0.0.1"),
            ("127.1", "127.0.0.1"),
            ("0x7f.0.0.1", "127.0.0.1"),
            ("2130706433", "127.0.0.1"),
            ("0177.0.0.1", "127.0.0.1"),
            ("[::1]", "::1"),
            ("[::ffff:7f00:1]", "::ffff:127.0.0.1"),
        ] {
            let n = normalize(raw).unwrap();
            assert_eq!(n.ip, Some(ip.parse().unwrap()), "{raw}");
            assert_eq!(n.ascii, ip.parse::<IpAddr>().unwrap().to_string());
        }
        for bad in [
            "",
            ".",
            "a..",
            "a b.com",
            "x@y.com",
            "[::1",
            "[fe80::1%25eth0]",
            "a/b",
            "exa%6dple.com",
        ] {
            assert!(normalize(bad).is_err(), "{bad:?} must be invalid");
        }
        // Unicode full-stop labels normalize cleanly without a trailing dot.
        for dotted in [
            "github.com\u{3002}",
            "github.com\u{ff0e}",
            "github.com\u{ff61}",
        ] {
            let n = normalize(dotted).unwrap();
            assert_eq!(n.ascii, "github.com", "{dotted:?}");
            assert_eq!(normalize(&n.ascii), Ok(n));
        }
        for double_dot in [
            "github.com\u{3002}\u{3002}",
            "github.com\u{3002}.",
            "github.com.\u{3002}",
            "github.com\u{ff0e}.",
            "127.0.0.1\u{3002}.",
        ] {
            assert!(
                normalize(double_dot).is_err(),
                "{double_dot:?} must be invalid"
            );
        }
        for v6 in ["::ffff:0:127.0.0.1", "::ffff:0:0:1", "100::1", "100::ffff"] {
            assert!(is_refused(v6.parse().unwrap()), "{v6} must be refused");
        }
    }

    #[test]
    fn prop_host_normalize_idempotent_and_refused_ranges() {
        let seed: u64 = std::env::var("TI_PROPTEST_SEED")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0x5449_0010_2026_1206);
        let cases: usize = std::env::var("TI_PROPTEST_CASES")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(512);
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };

        const LABELS: &[&str] = &["api", "GitHub", "g\u{456}thub", "ex-1", "sub"];
        const TLDS: &[&str] = &["com", "org", "io", "dev"];
        const DOTS: &[&str] = &["", ".", "\u{3002}", "\u{ff0e}", "\u{ff61}"];

        for case in 0..cases {
            let l1 = LABELS[(next() as usize) % LABELS.len()];
            let l2 = TLDS[(next() as usize) % TLDS.len()];
            let sep = if (next() & 1) == 0 { "." } else { "\u{3002}" };
            let trail = DOTS[(next() as usize) % DOTS.len()];
            let raw = format!("{l1}{sep}{l2}{trail}");
            let h = normalize(&raw).unwrap_or_else(|_| {
                panic!("Suite 10a valid host rejected (seed={seed:#x}, case={case}, raw={raw:?})")
            });
            assert!(h.ascii.is_ascii());
            assert!(
                !h.ascii.ends_with('.'),
                "Suite 10a trailing dot survived (seed={seed:#x}, case={case}, raw={raw:?}, ascii={:?})",
                h.ascii
            );
            assert_eq!(h.ascii, h.ascii.to_ascii_lowercase());
            assert_eq!(
                normalize(&h.ascii),
                Ok(h.clone()),
                "Suite 10a normalize not idempotent (seed={seed:#x}, case={case}, raw={raw:?})"
            );

            // Random refused IPv4 ranges (spec 6.5).
            let b2 = (next() & 0xff) as u8;
            let b3 = (next() & 0xff) as u8;
            let b4 = (next() & 0xff) as u8;
            let refused_v4 = [
                Ipv4Addr::new(0, b2, b3, b4),
                Ipv4Addr::new(10, b2, b3, b4),
                Ipv4Addr::new(100, 64 + (b2 % 64), b3, b4),
                Ipv4Addr::new(127, b2, b3, b4),
                Ipv4Addr::new(169, 254, b3, b4),
                Ipv4Addr::new(172, 16 + (b2 % 16), b3, b4),
                Ipv4Addr::new(192, 168, b3, b4),
                Ipv4Addr::new(224 + (b2 % 32), b2, b3, b4),
            ];
            for ip in refused_v4 {
                assert!(
                    is_refused(IpAddr::V4(ip)),
                    "Suite 10a refused IPv4 allowed: {ip}"
                );
                assert!(
                    is_refused(IpAddr::V6(ip.to_ipv6_mapped())),
                    "Suite 10a mapped IPv6 allowed: {ip}"
                );
            }
            let s6 = (next() & 0xffff) as u16;
            let s7 = (next() & 0xffff) as u16;
            for v6 in [
                Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, s6, s7),
                Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, s6, s7),
                Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, s6, s7),
                Ipv6Addr::new(0x0064, 0xff9b, 1, 0, 0, 0, s6, s7),
                Ipv6Addr::new(0x2002, s6, s7, 0, 0, 0, 0, 1),
                Ipv6Addr::new(0x2001, 0, s6, s7, 0, 0, 0, 1),
                Ipv6Addr::new(0xfc00 | (s6 & 0x01ff), 0, 0, 0, 0, 0, 0, 1),
                Ipv6Addr::new(0xfe80 | (s6 & 0x003f), 0, 0, 0, 0, 0, 0, 1),
                Ipv6Addr::new(0xfec0 | (s6 & 0x003f), 0, 0, 0, 0, 0, 0, 1),
            ] {
                assert!(
                    is_refused(IpAddr::V6(v6)),
                    "Suite 10a refused IPv6 allowed: {v6}"
                );
            }
        }
    }
}
