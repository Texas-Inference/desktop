"""Static 1-hop and 2-hop TypeScript/TSX ripple graph mapper for TI Desktop QA.

Given a git diff (base..HEAD) or explicit changed file list, builds a static
ES import dependency graph across ``ui/src/`` and ``ui/tests/``, traverses
1-hop and 2-hop reverse dependents with cycle safety, and maps affected files
to Vitest suites and interactive QA flow IDs across 3 tiers:

- Tier 1: Diff + 1-hop/2-hop ripple targeted suites UNIONED with Tier 2 Golden Smoke.
- Tier 2: Golden Critical Path Smoke suites only.
- Tier 3: Full exploratory suite (all UI tests and interactive QA flows).
"""

from __future__ import annotations

import argparse
from collections import deque
from dataclasses import asdict, dataclass
import json
from pathlib import Path, PurePosixPath
import posixpath
import re
import subprocess
import sys
from typing import Iterable, Sequence

TS_EXTENSIONS: tuple[str, ...] = (".ts", ".tsx", ".mts", ".cts", ".js", ".jsx")

GOLDEN_SMOKE_SUITES: tuple[str, ...] = (
    "ui/tests/smoke.test.tsx",
    "ui/tests/AppShell.test.tsx",
    "ui/tests/FirstRun.test.tsx",
)

GOLDEN_SMOKE_FLOWS: tuple[str, ...] = (
    "flow:app-boot-smoke",
    "flow:app-shell-navigation",
    "flow:first-run-onboarding",
)

# Deterministic mapping from lowercase path substrings to interactive QA flow IDs.
QA_FLOW_RULES: tuple[tuple[str, str], ...] = (
    ("cirunner", "flow:settings-ci-runner"),
    ("settingsmodal", "flow:settings-modal"),
    ("settings.test", "flow:settings-modal"),
    ("appshell", "flow:app-shell-navigation"),
    ("sidebar", "flow:app-shell-navigation"),
    ("screens/main", "flow:app-shell-navigation"),
    ("firstrun", "flow:first-run-onboarding"),
    ("smoke", "flow:app-boot-smoke"),
    ("composer", "flow:chat-composer"),
    ("messagelist", "flow:chat-composer"),
    ("chatheader", "flow:chat-composer"),
    ("approval", "flow:approvals-egress"),
    ("egress", "flow:approvals-egress"),
    ("evallab", "flow:eval-lab"),
    ("boardops", "flow:board-ops"),
    ("codingplan", "flow:coding-plan"),
    ("marketing", "flow:marketing-coordinator"),
    ("graph", "flow:graph-view"),
    ("terminal", "flow:terminal-panel"),
    ("codeview", "flow:code-workspace"),
    ("diffview", "flow:code-workspace"),
    ("filetree", "flow:code-workspace"),
    ("agentspanel", "flow:agents-fleet"),
    ("skillmenu", "flow:skill-menu"),
    ("speech", "flow:voice-stt"),
)

# Strip JS/TS comments while preserving quoted string literals.
_COMMENT_OR_STRING_RE = re.compile(
    r"""
    (?P<string>'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`)
    | (?P<block_comment>/\*[\s\S]*?\*/)
    | (?P<line_comment>//[^\n]*)
    """,
    re.VERBOSE,
)

# Match static ES import/export ... from "...", side-effect import "...",
# dynamic import("..."), and vitest vi.mock("...").
_IMPORT_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(
        r"""(?:^|[;\n])\s*import\s+(?:type\s+)?[\s\S]*?\bfrom\s*['"]([^'"]+)['"]""",
        re.MULTILINE,
    ),
    re.compile(
        r"""(?:^|[;\n])\s*import\s*['"]([^'"]+)['"]""",
        re.MULTILINE,
    ),
    re.compile(
        r"""(?:^|[;\n])\s*export\s+(?:type\s+)?(?:\*|\{[\s\S]*?\})\s+from\s*['"]([^'"]+)['"]""",
        re.MULTILINE,
    ),
    re.compile(
        r"""\bimport\s*\(\s*['"]([^'"]+)['"]\s*\)""",
    ),
    re.compile(
        r"""\bvi\.mock\s*\(\s*['"]([^'"]+)['"]""",
    ),
)


