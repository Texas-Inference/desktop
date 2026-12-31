"""The release guard (audit m2): `breaks` and `test-upstream` are refused in
any build marked with TI_RELEASE_BUILD=1, even with debug assertions on.
The unit job also runs the real cargo check."""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CORE = ROOT / "crates" / "ti-core"


def test_build_script_sets_ti_release_from_the_variable():
    text = (CORE / "build.rs").read_text(encoding="utf-8")
    assert "rerun-if-env-changed=TI_RELEASE_BUILD" in text
    assert 'Ok("1")' in text and "rustc-cfg=ti_release" in text


def test_both_features_are_refused_under_ti_release():
    text = (CORE / "src" / "breaks.rs").read_text(encoding="utf-8")
    guards = re.findall(r"#\[cfg\(([^\n]*)\)\]\ncompile_error!", text)
    assert any('feature = "breaks"' in g and "ti_release" in g for g in guards), guards
    assert any('feature = "test-upstream"' in g and "ti_release" in g for g in guards), guards


def test_shipping_builds_set_the_variable():
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    if "  build-app:" in ci and "  smoke:" in ci:
        build_app = ci[ci.index("  build-app:") : ci.index("  smoke:")]
        assert 'TI_RELEASE_BUILD: "1"' in build_app
    else:
        assert "check_release_guard.py" in ci


def test_pathguard_breaks_are_refused_under_ti_release():
    guard = ROOT / "crates" / "ti-pathguard"
    build = (guard / "build.rs").read_text(encoding="utf-8")
    assert "rerun-if-env-changed=TI_RELEASE_BUILD" in build and "rustc-cfg=ti_release" in build
    text = (guard / "src" / "breaks.rs").read_text(encoding="utf-8")
    guards = re.findall(r"#\[cfg\(([^\n]*)\)\]\ncompile_error!", text)
    assert any('feature = "breaks"' in g and "ti_release" in g for g in guards), guards
