"""Comprehensive unit and end-to-end tests for AB-312 Ripple-Guided QA Agent."""

from __future__ import annotations

import json
import math
import os
from pathlib import Path
import stat
import sys

import pytest

_QA_DIR = Path(__file__).resolve().parent
if str(_QA_DIR) not in sys.path:
    sys.path.insert(0, str(_QA_DIR))

import qa_ledger  # noqa: E402
import ripple_map  # noqa: E402
import run_qa_agent  # noqa: E402


def _write(base: Path, rel: str, content: str) -> Path:
    path = base / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _make_synthetic_repo(tmp_path: Path) -> Path:
    """Create a synthetic UI repo with 1-hop, 2-hop, 3-hop, and golden smoke files."""
    # Core lib -> component (1-hop) -> modal (2-hop) -> root screen (3-hop)
    _write(tmp_path, "ui/src/lib/ciRunner.ts", "export const TIER = 4;\n")
    _write(
        tmp_path,
        "ui/src/components/CiRunnerPanel.tsx",
        """
        // import { Fake } from './ignored';
        /* export * from './alsoIgnored'; */
        import { TIER } from "../lib/ciRunner";
        export function CiRunnerPanel() { return TIER; }
        """,
    )
    _write(
        tmp_path,
        "ui/src/components/SettingsModal.tsx",
        """
        import {
          CiRunnerPanel,
        } from "./CiRunnerPanel";
        export function SettingsModal() { return CiRunnerPanel(); }
        """,
    )
    _write(
        tmp_path,
        "ui/src/screens/Main.tsx",
        """
        import { SettingsModal } from "../components/SettingsModal";
        export function Main() { return SettingsModal(); }
        """,
    )
    # Unrelated feature
    _write(tmp_path, "ui/src/components/SpeechPanel.tsx", "export const Speech = 1;\n")
    _write(
        tmp_path,
        "ui/tests/Speech.test.tsx",
        'import { Speech } from "../src/components/SpeechPanel";\n',
    )
    # Tests targeting CiRunnerPanel (via SettingsModal) and Main
    _write(
        tmp_path,
        "ui/tests/CiRunner.test.tsx",
        'import { SettingsModal } from "../src/components/SettingsModal";\n',
    )
    _write(
        tmp_path,
        "ui/tests/MainScreen.test.tsx",
        'const { Main } = await import("../src/screens/Main");\n',
    )
    # Golden Critical Path Smoke suites
    _write(tmp_path, "ui/tests/smoke.test.tsx", 'vi.mock("../src/lib/ciRunner");\n')
    _write(tmp_path, "ui/tests/AppShell.test.tsx", "export {};\n")
    _write(tmp_path, "ui/tests/FirstRun.test.tsx", "export {};\n")
    return tmp_path


