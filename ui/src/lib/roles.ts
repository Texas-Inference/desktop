/**
 * Agent roles (founder, 28 Nov: "i'd like to see the agent roles. not just
 * the records."). The main agent is the Lead. A subagent's role comes from a
 * first line `Role: <name>` in its delegate instructions, which the global
 * hints ask the lead to write (spec 9.4). A missing line, or a name outside
 * the founder's roster, shows as "Subagent".
 */

export const LEAD = "Lead";
export const FALLBACK_ROLE = "Subagent";

/** The founder's agent roster, in his order. */
export const ROSTER_ROLES = [
  "Build Engineer",
  "Engineering Bar",
  "Adversarial Auditor",
  "Spec Writer",
  "Eval Builder",
  "Chief of Staff",
  "Gate Brief",
  "Writing Checker",
  "Competitor Analyst",
  "Product Teardown",
  "Node Economist",
  "Compliance Reviewer",
  "Developer Relations",
  "Marketing Lead",
] as const;

export type RosterRole = (typeof ROSTER_ROLES)[number];
export type AgentRole = RosterRole | typeof LEAD | typeof FALLBACK_ROLE;

const BY_KEY = new Map<string, RosterRole>(ROSTER_ROLES.map((r) => [r.toLowerCase(), r]));

const ROLE_LINE = /^\s*role\s*:\s*(.+?)\s*$/i;

export interface ParsedInstructions {
  role: AgentRole;
  /** The instructions without the `Role:` line. */
  body: string;
}

/**
 * Reads the role from the first non-empty line of delegate instructions.
 * Only the first line counts, so a `Role:` line deeper in the text (for
 * example in pasted content) never sets the role.
 */
export function parseInstructions(instructions: string): ParsedInstructions {
  const lines = instructions.split("\n");
  const first = lines.findIndex((l) => l.trim() !== "");
  const match = first >= 0 ? ROLE_LINE.exec(lines[first] ?? "") : null;
  if (!match) return { role: FALLBACK_ROLE, body: instructions };
  const name = (match[1] ?? "").replace(/[.\s]+$/, "").toLowerCase();
  const body = lines.slice(first + 1).join("\n");
  return { role: BY_KEY.get(name) ?? FALLBACK_ROLE, body };
}

/** The role of a `delegate` call from its raw arguments. */
export function roleOfArgs(args: unknown): AgentRole {
  const a = args as { instructions?: unknown } | null;
  return typeof a?.instructions === "string"
    ? parseInstructions(a.instructions).role
    : FALLBACK_ROLE;
}
