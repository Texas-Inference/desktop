import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).parent
REPO = HERE.parent.parent
SCRIPT = HERE / "check_pnpm_licenses.py"
sys.path.insert(0, str(HERE))

from check_pnpm_licenses import satisfied  # noqa: E402

ALLOWED = {"MIT", "Apache-2.0", "ISC"}


def run(tmp_path, listing):
    path = tmp_path / "licenses.json"
    path.write_text(json.dumps(listing))
    return subprocess.run(
        [sys.executable, str(SCRIPT), str(path), "--deny", str(REPO / "deny.toml")],
        capture_output=True,
        text=True,
    )


def test_expressions():
    assert satisfied("MIT", ALLOWED)
    assert satisfied("Apache-2.0 OR MIT", ALLOWED)
    assert satisfied("(MIT OR GPL-3.0) AND ISC", ALLOWED)
    assert not satisfied("GPL-3.0", ALLOWED)
    assert not satisfied("MIT AND GPL-3.0", ALLOWED)
    assert not satisfied("Apache-2.0 WITH LLVM-exception", ALLOWED)
    assert not satisfied("", ALLOWED)


def test_allowed_listing_passes(tmp_path):
    result = run(tmp_path, {"MIT": [{"name": "react", "versions": ["19.0.0"]}]})
    assert result.returncode == 0, result.stdout
    assert "PASS CI-02" in result.stdout


def test_break_gpl_dependency_fails(tmp_path):
    result = run(
        tmp_path,
        {
            "MIT": [{"name": "react", "versions": ["19.0.0"]}],
            "GPL-3.0-only": [{"name": "copyleft-widget", "versions": ["1.0.0"]}],
        },
    )
    assert result.returncode == 1
    assert "copyleft-widget" in result.stdout