@dataclass(frozen=True)
class RipplePlan:
    """Resolved 3-tier QA execution plan."""

    tier: int
    changed_files: list[str]
    hop_0: list[str]
    hop_1: list[str]
    hop_2: list[str]
    targeted_tests: list[str]
    golden_smoke_tests: list[str]
    selected_tests: list[str]
    qa_flows: list[str]

    def to_dict(self) -> dict[str, object]:
        return asdict(self)


def _strip_comments(source_text: str) -> str:
    """Remove // and /* */ comments without mutating string literals."""

    def _replace(match: re.Match[str]) -> str:
        if match.group("string") is not None:
            return match.group("string")
        return " "

    return _COMMENT_OR_STRING_RE.sub(_replace, source_text)


def parse_es_imports(source_text: str) -> list[str]:
    """Extract unique sorted relative ES import specifiers from TS/TSX source."""
    cleaned = _strip_comments(source_text)
    specifiers: set[str] = set()
    for pattern in _IMPORT_PATTERNS:
        for match in pattern.finditer(cleaned):
            spec = match.group(1).strip()
            if spec.startswith("."):
                specifiers.add(spec)
    return sorted(specifiers)


def normalize_rel_path(path: str) -> str:
    """Normalize a repo-relative path to POSIX form, rejecting absolute/traversal paths."""
    raw = path.replace("\\", "/").strip()
    if not raw or "\x00" in raw:
        raise ValueError(f"Invalid relative path: {path!r}")
    if raw.startswith("/") or (len(raw) >= 2 and raw[1] == ":" and raw[0].isalpha()):
        raise ValueError(f"Absolute paths are not allowed: {path!r}")
    if ".." in raw.split("/"):
        raise ValueError(f"Path traversal ('..') segments are not allowed: {path!r}")
    norm = posixpath.normpath(raw)
    if norm.startswith("./"):
        norm = norm[2:]
    if norm in ("", ".", "..") or norm.startswith("../") or norm.startswith("/"):
        raise ValueError(f"Path traversal outside repo root is not allowed: {path!r}")
    return norm


def _try_normalize_rel_path(path: str) -> str | None:
    try:
        return normalize_rel_path(path)
    except ValueError:
        return None


def validate_git_ref(ref: str, label: str = "git ref") -> str:
    """Validate a git ref against flag injection, whitespace, and NUL bytes."""
    if not isinstance(ref, str) or not ref:
        raise ValueError(f"Invalid {label}: must be a non-empty string.")
    if ref.startswith("-"):
        raise ValueError(f"Invalid {label} {ref!r}: refs must not start with '-'.")
    if "\x00" in ref or any(ch.isspace() for ch in ref):
        raise ValueError(f"Invalid {label} {ref!r}: refs must not contain whitespace or NUL.")
    return ref


def is_test_file(rel_path: str) -> bool:
    """Return True if rel_path is a UI Vitest test file."""
    norm = _try_normalize_rel_path(rel_path)
    if norm is None or not norm.startswith("ui/tests/"):
        return False
    return norm.endswith((".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx"))


def resolve_import_target(
    importer_rel: str,
    specifier: str,
    existing_files: set[str],
) -> str | None:
    """Resolve a relative ES specifier to an existing repo-relative file path."""
    if not specifier.startswith("."):
        return None
    norm_importer = _try_normalize_rel_path(importer_rel)
    if norm_importer is None:
        return None
    # Strip Vite query suffixes such as ?raw or ?url.
    clean_spec = specifier.split("?", 1)[0].split("#", 1)[0]
    parent = str(PurePosixPath(norm_importer).parent)
    joined = posixpath.normpath(posixpath.join(parent, clean_spec))
    if joined in ("", ".", "..") or joined.startswith("../") or joined.startswith("/"):
        return None

    candidates: list[str] = [joined]
    # Support TypeScript NodeNext/ESM imports written with .js/.jsx for .ts/.tsx sources.
    stem = joined
    if joined.endswith(".js"):
        stem = joined[:-3]
    elif joined.endswith(".jsx"):
        stem = joined[:-4]

    for ext in TS_EXTENSIONS:
        candidates.append(f"{stem}{ext}")
    for ext in TS_EXTENSIONS:
        candidates.append(f"{joined}/index{ext}")

    for candidate in candidates:
        norm_candidate = _try_normalize_rel_path(candidate)
        if norm_candidate is not None and norm_candidate in existing_files:
            return norm_candidate
    return None


