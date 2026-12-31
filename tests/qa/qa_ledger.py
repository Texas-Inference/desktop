"""Recursive QA trace ledger, metrics engine, bug graduation, and DPO export.

Stores structured JSONL QA run traces (``tests/qa/qa_traces.jsonl`` by default)
and a versioned escaped-bug eval bank (``tests/qa/escaped_bugs.json``) so
candidate QA targeting policies can be scored against historical escapes and
export DPO-ready preference pairs when a candidate catches a bug the baseline
missed.
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
from typing import Any, Callable, Iterable, Sequence
import uuid

DEFAULT_TRACE_FILE = Path("tests/qa/qa_traces.jsonl")
DEFAULT_BUG_BANK_FILE = Path("tests/qa/escaped_bugs.json")

PolicyFn = Callable[[Sequence[str]], tuple[Sequence[str], Sequence[str]]]


def _utc_now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _sanitize_duration_ms(value: float) -> float:
    """Clamp non-finite (NaN/Inf) or negative durations to 0.0."""
    try:
        numeric = float(value)
    except (TypeError, ValueError):
        return 0.0
    if not math.isfinite(numeric) or numeric < 0.0:
        return 0.0
    return numeric


def compute_metrics(
    tests_run: Sequence[str],
    *,
    failed: int = 0,
    caught_bugs: int = 0,
    escaped_bugs: int = 0,
    duration_ms: float = 0.0,
) -> dict[str, float]:
    """Compute QA targeting precision, escape_rate, and ms_per_suite.

    Definitions:
    - ``ms_per_suite``: ``duration_ms / len(tests_run)`` (0.0 when no suites run).
    - ``escape_rate``: ``escaped_bugs / (caught_bugs + escaped_bugs)`` (0.0 when 0 bugs).
    - ``precision``:
      * 0.0 when no suites were run.
      * When bugs or failures occurred (``caught_bugs > 0`` or ``failed > 0`` or
        ``escaped_bugs > 0``): ``min(max(caught_bugs, failed), total_suites) / total_suites``.
      * On a clean green run with zero failures and zero known escapes: ``1.0``.
    """
    total_suites = len(tests_run)
    safe_duration = _sanitize_duration_ms(duration_ms)
    safe_failed = max(0, int(failed))
    safe_caught = max(0, int(caught_bugs))
    safe_escaped = max(0, int(escaped_bugs))

    ms_per_suite = round(safe_duration / total_suites, 2) if total_suites > 0 else 0.0

    total_bugs = safe_caught + safe_escaped
    escape_rate = round(safe_escaped / total_bugs, 4) if total_bugs > 0 else 0.0

    if total_suites == 0:
        precision = 0.0
    elif safe_caught > 0 or safe_failed > 0 or safe_escaped > 0:
        signals = max(safe_caught, safe_failed)
        precision = round(min(signals, total_suites) / total_suites, 4)
    else:
        precision = 1.0

    return {
        "precision": precision,
        "escape_rate": escape_rate,
        "ms_per_suite": ms_per_suite,
    }


def record_trace(
    trace_path: Path,
    *,
    tier: int,
    changed_files: Sequence[str],
    ripple_targets: dict[str, Any] | Sequence[str],
    tests_run: Sequence[str],
    passed: int,
    failed: int,
    duration_ms: float,
    escaped_bugs: Sequence[str] = (),
    caught_bugs: int = 0,
    run_id: str | None = None,
    timestamp: str | None = None,
) -> dict[str, Any]:
    """Append a structured JSONL QA run trace and return the recorded entry."""
    resolved_run_id = run_id or f"qa-{uuid.uuid4().hex[:12]}"
    resolved_ts = timestamp or _utc_now_iso()
    escaped_list = list(escaped_bugs)
    tests_list = list(tests_run)

    safe_duration = _sanitize_duration_ms(duration_ms)
    metrics = compute_metrics(
        tests_list,
        failed=failed,
        caught_bugs=caught_bugs,
        escaped_bugs=len(escaped_list),
        duration_ms=safe_duration,
    )

    entry: dict[str, Any] = {
        "run_id": resolved_run_id,
        "timestamp": resolved_ts,
        "tier": int(tier),
        "changed_files": list(changed_files),
        "ripple_targets": ripple_targets,
        "tests_run": tests_list,
        "passed": int(passed),
        "failed": int(failed),
        "duration_ms": round(safe_duration, 2),
        "escaped_bugs": escaped_list,
        "metrics": metrics,
    }

    trace_path.parent.mkdir(parents=True, exist_ok=True)
    with trace_path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(entry, sort_keys=True) + "\n")
    return entry


def load_traces(trace_path: Path) -> list[dict[str, Any]]:
    """Load all valid dict JSONL QA run traces from trace_path, skipping corrupt lines."""
    if not trace_path.exists():
        return []
    traces: list[dict[str, Any]] = []
    with trace_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            stripped = line.strip()
            if not stripped:
                continue
            try:
                parsed = json.loads(stripped)
            except json.JSONDecodeError:
                continue
            if not isinstance(parsed, dict):
                continue
            traces.append(parsed)
    return traces


def _atomic_write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.with_name(f"{path.name}.{os.getpid()}.{uuid.uuid4().hex[:8]}.tmp")
    try:
        tmp_path.write_text(text, encoding="utf-8")
        tmp_path.replace(path)
    except BaseException:
        try:
            tmp_path.unlink()
        except OSError:
            pass
        raise


def _atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    _atomic_write_text(path, json.dumps(payload, indent=2, sort_keys=True) + "\n")


def load_bug_bank(bug_bank_path: Path) -> list[dict[str, Any]]:
    """Load escaped bug records from the JSON eval bank."""
    if not bug_bank_path.exists():
        return []
    try:
        data = json.loads(bug_bank_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ValueError(f"Malformed bug bank JSON at {bug_bank_path}: {exc}") from exc
    if not isinstance(data, dict):
        raise ValueError(f"Malformed bug bank at {bug_bank_path}: root must be a JSON object.")
    bugs = data.get("bugs", [])
    if not isinstance(bugs, list) or not all(isinstance(b, dict) for b in bugs):
        raise ValueError(f"Malformed bug bank at {bug_bank_path}: 'bugs' must be a list of objects.")
    return bugs


def graduate_bug(
    bug_bank_path: Path,
    *,
    bug_id: str,
    title: str,
    changed_files: Sequence[str],
    catching_test: str,
    description: str = "",
    missed_by_policy: str = "baseline",
    qa_flow_id: str = "",
    severity: str = "medium",
    graduated_at: str | None = None,
) -> dict[str, Any]:
    """Register or update an escaped bug in the eval bank for future policy scoring."""
    clean_id = bug_id.strip()
    if not clean_id:
        raise ValueError("bug_id must be non-empty.")
    clean_title = title.strip()
    if not clean_title:
        raise ValueError("title must be non-empty.")
    clean_test = catching_test.strip()
    if not clean_test:
        raise ValueError("catching_test must be non-empty.")

    record: dict[str, Any] = {
        "bug_id": clean_id,
        "title": clean_title,
        "description": description.strip(),
        "changed_files": sorted({f.strip() for f in changed_files if f.strip()}),
        "missed_by_policy": missed_by_policy.strip() or "baseline",
        "catching_test": clean_test,
        "qa_flow_id": qa_flow_id.strip(),
        "severity": severity.strip().lower() or "medium",
        "status": "graduated",
        "graduated_at": graduated_at or _utc_now_iso(),
    }

    existing = {b["bug_id"]: b for b in load_bug_bank(bug_bank_path)}
    existing[clean_id] = record
    ordered = [existing[k] for k in sorted(existing)]

    _atomic_write_json(bug_bank_path, {"version": 1, "bugs": ordered})
    return record


def evaluate_policy(
    bug_bank: Iterable[dict[str, Any]],
    policy_fn: PolicyFn,
    *,
    policy_name: str = "policy",
) -> dict[str, Any]:
    """Score a QA targeting policy against a bank of graduated escaped bugs."""
    per_bug: list[dict[str, Any]] = []
    caught = 0
    escaped = 0
    all_selected_suites: list[str] = []

    for bug in bug_bank:
        selected_tests_raw, selected_flows_raw = policy_fn(bug.get("changed_files", []))
        selected_tests = sorted(set(selected_tests_raw))
        selected_flows = sorted(set(selected_flows_raw))
        all_selected_suites.extend(selected_tests)

        catching_test = bug.get("catching_test", "")
        qa_flow_id = bug.get("qa_flow_id", "")
        is_caught = (bool(catching_test) and catching_test in selected_tests) or (
            bool(qa_flow_id) and qa_flow_id in selected_flows
        )
        if is_caught:
            caught += 1
        else:
            escaped += 1

        per_bug.append(
            {
                "bug_id": bug["bug_id"],
                "caught": is_caught,
                "selected_tests": selected_tests,
                "selected_flows": selected_flows,
            }
        )

    metrics = compute_metrics(
        all_selected_suites,
        caught_bugs=caught,
        escaped_bugs=escaped,
        duration_ms=0.0,
    )
    return {
        "policy": policy_name,
        "total_bugs": caught + escaped,
        "caught_bugs": caught,
        "escaped_bugs": escaped,
        "total_suites_selected": len(all_selected_suites),
        "metrics": metrics,
        "per_bug": per_bug,
    }


def export_dpo_pairs(
    bug_bank_path: Path,
    baseline_policy_fn: PolicyFn,
    candidate_policy_fn: PolicyFn,
    *,
    baseline_name: str = "baseline",
    candidate_name: str = "candidate",
    output_path: Path | None = None,
    exported_at: str | None = None,
) -> list[dict[str, Any]]:
    """Export DPO-ready preference pairs where candidate catches a bug baseline missed."""
    bugs = load_bug_bank(bug_bank_path)
    ts = exported_at or _utc_now_iso()
    pairs: list[dict[str, Any]] = []

    for bug in bugs:
        changed = bug.get("changed_files", [])
        base_tests_raw, base_flows_raw = baseline_policy_fn(changed)
        cand_tests_raw, cand_flows_raw = candidate_policy_fn(changed)

        base_tests = sorted(set(base_tests_raw))
        base_flows = sorted(set(base_flows_raw))
        cand_tests = sorted(set(cand_tests_raw))
        cand_flows = sorted(set(cand_flows_raw))

        catching_test = bug.get("catching_test", "")
        qa_flow_id = bug.get("qa_flow_id", "")

        base_caught = (bool(catching_test) and catching_test in base_tests) or (
            bool(qa_flow_id) and qa_flow_id in base_flows
        )
        cand_caught = (bool(catching_test) and catching_test in cand_tests) or (
            bool(qa_flow_id) and qa_flow_id in cand_flows
        )

        if cand_caught and not base_caught:
            pairs.append(
                {
                    "prompt": {
                        "bug_id": bug["bug_id"],
                        "title": bug.get("title", ""),
                        "changed_files": list(changed),
                        "task": (
                            "Select minimal high-signal Vitest suites and interactive QA "
                            "flows that catch regressions for the changed files."
                        ),
                    },
                    "chosen": {
                        "policy": candidate_name,
                        "selected_tests": cand_tests,
                        "selected_flows": cand_flows,
                        "caught": True,
                    },
                    "rejected": {
                        "policy": baseline_name,
                        "selected_tests": base_tests,
                        "selected_flows": base_flows,
                        "caught": False,
                    },
                    "metadata": {
                        "catching_test": catching_test,
                        "qa_flow_id": qa_flow_id,
                        "severity": bug.get("severity", "medium"),
                        "exported_at": ts,
                    },
                }
            )

    if output_path is not None:
        jsonl_content = "".join(json.dumps(pair, sort_keys=True) + "\n" for pair in pairs)
        _atomic_write_text(output_path, jsonl_content)

    return pairs


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Manage recursive QA trace ledger and escaped-bug graduation bank."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    grad = sub.add_parser("graduate-bug", help="Graduate an escaped bug into the eval bank.")
    grad.add_argument("--bank", type=Path, default=DEFAULT_BUG_BANK_FILE)
    grad.add_argument("--bug-id", required=True)
    grad.add_argument("--title", required=True)
    grad.add_argument("--changed", nargs="+", required=True)
    grad.add_argument("--catching-test", required=True)
    grad.add_argument("--description", default="")
    grad.add_argument("--missed-by", default="baseline")
    grad.add_argument("--qa-flow", default="")
    grad.add_argument("--severity", default="medium")

    summary = sub.add_parser("summary", help="Summarize recorded QA run traces.")
    summary.add_argument("--trace-file", type=Path, default=DEFAULT_TRACE_FILE)

    args = parser.parse_args(argv)
    if args.command == "graduate-bug":
        record = graduate_bug(
            args.bank,
            bug_id=args.bug_id,
            title=args.title,
            changed_files=args.changed,
            catching_test=args.catching_test,
            description=args.description,
            missed_by_policy=args.missed_by,
            qa_flow_id=args.qa_flow,
            severity=args.severity,
        )
        print(json.dumps(record, indent=2, sort_keys=True))
        return 0

    if args.command == "summary":
        traces = load_traces(args.trace_file)
        print(
            json.dumps(
                {
                    "trace_file": str(args.trace_file),
                    "total_runs": len(traces),
                    "latest": traces[-1] if traces else None,
                },
                indent=2,
                sort_keys=True,
            )
        )
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
