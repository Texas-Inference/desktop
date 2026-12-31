"""CLI runner for the 3-Tier Ripple-Guided Recursive QA Agent (AB-312).

Computes the ripple-guided test plan (Tier 1 diff+ripple unioned with Tier 2
Golden Smoke, Tier 2 smoke only, or Tier 3 full suite), executes Vitest locally
against the workspace, records a structured JSONL trace + metrics in the QA
ledger, and returns exit code 0 on pass or non-zero on failure.
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import time
from typing import Any, Sequence

# Ensure sibling imports work when invoked directly as `python3 tests/qa/run_qa_agent.py`.
_SCRIPT_DIR = Path(__file__).resolve().parent
if str(_SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(_SCRIPT_DIR))

from qa_ledger import DEFAULT_TRACE_FILE, record_trace  # noqa: E402
from ripple_map import RipplePlan, normalize_rel_path, plan_qa_run  # noqa: E402

_ANSI_ESCAPE_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
_TESTS_LINE_RE = re.compile(r"^\s*Tests\s+(.+)$", re.MULTILINE)
_FILES_LINE_RE = re.compile(r"^\s*Test Files\s+(.+)$", re.MULTILINE)
_COUNT_TOKEN_RE = re.compile(r"(\d+)\s+(passed|failed|skipped)")


def strip_ansi(text: str) -> str:
    return _ANSI_ESCAPE_RE.sub("", text)


def parse_vitest_counts(output: str, returncode: int, suite_count: int) -> tuple[int, int]:
    """Extract (passed, failed) test counts from Vitest stdout/stderr."""
    clean = strip_ansi(output)
    matches = _TESTS_LINE_RE.findall(clean)
    if not matches:
        matches = _FILES_LINE_RE.findall(clean)

    if matches:
        summary_line = matches[-1]
        counts = {label: int(num) for num, label in _COUNT_TOKEN_RE.findall(summary_line)}
        passed = counts.get("passed", 0)
        failed = counts.get("failed", 0)
        if passed > 0 or failed > 0:
            return passed, failed

    if returncode == 0:
        return suite_count, 0
    return 0, max(1, suite_count)


def to_ui_relative_test_path(repo_rel_path: str) -> str:
    """Convert repo-relative `ui/tests/Foo.test.tsx` to safe `./tests/Foo.test.tsx`."""
    norm = normalize_rel_path(repo_rel_path)
    prefix = "ui/"
    rel = norm[len(prefix) :] if norm.startswith(prefix) else norm
    if not rel.startswith("tests/") or rel.startswith("-"):
        raise ValueError(f"Refusing non-test Vitest target: {repo_rel_path!r}")
    # Prefixing `./` prevents CLI flag injection even if a filename ever started with `-`,
    # while preserving Vitest 5.x positional file filtering (Vitest's CAC parser ignores
    # positional filters passed after `--` and falls back to running the full suite).
    return f"./{rel}"


def _coerce_text(value: str | bytes | None) -> str:
    if value is None:
        return ""
    if isinstance(value, bytes):
        return value.decode("utf-8", errors="replace")
    return value


def run_qa_agent(
    repo_root: Path,
    *,
    tier: int = 1,
    base: str = "origin/main",
    head: str = "HEAD",
    changed_files: Sequence[str] | None = None,
    trace_file: Path | None = None,
    vitest_bin: Path | None = None,
    dry_run: bool = False,
    timeout_sec: float = 300.0,
) -> tuple[int, RipplePlan, dict[str, Any]]:
    """Plan, execute, and record a ripple-guided QA run."""
    if not math.isfinite(timeout_sec) or timeout_sec <= 0:
        raise ValueError(f"timeout_sec must be a positive finite number, got {timeout_sec!r}.")

    repo_root = repo_root.resolve()
    plan = plan_qa_run(
        repo_root,
        tier=tier,
        changed_files=changed_files,
        base=base,
        head=head,
    )

    resolved_trace = trace_file if trace_file is not None else (repo_root / DEFAULT_TRACE_FILE)
    if not resolved_trace.is_absolute():
        resolved_trace = repo_root / resolved_trace

    ripple_targets = {
        "hop_0": plan.hop_0,
        "hop_1": plan.hop_1,
        "hop_2": plan.hop_2,
        "targeted_tests": plan.targeted_tests,
        "golden_smoke_tests": plan.golden_smoke_tests,
        "qa_flows": plan.qa_flows,
    }

    if dry_run or not plan.selected_tests:
        trace = record_trace(
            resolved_trace,
            tier=plan.tier,
            changed_files=plan.changed_files,
            ripple_targets=ripple_targets,
            tests_run=plan.selected_tests,
            passed=0,
            failed=0,
            duration_ms=0.0,
        )
        return 0, plan, trace

    ui_dir = repo_root / "ui"
    resolved_vitest = (
        vitest_bin
        if vitest_bin is not None
        else (ui_dir / "node_modules" / ".bin" / "vitest")
    )
    if not resolved_vitest.exists():
        raise FileNotFoundError(
            f"Vitest binary not found at {resolved_vitest}. "
            "Install UI dependencies before running the QA agent."
        )

    vitest_targets = [to_ui_relative_test_path(p) for p in plan.selected_tests]
    cmd = [str(resolved_vitest), "run", *vitest_targets]

    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(ui_dir),
            capture_output=True,
            text=True,
            check=False,
            timeout=timeout_sec,
        )
    except subprocess.TimeoutExpired as exc:
        duration_ms = (time.perf_counter() - t0) * 1000.0
        trace = record_trace(
            resolved_trace,
            tier=plan.tier,
            changed_files=plan.changed_files,
            ripple_targets=ripple_targets,
            tests_run=plan.selected_tests,
            passed=0,
            failed=max(1, len(plan.selected_tests)),
            duration_ms=duration_ms,
        )
        trace["vitest_exit_code"] = 124
        trace["timed_out"] = True
        trace["vitest_stdout"] = _coerce_text(exc.stdout)
        trace["vitest_stderr"] = (
            _coerce_text(exc.stderr)
            + f"\nVitest timed out after {timeout_sec}s."
        ).strip()
        return 124, plan, trace

    duration_ms = (time.perf_counter() - t0) * 1000.0

    combined_output = f"{proc.stdout}\n{proc.stderr}"
    passed, failed = parse_vitest_counts(
        combined_output,
        proc.returncode,
        len(plan.selected_tests),
    )

    trace = record_trace(
        resolved_trace,
        tier=plan.tier,
        changed_files=plan.changed_files,
        ripple_targets=ripple_targets,
        tests_run=plan.selected_tests,
        passed=passed,
        failed=failed,
        duration_ms=duration_ms,
    )
    trace["vitest_exit_code"] = proc.returncode
    trace["vitest_stdout"] = proc.stdout
    trace["vitest_stderr"] = proc.stderr
    return proc.returncode, plan, trace


def format_report(plan: RipplePlan, trace: dict[str, Any], *, dry_run: bool = False) -> str:
    metrics = trace["metrics"]
    status = "DRY-RUN" if dry_run else ("PASS" if trace["failed"] == 0 and trace.get("vitest_exit_code", 0) == 0 else "FAIL")
    lines = [
        f"=== TI Desktop Ripple-Guided QA Report [{status}] ===",
        f"Run ID:           {trace['run_id']}",
        f"Tier:             {plan.tier}",
        f"Changed files:    {len(plan.changed_files)} ({', '.join(plan.changed_files) or 'none'})",
        f"1-hop dependents: {len(plan.hop_1)}",
        f"2-hop dependents: {len(plan.hop_2)}",
        f"Targeted suites:  {len(plan.targeted_tests)}",
        f"Golden smoke:     {len(plan.golden_smoke_tests)} ({', '.join(plan.golden_smoke_tests)})",
        f"Suites executed:  {len(plan.selected_tests)}",
        f"QA flows:         {len(plan.qa_flows)} ({', '.join(plan.qa_flows)})",
        f"Results:          {trace['passed']} passed, {trace['failed']} failed",
        f"Duration:         {trace['duration_ms']:.2f} ms ({metrics['ms_per_suite']:.2f} ms/suite)",
        f"Metrics:          precision={metrics['precision']:.4f}, escape_rate={metrics['escape_rate']:.4f}",
    ]
    return "\n".join(lines)


def _detect_repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run the 3-Tier Ripple-Guided Recursive QA Agent."
    )
    parser.add_argument("--repo-root", type=Path, default=_detect_repo_root())
    parser.add_argument("--base", default="origin/main", help="Git base ref for diff.")
    parser.add_argument("--head", default="HEAD", help="Git head ref for diff.")
    parser.add_argument(
        "--changed",
        nargs="+",
        default=None,
        help="Explicit repo-relative changed files (overrides git diff).",
    )
    parser.add_argument(
        "--tier",
        type=int,
        choices=(1, 2, 3),
        default=1,
        help="QA tier: 1=diff+ripple+smoke, 2=golden smoke, 3=full exploratory.",
    )
    parser.add_argument(
        "--trace-file",
        type=Path,
        default=None,
        help="Path to JSONL trace ledger (defaults to tests/qa/qa_traces.jsonl).",
    )
    parser.add_argument(
        "--vitest-bin",
        type=Path,
        default=None,
        help="Override path to vitest binary (defaults to ui/node_modules/.bin/vitest).",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=300.0,
        help="Vitest execution timeout in seconds (defaults to 300).",
    )
    parser.add_argument("--dry-run", action="store_true", help="Plan and log without running Vitest.")
    parser.add_argument("--json", action="store_true", help="Print JSON summary.")
    args = parser.parse_args(argv)

    exit_code, plan, trace = run_qa_agent(
        args.repo_root,
        tier=args.tier,
        base=args.base,
        head=args.head,
        changed_files=args.changed,
        trace_file=args.trace_file,
        vitest_bin=args.vitest_bin,
        dry_run=args.dry_run,
        timeout_sec=args.timeout,
    )

    if args.json:
        printable = {k: v for k, v in trace.items() if k not in ("vitest_stdout", "vitest_stderr")}
        print(json.dumps({"exit_code": exit_code, "plan": plan.to_dict(), "trace": printable}, indent=2))
    else:
        print(format_report(plan, trace, dry_run=args.dry_run))
        if exit_code != 0:
            if trace.get("vitest_stdout"):
                print("\n--- Vitest stdout ---\n" + trace["vitest_stdout"])
            if trace.get("vitest_stderr"):
                print("\n--- Vitest stderr ---\n" + trace["vitest_stderr"], file=sys.stderr)

    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