def discover_ui_files(repo_root: Path) -> set[str]:
    """Discover all TS/TSX/JS/JSX source and test files under ui/src and ui/tests."""
    root_resolved = repo_root.resolve()
    discovered: set[str] = set()
    for sub in ("ui/src", "ui/tests"):
        base_dir = repo_root / sub
        if not base_dir.is_dir() or base_dir.is_symlink():
            continue
        for file_path in base_dir.rglob("*"):
            if file_path.is_symlink() or not file_path.is_file():
                continue
            if file_path.suffix not in TS_EXTENSIONS:
                continue
            parts = file_path.parts
            if "node_modules" in parts or "dist" in parts:
                continue
            try:
                resolved_file = file_path.resolve()
                resolved_file.relative_to(root_resolved)
            except (OSError, ValueError):
                continue
            rel = file_path.relative_to(repo_root).as_posix()
            discovered.add(rel)
    return discovered


def build_dependency_graph(
    repo_root: Path,
) -> tuple[dict[str, set[str]], dict[str, set[str]], set[str]]:
    """Build forward import and reverse dependent graphs across ui/src and ui/tests."""
    all_files = discover_ui_files(repo_root)
    forward_imports: dict[str, set[str]] = {f: set() for f in all_files}
    reverse_dependents: dict[str, set[str]] = {f: set() for f in all_files}

    for rel_path in sorted(all_files):
        full_path = repo_root / rel_path
        try:
            text = full_path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        for spec in parse_es_imports(text):
            target = resolve_import_target(rel_path, spec, all_files)
            if target is not None and target != rel_path:
                forward_imports[rel_path].add(target)
                reverse_dependents[target].add(rel_path)

    return forward_imports, reverse_dependents, all_files


def compute_ripple_hops(
    changed_files: Iterable[str],
    reverse_dependents: dict[str, set[str]],
    all_files: set[str],
    max_hops: int = 2,
) -> tuple[list[str], list[str], list[str]]:
    """Compute cycle-safe hop-0, hop-1, and hop-2 dependents via bounded BFS."""
    hop_0_set: set[str] = set()
    for f in changed_files:
        norm = _try_normalize_rel_path(f)
        if norm is not None and norm in all_files:
            hop_0_set.add(norm)
    visited: set[str] = set(hop_0_set)
    queue: deque[tuple[str, int]] = deque((node, 0) for node in sorted(hop_0_set))

    hops: dict[int, set[str]] = {1: set(), 2: set()}
    while queue:
        current, depth = queue.popleft()
        if depth >= max_hops:
            continue
        for dependent in sorted(reverse_dependents.get(current, ())):
            if dependent in visited:
                continue
            visited.add(dependent)
            next_depth = depth + 1
            if next_depth in hops:
                hops[next_depth].add(dependent)
            queue.append((dependent, next_depth))

    return sorted(hop_0_set), sorted(hops[1]), sorted(hops[2])


def map_files_to_qa_flows(files: Iterable[str]) -> list[str]:
    """Map repo-relative UI source/test paths to deterministic interactive QA flow IDs."""
    flows: set[str] = set()
    for rel_path in files:
        norm = _try_normalize_rel_path(rel_path)
        if norm is None:
            continue
        lowered = norm.lower()
        for needle, flow_id in QA_FLOW_RULES:
            if needle in lowered:
                flows.add(flow_id)
    return sorted(flows)


def get_git_changed_files(
    repo_root: Path,
    base: str = "origin/main",
    head: str = "HEAD",
    *,
    timeout_sec: float = 30.0,
) -> list[str]:
    """Return repo-relative file paths changed between base and head."""
    safe_base = validate_git_ref(base, "base")
    safe_head = validate_git_ref(head, "head")
    cmd = ["git", "diff", "--name-only", f"{safe_base}..{safe_head}", "--"]
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(repo_root),
            capture_output=True,
            text=True,
            check=False,
            timeout=timeout_sec,
        )
    except subprocess.TimeoutExpired as exc:
        raise RuntimeError(f"git diff timed out after {timeout_sec}s: {' '.join(cmd)}") from exc
    if proc.returncode != 0:
        stderr = proc.stderr.strip() or "git diff failed"
        raise RuntimeError(f"Failed to run {' '.join(cmd)}: {stderr}")
    changed: set[str] = set()
    for line in proc.stdout.splitlines():
        if not line.strip():
            continue
        norm = _try_normalize_rel_path(line)
        if norm is not None:
            changed.add(norm)
    return sorted(changed)


