"""Every ti_break! fault point has tests/breaks/<id>.toml, and every toml
names a real fault point and a real test (spec 12)."""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BREAKS = ROOT / "tests" / "breaks"
# Used only by the macro's own unit test.
NOT_A_BREAK = {"no-such-break"}


def fault_points() -> dict[str, set[Path]]:
    found: dict[str, set[Path]] = {}
    for path in (ROOT / "crates").rglob("*.rs"):
        if "target" in path.parts:
            continue
        for match in re.finditer(r'ti_break!\("([a-z0-9-]+)"\)', path.read_text(encoding="utf-8")):
            found.setdefault(match.group(1), set()).add(path)
    return {k: v for k, v in found.items() if k not in NOT_A_BREAK}


def registry() -> dict[str, dict]:
    return {
        path.stem: tomllib.loads(path.read_text(encoding="utf-8"))
        for path in BREAKS.glob("*.toml")
    }


def test_every_fault_point_has_a_toml():
    missing = set(fault_points()) - set(registry())
    assert not missing, f"fault points without tests/breaks/<id>.toml: {sorted(missing)}"


def test_every_toml_names_a_real_fault_point_and_test():
    points = fault_points()
    sources = "\n".join(
        p.read_text(encoding="utf-8") for p in (ROOT / "crates").rglob("*.rs") if "target" not in p.parts
    )
    for stem, data in registry().items():
        assert data["id"] == stem, f"{stem}.toml has id {data['id']}"
        assert data["kind"] == "fault_point"
        assert re.fullmatch(r"(UT|IT|EG|CI)-\d\d", data["spec"]), data["spec"]
        assert stem in points, f"{stem}: no ti_break!(\"{stem}\") in the crates"
        fault_file = ROOT / data["fault_point"]
        assert fault_file in points[stem], f"{stem}: fault_point {data['fault_point']} does not hold it"
        test_name = data["test"].rsplit("::", 1)[-1]
        assert re.search(rf"\bfn {re.escape(test_name)}\b", sources), f"{stem}: no test fn {test_name}"
        assert "--features breaks" in data["command"]
        assert data["command"].endswith(f"--exact {data['test']}")


def test_runner_requires_the_test_to_run():
    import importlib.util

    spec = importlib.util.spec_from_file_location("run_breaks", BREAKS / "run_breaks.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    assert module.ran_one_test("\nrunning 1 test\ntest x ... FAILED\n")
    assert not module.ran_one_test("\nrunning 0 tests\n")
    assert not module.ran_one_test("error[E0425]: cannot find value")
