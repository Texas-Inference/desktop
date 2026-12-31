"""CI-02 bans: deny.toml fails a planted wildcard dependency and a denied crate.

Needs cargo-deny and a crates.io index cache, so it is skipped where cargo-deny
is missing (the `lint` job). The `licenses` job runs it.
"""

import pathlib
import shutil
import subprocess
import sys

import pytest

REPO = pathlib.Path(__file__).resolve().parent.parent.parent

pytestmark = pytest.mark.skipif(shutil.which("cargo-deny") is None, reason="cargo-deny is not installed")


def planted_crate(tmp_path, dependency):
    crate = tmp_path / "planted"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("")
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "planted"\nversion = "0.1.0"\nedition = "2021"\n'
        'license = "MIT"\npublish = false\n\n'
        f"[dependencies]\n{dependency}\n\n[workspace]\n"
    )
    subprocess.run(["cargo", "generate-lockfile"], cwd=crate, check=True, capture_output=True)
    config = tmp_path / "deny.toml"
    subprocess.run(
        [
            sys.executable,
            str(REPO / "harness" / "tools" / "deny_config.py"),
            str(REPO / "deny.toml"),
            str(REPO / "harness" / "advisories-accepted.toml"),
            str(config),
        ],
        check=True,
    )
    return crate, config


def deny_bans(crate, config):
    return subprocess.run(
        ["cargo", "deny", "--manifest-path", str(crate / "Cargo.toml"), "--config", str(config), "check", "bans"],
        capture_output=True,
        text=True,
    )


def test_pinned_dependency_passes(tmp_path):
    crate, config = planted_crate(tmp_path, 'itoa = "1"')
    result = deny_bans(crate, config)
    assert result.returncode == 0, result.stderr


def test_break_wildcard_dependency_fails(tmp_path):
    crate, config = planted_crate(tmp_path, 'itoa = "*"')
    result = deny_bans(crate, config)
    assert result.returncode != 0
    assert "wildcard" in result.stderr


def test_break_denied_crate_fails(tmp_path):
    crate, config = planted_crate(tmp_path, 'native-tls = "0.2"')
    result = deny_bans(crate, config)
    assert result.returncode != 0
    assert "native-tls" in result.stderr