class TestRippleGraphMapper:
    def test_parse_es_imports_handles_multiline_type_reexport_dynamic_and_comments(self) -> None:
        source = """
        // import { Nope } from "./commented-line";
        /*
         * import { Nope2 } from "./commented-block";
         */
        import React from "react";
        import type { Foo } from "./types";
        import {
          Bar,
          Baz,
        } from "../lib/bar";
        import "./sideEffect";
        export { qux } from "./reexport";
        export * from "./barrel";
        const mod = await import("../screens/Main");
        vi.mock("../core/ipc", () => ({}));
        const literal = "// not a comment";
        """
        specs = ripple_map.parse_es_imports(source)
        assert specs == [
            "../core/ipc",
            "../lib/bar",
            "../screens/Main",
            "./barrel",
            "./reexport",
            "./sideEffect",
            "./types",
        ]

    def test_one_hop_and_two_hop_traversal(self, tmp_path: Path) -> None:
        repo = _make_synthetic_repo(tmp_path)
        plan = ripple_map.plan_qa_run(
            repo,
            tier=1,
            changed_files=["ui/src/components/CiRunnerPanel.tsx"],
        )

        assert plan.hop_0 == ["ui/src/components/CiRunnerPanel.tsx"]
        assert plan.hop_1 == ["ui/src/components/SettingsModal.tsx"]
        assert "ui/src/screens/Main.tsx" in plan.hop_2
        assert "ui/tests/CiRunner.test.tsx" in plan.hop_2
        assert "ui/tests/CiRunner.test.tsx" in plan.targeted_tests
        assert "ui/tests/MainScreen.test.tsx" in plan.targeted_tests
        # Unrelated Speech test must not be pulled into Tier 1
        assert "ui/tests/Speech.test.tsx" not in plan.selected_tests
        # Golden smoke MUST always be unioned in Tier 1
        for smoke in ripple_map.GOLDEN_SMOKE_SUITES:
            assert smoke in plan.selected_tests
        assert "flow:settings-ci-runner" in plan.qa_flows
        assert "flow:settings-modal" in plan.qa_flows

    def test_cycle_safety_in_import_graph(self, tmp_path: Path) -> None:
        # 2-cycle: a <-> b, plus 3-cycle: b -> c -> a
        _write(tmp_path, "ui/src/a.ts", 'import { b } from "./b"; export const a = b;\n')
        _write(tmp_path, "ui/src/b.ts", 'import { a } from "./a"; import { c } from "./c"; export const b = a + c;\n')
        _write(tmp_path, "ui/src/c.ts", 'import { a } from "./a"; export const c = a;\n')
        _write(tmp_path, "ui/tests/Cycle.test.ts", 'import { c } from "../src/c";\n')

        plan = ripple_map.plan_qa_run(tmp_path, tier=1, changed_files=["ui/src/a.ts"])
        assert plan.hop_0 == ["ui/src/a.ts"]
        assert plan.hop_1 == ["ui/src/b.ts", "ui/src/c.ts"]
        assert plan.hop_2 == ["ui/tests/Cycle.test.ts"]
        assert "ui/tests/Cycle.test.ts" in plan.targeted_tests
        # Ensure no node appears in multiple hop buckets
        assert set(plan.hop_0).isdisjoint(plan.hop_1)
        assert set(plan.hop_0).isdisjoint(plan.hop_2)
        assert set(plan.hop_1).isdisjoint(plan.hop_2)

    def test_tier_1_2_3_selection(self, tmp_path: Path) -> None:
        repo = _make_synthetic_repo(tmp_path)

        tier2 = ripple_map.plan_qa_run(repo, tier=2)
        assert tier2.selected_tests == list(ripple_map.GOLDEN_SMOKE_SUITES)
        assert tier2.qa_flows == sorted(ripple_map.GOLDEN_SMOKE_FLOWS)

        tier3 = ripple_map.plan_qa_run(repo, tier=3, changed_files=[])
        assert set(tier3.selected_tests) == {
            "ui/tests/AppShell.test.tsx",
            "ui/tests/CiRunner.test.tsx",
            "ui/tests/FirstRun.test.tsx",
            "ui/tests/MainScreen.test.tsx",
            "ui/tests/Speech.test.tsx",
            "ui/tests/smoke.test.tsx",
        }
        assert "flow:settings-ci-runner" in tier3.qa_flows
        assert "flow:voice-stt" in tier3.qa_flows

        with pytest.raises(ValueError, match="Unsupported tier"):
            ripple_map.plan_qa_run(repo, tier=4, changed_files=[])

    def test_live_ab311_ripple_discovery(self) -> None:
        repo_root = Path(__file__).resolve().parents[2]
        plan = ripple_map.plan_qa_run(
            repo_root,
            tier=1,
            changed_files=["ui/src/components/CiRunnerPanel.tsx"],
        )
        assert "ui/src/components/SettingsModal.tsx" in plan.hop_1
        assert "ui/tests/CiRunner.test.tsx" in plan.hop_2
        assert "ui/tests/CiRunner.test.tsx" in plan.selected_tests
        for smoke in ripple_map.GOLDEN_SMOKE_SUITES:
            assert smoke in plan.selected_tests
        assert "flow:settings-ci-runner" in plan.qa_flows


