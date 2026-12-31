//! Sidecar hash check (spec 6.11): before every spawn of `ti-agent` and
//! every `session/new` or `session/load`, `ti-agent` and `ti-mcp-files` must
//! match the SHA-256 the core embedded at build time (CI-09 checks the
//! embedding in step 7).

use std::io::{ErrorKind, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "Your antivirus or another program removed or changed a component of Texas Inference (`{0}`). Restore it from quarantine or reinstall the app."
)]
pub struct SidecarChanged(pub String);

/// Checks one sidecar. `expected` is `None` only in development builds that
/// embed no hashes; a missing or non-regular file always fails.
pub fn verify(path: &Path, name: &str, expected: Option<&[u8; 32]>) -> Result<(), SidecarChanged> {
    let mut file = std::fs::File::open(path).map_err(|_| SidecarChanged(name.to_string()))?;
    let is_file = file.metadata().map(|meta| meta.is_file()).unwrap_or(false);
    if !is_file {
        return Err(SidecarChanged(name.to_string()));
    }
    if let Some(expected) = expected {
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65_536];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buf[..n]),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(SidecarChanged(name.to_string())),
            }
        }
        let actual: [u8; 32] = hasher.finalize().into();
        if !crate::secret::ct_eq(&actual, expected) {
            return Err(SidecarChanged(name.to_string()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_changed_sidecar_stops_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ti-agent");
        let err = verify(&path, "ti-agent", None).unwrap_err();
        assert!(err.to_string().contains("(`ti-agent`)"));
        // A directory at the sidecar path must fail even when `expected` is None.
        assert!(verify(dir.path(), "ti-agent", None).is_err());
        std::fs::write(&path, b"binary").unwrap();
        let good: [u8; 32] = Sha256::digest(b"binary").into();
        assert!(verify(&path, "ti-agent", Some(&good)).is_ok());
        std::fs::write(&path, b"changed").unwrap();
        assert!(verify(&path, "ti-agent", Some(&good)).is_err());
    }

    #[test]
    fn multi_chunk_streaming_hash_matches_and_catches_later_chunk_flip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ti-agent");
        let mut payload = vec![0x5au8; 160_000];
        let good: [u8; 32] = Sha256::digest(&payload).into();
        std::fs::write(&path, &payload).unwrap();
        assert!(verify(&path, "ti-agent", Some(&good)).is_ok());
        // Flip a byte in the second 64 KB chunk.
        payload[100_000] ^= 0xff;
        std::fs::write(&path, &payload).unwrap();
        assert!(verify(&path, "ti-agent", Some(&good)).is_err());
    }
}
