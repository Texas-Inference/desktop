import type { Approval } from "../core/types.gen";
import { relativeTo } from "./commands";
import { approvalCommand, assessRisk } from "./risk";

/**
 * Auto mode (spec 6.8.1). The core's policy decides. The UI keeps its own copy
 * of the "always asks" rows only to check what it is told: a call the core
 * says it auto-approved under auto mode, but that one of these rows covers,
 * is shown as a policy fault in red, never as "Auto-approved (auto mode)".
 * Like risk, the UI can raise suspicion but never lowers it.
 */

const SEG = "[^;&|\\n]*";

const DESTRUCTIVE: Array<{ re: RegExp; why: string }> = [
  {
    re: new RegExp(`(^|[\\s;&|(])rm\\b${SEG}\\s(-[A-Za-z]*[rR][A-Za-z]*|--recursive)\\b`),
    why: "Deletes recursively",
  },
  {
    re: new RegExp(`\\bRemove-Item\\b${SEG}\\s-Recurse\\b`, "i"),
    why: "Deletes recursively",
  },
  { re: new RegExp(`\\b(rd|rmdir)\\b${SEG}\\s/s\\b`, "i"), why: "Deletes recursively" },
  { re: new RegExp(`\\bgit\\b${SEG}\\breset\\b${SEG}--hard\\b`), why: "Rewrites git history" },
  { re: new RegExp(`\\bgit\\b${SEG}\\bclean\\b`), why: "Deletes untracked files" },
  {
    re: new RegExp(
      `\\bgit\\b${SEG}\\bpush\\b${SEG}(\\s--force(-with-lease)?\\b|\\s-[A-Za-z]*f[A-Za-z]*\\b|\\s\\+\\S)`,
    ),
    why: "Force-pushes",
  },
  { re: new RegExp(`\\bgit\\b${SEG}\\brebase\\b`), why: "Rewrites git history" },
  { re: new RegExp(`\\bgit\\b${SEG}\\bfilter-[a-z]+\\b`), why: "Rewrites git history" },
];

/** Why a command always asks in auto mode: recursive deletes, history rewrites, force-pushes. */
export function destructiveReasons(command: string): string[] {
  const out: string[] = [];
  for (const { re, why } of DESTRUCTIVE) if (re.test(command) && !out.includes(why)) out.push(why);
  return out;
}

const ABS_PATH = /(?:^|[\s='"])((?:\/|~|[A-Za-z]:[\\/])[^\s'"]*)/g;

/** Absolute or home paths a command names that are outside the project root. */
export function outsidePaths(command: string, root: string): string[] {
  const out: string[] = [];
  for (const m of command.matchAll(ABS_PATH)) {
    const p = m[1] ?? "";
    if (p.startsWith("~") || relativeTo(root, p.replace(/[\\/]+$/, "")) === null) out.push(p);
  }
  return out;
}

/**
 * Reasons auto mode must still ask for this call (spec 6.8.1, "always asks").
 * Empty means auto mode may approve it.
 */
export function autoModeAsks(approval: Approval, root: string): string[] {
  const reasons = [...assessRisk(approval, 1).reasons];
  if (approval.kind === "outside_read") reasons.push("Reads outside the project folder");
  const command = approvalCommand(approval);
  if (command !== null) {
    reasons.push(...destructiveReasons(command));
    const dir = approval.preview.workingDir;
    if (dir === undefined) reasons.push("The working folder is missing");
    else if (relativeTo(root, dir) === null) {
      reasons.push("The working folder is outside the project");
    }
    if (outsidePaths(command, root).length > 0) reasons.push("Names a path outside the project");
  }
  return reasons;
}

/** Auto mode is on for new installs and new projects (founder, round 3: "automode needs turned on"). */
export const AUTO_MODE_DEFAULT = true;

/** A chat's auto mode: its own switch, else its project's default, else on. */
export function autoModeOf(
  chat: { autoMode?: boolean } | undefined,
  project: { autoModeDefault?: boolean } | undefined,
): boolean {
  return chat?.autoMode ?? project?.autoModeDefault ?? AUTO_MODE_DEFAULT;
}