def plan_qa_run(
    repo_root: Path,
    *,
    tier: int = 1,
    changed_files: Sequence[str] | None = None,
    base: str = "origin/main",
    head: str = "HEAD",
) -> RipplePlan:
    """Build a 3-tier QA plan from git diff or explicit changed files."""
    if tier not in (1, 2, 3):
        raise ValueError(f"Unsupported tier {tier!r}; expected 1, 2, or 3.")

    _, reverse_dependents, all_files = build_dependency_graph(repo_root)
    all_tests = sorted(f for f in all_files if is_test_file(f))
    golden_smoke = [s for s in GOLDEN_SMOKE_SUITES if s in all_files]

    if changed_files is not None:
        resolved_changed = sorted(
            {
                norm
                for f in changed_files
                if f.strip()
                for norm in (_try_normalize_rel_path(f),)
                if norm is not None
            }
        )
    elif tier == 2:
        resolved_changed = []
    else:
        resolved_changed = get_git_changed_files(repo_root, base=base, head=head)

    hop_0, hop_1, hop_2 = compute_ripple_hops(
        resolved_changed,
        reverse_dependents,
        all_files,
        max_hops=2,
    )
    impacted_nodes = set(hop_0) | set(hop_1) | set(hop_2)

    # Targeted tests include any test file in hop 0/1/2 plus any test directly
    # importing a hop-0/1/2 module so 2-hop source ripples always run their suites.
    targeted_set: set[str] = {f for f in impacted_nodes if is_test_file(f)}
    for node in impacted_nodes:
        for dep in reverse_dependents.get(node, ()):
            if is_test_file(dep):
                targeted_set.add(dep)
    targeted_tests = sorted(targeted_set)

    if tier == 1:
        selected_tests = sorted(set(targeted_tests) | set(golden_smoke))
        qa_flows = sorted(
            set(map_files_to_qa_flows(impacted_nodes | set(selected_tests)))
            | set(GOLDEN_SMOKE_FLOWS)
        )
    elif tier == 2:
        selected_tests = list(golden_smoke)
        qa_flows = sorted(GOLDEN_SMOKE_FLOWS)
    else:
        selected_tests = list(all_tests)
        all_defined_flows = {flow_id for _, flow_id in QA_FLOW_RULES} | set(GOLDEN_SMOKE_FLOWS)
        qa_flows = sorted(all_defined_flows)

    return RipplePlan(
        tier=tier,
        changed_files=resolved_changed,
        hop_0=hop_0,
        hop_1=hop_1,
        hop_2=hop_2,
        targeted_tests=targeted_tests,
        golden_smoke_tests=golden_smoke,
        selected_tests=selected_tests,
        qa_flows=qa_flows,
    )


def _detect_repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Compute 3-tier ripple-guided QA test and flow targets."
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
    parser.add_argument("--json", action="store_true", help="Emit JSON output.")
    args = parser.parse_args(argv)

    plan = plan_qa_run(
        args.repo_root.resolve(),
        tier=args.tier,
        changed_files=args.changed,
        base=args.base,
        head=args.head,
    )
    if args.json:
        print(json.dumps(plan.to_dict(), indent=2))
    else:
        print(f"Tier: {plan.tier}")
        print(f"Changed files ({len(plan.changed_files)}): {', '.join(plan.changed_files) or '(none)'}")
        print(f"1-hop dependents ({len(plan.hop_1)}): {', '.join(plan.hop_1) or '(none)'}")
        print(f"2-hop dependents ({len(plan.hop_2)}): {', '.join(plan.hop_2) or '(none)'}")
        print(f"Targeted tests ({len(plan.targeted_tests)}): {', '.join(plan.targeted_tests) or '(none)'}")
        print(f"Golden smoke ({len(plan.golden_smoke_tests)}): {', '.join(plan.golden_smoke_tests)}")
        print(f"Selected tests ({len(plan.selected_tests)}): {', '.join(plan.selected_tests)}")
        print(f"QA flows ({len(plan.qa_flows)}): {', '.join(plan.qa_flows)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
