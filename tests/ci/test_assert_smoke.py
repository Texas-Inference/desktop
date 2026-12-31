"""Tests for assert_smoke.py (CI-05). Run with `python3 -m pytest -q tests/ci`."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).with_name("assert_smoke.py")

PHASE1 = {
    "ui_rendered": True,
    "regions": ["sidebar", "chat", "rightPanel"],
    "harness_initialized": None,
    "acp_protocol": None,
    "sandboxed": None,
}

PHASE5 = {
    **PHASE1,
    "harness_initialized": True,
    "acp_protocol": 1,
    "sandboxed": True,
}


def run(tmp_path, report, *args):
    path = tmp_path / "smoke.json"
    if report is not None:
        path.write_text(report if isinstance(report, str) else json.dumps(report))
    return subprocess.run(
        [sys.executable, str(SCRIPT), str(path), *args],
        capture_output=True,
        text=True,
        check=False,
    )


def test_phase1_passes_on_good_report(tmp_path):
    result = run(tmp_path, PHASE1, "--phase", "1")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "PASS" in result.stdout


def test_phase1_accepts_regions_in_any_order(tmp_path):
    report = {**PHASE1, "regions": ["rightPanel", "sidebar", "chat"]}
    assert run(tmp_path, report, "--phase", "1").returncode == 0


@pytest.mark.parametrize(
    "regions",
    [
        ["sidebar", "chat"],
        ["sidebar", "chat", "rightPanel", "extra"],
        ["sidebar", "chat", "chat"],
        [],
    ],
)
def test_phase1_fails_on_wrong_regions(tmp_path, regions):
    result = run(tmp_path, {**PHASE1, "regions": regions}, "--phase", "1")
    assert result.returncode == 1
    assert "FAIL" in result.stdout


def test_phase1_fails_when_ui_not_rendered(tmp_path):
    result = run(tmp_path, {**PHASE1, "ui_rendered": False}, "--phase", "1")
    assert result.returncode == 1


def test_phase1_fails_when_ui_rendered_is_not_a_bool(tmp_path):
    assert run(tmp_path, {**PHASE1, "ui_rendered": "true"}, "--phase", "1").returncode == 1


def test_phase1_fails_on_missing_report(tmp_path):
    assert run(tmp_path, None, "--phase", "1").returncode == 1


def test_phase1_fails_on_bad_json(tmp_path):
    assert run(tmp_path, "{not json", "--phase", "1").returncode == 1


def test_phase1_fails_on_missing_field(tmp_path):
    report = dict(PHASE1)
    del report["sandboxed"]
    assert run(tmp_path, report, "--phase", "1").returncode == 1


def test_phase5_passes_on_full_report(tmp_path):
    result = run(tmp_path, PHASE5, "--phase", "5", "--os", "macos")
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.parametrize("field", ["harness_initialized", "acp_protocol", "sandboxed"])
def test_phase5_fails_on_null_harness_fields(tmp_path, field):
    result = run(tmp_path, {**PHASE5, field: None}, "--phase", "5", "--os", "macos")
    assert result.returncode == 1


def test_phase5_fails_on_phase1_report(tmp_path):
    for os_name in ("macos", "windows", "linux"):
        assert run(tmp_path, PHASE1, "--phase", "5", "--os", os_name).returncode == 1


def test_phase5_fails_on_missing_region(tmp_path):
    report = {**PHASE5, "regions": ["sidebar", "chat"]}
    assert run(tmp_path, report, "--phase", "5", "--os", "macos").returncode == 1


def test_phase5_fails_when_harness_not_initialized(tmp_path):
    report = {**PHASE5, "harness_initialized": False}
    assert run(tmp_path, report, "--phase", "5", "--os", "windows").returncode == 1


@pytest.mark.parametrize("value", ["1", 1.5, True])
def test_phase5_requires_integer_acp_protocol(tmp_path, value):
    report = {**PHASE5, "acp_protocol": value}
    assert run(tmp_path, report, "--phase", "5", "--os", "macos").returncode == 1


def test_phase5_requires_sandboxed_true_on_macos(tmp_path):
    report = {**PHASE5, "sandboxed": False}
    assert run(tmp_path, report, "--phase", "5", "--os", "macos").returncode == 1


def test_phase5_does_not_require_sandbox_on_windows(tmp_path):
    report = {**PHASE5, "sandboxed": False}
    assert run(tmp_path, report, "--phase", "5", "--os", "windows").returncode == 0


def test_phase_is_required(tmp_path):
    assert run(tmp_path, PHASE1).returncode != 0