class TestQaLedgerAndDpo:
    def test_compute_metrics_math(self) -> None:
        # Clean green run
        clean = qa_ledger.compute_metrics(
            ["ui/tests/CiRunner.test.tsx", "ui/tests/smoke.test.tsx"],
            failed=0,
            caught_bugs=0,
            escaped_bugs=0,
            duration_ms=500.0,
        )
        assert clean == {"precision": 1.0, "escape_rate": 0.0, "ms_per_suite": 250.0}

        # Partial catch with 1 escape
        partial = qa_ledger.compute_metrics(
            ["t1", "t2", "t3", "t4"],
            failed=0,
            caught_bugs=1,
            escaped_bugs=1,
            duration_ms=800.0,
        )
        assert partial == {"precision": 0.25, "escape_rate": 0.5, "ms_per_suite": 200.0}

        # Total escape (missed bug)
        missed = qa_ledger.compute_metrics(
            ["t1", "t2"],
            failed=0,
            caught_bugs=0,
            escaped_bugs=2,
            duration_ms=100.0,
        )
        assert missed == {"precision": 0.0, "escape_rate": 1.0, "ms_per_suite": 50.0}

        # Empty run
        empty = qa_ledger.compute_metrics([], duration_ms=0.0)
        assert empty == {"precision": 0.0, "escape_rate": 0.0, "ms_per_suite": 0.0}

    def test_trace_recording_and_loading(self, tmp_path: Path) -> None:
        trace_path = tmp_path / "qa_traces.jsonl"
        entry = qa_ledger.record_trace(
            trace_path,
            tier=1,
            changed_files=["ui/src/components/CiRunnerPanel.tsx"],
            ripple_targets={"hop_1": ["ui/src/components/SettingsModal.tsx"]},
            tests_run=["ui/tests/CiRunner.test.tsx", "ui/tests/smoke.test.tsx"],
            passed=20,
            failed=0,
            duration_ms=420.0,
            escaped_bugs=[],
            run_id="qa-test-001",
            timestamp="2026-12-15T00:00:00Z",
        )
        assert entry["run_id"] == "qa-test-001"
        assert entry["metrics"]["ms_per_suite"] == 210.0
        loaded = qa_ledger.load_traces(trace_path)
        assert len(loaded) == 1
        assert loaded[0]["run_id"] == "qa-test-001"
        assert loaded[0]["passed"] == 20

    def test_bug_graduation_and_dpo_pair_export(self, tmp_path: Path) -> None:
        bank_path = tmp_path / "escaped_bugs.json"
        dpo_path = tmp_path / "dpo_pairs.jsonl"

        qa_ledger.graduate_bug(
            bank_path,
            bug_id="BUG-101",
            title="CI Runner vCPU radiogroup broke keyboard navigation",
            changed_files=["ui/src/components/CiRunnerPanel.tsx"],
            catching_test="ui/tests/CiRunner.test.tsx",
            missed_by_policy="tier2-smoke-only",
            qa_flow_id="flow:settings-ci-runner",
            severity="high",
        )
        qa_ledger.graduate_bug(
            bank_path,
            bug_id="BUG-102",
            title="App boot smoke regression",
            changed_files=["ui/src/screens/Main.tsx"],
            catching_test="ui/tests/smoke.test.tsx",
            missed_by_policy="none",
            qa_flow_id="flow:app-boot-smoke",
            severity="critical",
        )
        # Re-graduating BUG-101 updates in place without creating duplicates
        qa_ledger.graduate_bug(
            bank_path,
            bug_id="BUG-101",
            title="CI Runner vCPU radiogroup broke ArrowRight navigation",
            changed_files=["ui/src/components/CiRunnerPanel.tsx"],
            catching_test="ui/tests/CiRunner.test.tsx",
            missed_by_policy="tier2-smoke-only",
            qa_flow_id="flow:settings-ci-runner",
            severity="high",
        )

        bugs = qa_ledger.load_bug_bank(bank_path)
        assert len(bugs) == 2
        assert bugs[0]["title"].endswith("ArrowRight navigation")

        # Baseline only runs smoke.test.tsx -> misses BUG-101, catches BUG-102
        def baseline_policy(_changed: list[str]) -> tuple[list[str], list[str]]:
            return (["ui/tests/smoke.test.tsx"], ["flow:app-boot-smoke"])

        # Candidate runs ripple-guided suites -> catches both BUG-101 and BUG-102
        def candidate_policy(changed: list[str]) -> tuple[list[str], list[str]]:
            tests = ["ui/tests/smoke.test.tsx"]
            flows = ["flow:app-boot-smoke"]
            if any("CiRunner" in f for f in changed):
                tests.append("ui/tests/CiRunner.test.tsx")
                flows.append("flow:settings-ci-runner")
            return (tests, flows)

        base_eval = qa_ledger.evaluate_policy(bugs, baseline_policy, policy_name="baseline")
        cand_eval = qa_ledger.evaluate_policy(bugs, candidate_policy, policy_name="ripple-v1")
        assert base_eval["caught_bugs"] == 1
        assert base_eval["escaped_bugs"] == 1
        assert base_eval["metrics"]["escape_rate"] == 0.5
        assert cand_eval["caught_bugs"] == 2
        assert cand_eval["escaped_bugs"] == 0
        assert cand_eval["metrics"]["escape_rate"] == 0.0

        pairs = qa_ledger.export_dpo_pairs(
            bank_path,
            baseline_policy,
            candidate_policy,
            baseline_name="tier2-smoke-only",
            candidate_name="tier1-ripple-v1",
            output_path=dpo_path,
        )
        # Only BUG-101 was caught by candidate and missed by baseline
        assert len(pairs) == 1
        pair = pairs[0]
        assert pair["prompt"]["bug_id"] == "BUG-101"
        assert pair["chosen"]["policy"] == "tier1-ripple-v1"
        assert pair["chosen"]["caught"] is True
        assert "ui/tests/CiRunner.test.tsx" in pair["chosen"]["selected_tests"]
        assert pair["rejected"]["policy"] == "tier2-smoke-only"
        assert pair["rejected"]["caught"] is False

        written_lines = dpo_path.read_text(encoding="utf-8").strip().splitlines()
        assert len(written_lines) == 1
        assert json.loads(written_lines[0])["prompt"]["bug_id"] == "BUG-101"


class TestCliRunner:
    def _make_fake_vitest(self, path: Path, *, exit_code: int, stdout: str) -> Path:
        script = f"#!/bin/sh\ncat <<'EOF'\n{stdout}\nEOF\nexit {exit_code}\n"
        path.write_text(script, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        return path

    def test_cli_end_to_end_pass_and_fail_and_dry_run(self, tmp_path: Path) -> None:
        repo = _make_synthetic_repo(tmp_path)
        trace_path = tmp_path / "traces" / "qa_traces.jsonl"

        pass_vitest = self._make_fake_vitest(
            tmp_path / "vitest-pass.sh",
            exit_code=0,
            stdout=" Test Files  5 passed (5)\n      Tests  32 passed (32)\n",
        )
        rc = run_qa_agent.main(
            [
                "--repo-root",
                str(repo),
                "--changed",
                "ui/src/components/CiRunnerPanel.tsx",
                "--tier",
                "1",
                "--trace-file",
                str(trace_path),
                "--vitest-bin",
                str(pass_vitest),
            ]
        )
        assert rc == 0

        fail_vitest = self._make_fake_vitest(
            tmp_path / "vitest-fail.sh",
            exit_code=1,
            stdout=" Test Files  1 failed | 4 passed (5)\n      Tests  2 failed | 30 passed (32)\n",
        )
        rc_fail = run_qa_agent.main(
            [
                "--repo-root",
                str(repo),
                "--changed",
                "ui/src/components/CiRunnerPanel.tsx",
                "--tier",
                "1",
                "--trace-file",
                str(trace_path),
                "--vitest-bin",
                str(fail_vitest),
            ]
        )
        assert rc_fail == 1

        rc_dry = run_qa_agent.main(
            [
                "--repo-root",
                str(repo),
                "--changed",
                "ui/src/components/CiRunnerPanel.tsx",
                "--tier",
                "1",
                "--trace-file",
                str(trace_path),
                "--dry-run",
                "--json",
            ]
        )
        assert rc_dry == 0

        traces = qa_ledger.load_traces(trace_path)
        assert len(traces) == 3
        assert traces[0]["passed"] == 32 and traces[0]["failed"] == 0
        assert traces[1]["passed"] == 30 and traces[1]["failed"] == 2
        assert traces[2]["passed"] == 0 and traces[2]["failed"] == 0


class TestHardeningRegressions:
    def test_symlink_refusal_in_discover_ui_files(self, tmp_path: Path) -> None:
        repo = _make_synthetic_repo(tmp_path / "repo")
        outside_file = _write(tmp_path / "outside", "secret.ts", "export const SECRET = 1;\n")
        symlink_escape = repo / "ui" / "src" / "escape.ts"
        os.symlink(outside_file, symlink_escape)

        internal_target = repo / "ui" / "src" / "lib" / "ciRunner.ts"
        symlink_internal = repo / "ui" / "src" / "alias.ts"
        os.symlink(internal_target, symlink_internal)

        discovered = ripple_map.discover_ui_files(repo)
        assert "ui/src/escape.ts" not in discovered
        assert "ui/src/alias.ts" not in discovered
        assert "ui/src/lib/ciRunner.ts" in discovered

    def test_git_ref_injection_rejected(self, tmp_path: Path) -> None:
        for bad_ref in (
            "--output=/tmp/pwned",
            "-n",
            "origin/main --stat",
            "HEAD\x00evil",
            "",
        ):
            with pytest.raises(ValueError):
                ripple_map.get_git_changed_files(tmp_path, base=bad_ref, head="HEAD")
            with pytest.raises(ValueError):
                ripple_map.get_git_changed_files(tmp_path, base="origin/main", head=bad_ref)

    def test_absolute_and_traversal_paths_rejected_and_filtered(self, tmp_path: Path) -> None:
        for bad_path in (
            "/etc/passwd",
            "../outside.ts",
            "ui/src/../../outside.ts",
            "ui/src/../lib/ciRunner.ts",
            "C:\\Windows\\win.ini",
            "ui/src/bad\x00.ts",
        ):
            with pytest.raises(ValueError):
                ripple_map.normalize_rel_path(bad_path)

        repo = _make_synthetic_repo(tmp_path)
        plan = ripple_map.plan_qa_run(
            repo,
            tier=1,
            changed_files=[
                "/etc/passwd",
                "../../outside.ts",
                "ui/src/components/CiRunnerPanel.tsx",
            ],
        )
        assert plan.changed_files == ["ui/src/components/CiRunnerPanel.tsx"]

    def test_non_finite_and_negative_duration_clamped(self, tmp_path: Path) -> None:
        for bad_duration in (math.inf, -math.inf, math.nan, -42.5):
            metrics = qa_ledger.compute_metrics(["ui/tests/smoke.test.tsx"], duration_ms=bad_duration)
            assert metrics["ms_per_suite"] == 0.0
            assert math.isfinite(metrics["ms_per_suite"])

        trace_path = tmp_path / "qa_traces.jsonl"
        entry = qa_ledger.record_trace(
            trace_path,
            tier=1,
            changed_files=[],
            ripple_targets={},
            tests_run=["ui/tests/smoke.test.tsx"],
            passed=1,
            failed=0,
            duration_ms=float("nan"),
        )
        assert entry["duration_ms"] == 0.0
        assert entry["metrics"]["ms_per_suite"] == 0.0

    def test_corrupt_jsonl_traces_and_corrupt_bug_bank(self, tmp_path: Path) -> None:
        trace_path = tmp_path / "qa_traces.jsonl"
        trace_path.write_text(
            "\n".join(
                [
                    "{not valid json",
                    '["a", "list", "not", "a", "dict"]',
                    "42",
                    json.dumps({"run_id": "qa-ok-1", "passed": 5, "failed": 0}),
                    "truncated{",
                ]
            )
            + "\n",
            encoding="utf-8",
        )
        loaded = qa_ledger.load_traces(trace_path)
        assert len(loaded) == 1
        assert loaded[0]["run_id"] == "qa-ok-1"

        bad_json_bank = tmp_path / "bad_json.json"
        bad_json_bank.write_text("{corrupt json", encoding="utf-8")
        with pytest.raises(ValueError, match="Malformed bug bank JSON"):
            qa_ledger.load_bug_bank(bad_json_bank)

        non_dict_bank = tmp_path / "non_dict.json"
        non_dict_bank.write_text('["not", "a", "dict"]', encoding="utf-8")
        with pytest.raises(ValueError, match="root must be a JSON object"):
            qa_ledger.load_bug_bank(non_dict_bank)

    def test_vitest_timeout_returns_124_and_records_failed_trace(self, tmp_path: Path) -> None:
        repo = _make_synthetic_repo(tmp_path)
        trace_path = tmp_path / "traces" / "qa_traces.jsonl"

        slow_vitest = tmp_path / "vitest-slow.sh"
        slow_vitest.write_text("#!/bin/sh\nsleep 5\n", encoding="utf-8")
        slow_vitest.chmod(slow_vitest.stat().st_mode | stat.S_IXUSR)

        rc = run_qa_agent.main(
            [
                "--repo-root",
                str(repo),
                "--changed",
                "ui/src/components/CiRunnerPanel.tsx",
                "--tier",
                "1",
                "--trace-file",
                str(trace_path),
                "--vitest-bin",
                str(slow_vitest),
                "--timeout",
                "0.1",
            ]
        )
        assert rc == 124
        traces = qa_ledger.load_traces(trace_path)
        assert len(traces) == 1
        assert traces[0]["passed"] == 0
        assert traces[0]["failed"] >= 1

