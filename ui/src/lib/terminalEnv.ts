/**
 * The environment of a user terminal (spec 6.16): the user's normal
 * environment, minus everything that belongs to the app or the agent. The core
 * builds it the same way in Rust. This copy runs the demo shell and pins the
 * rule in a test.
 */

/** Variable name prefixes that never reach a user terminal. */
export const STRIPPED_PREFIXES = ["TI_", "GOOSE_", "OPENAI_"] as const;

export function buildTerminalEnv(
  base: Record<string, string>,
  /** Secret values the shell must never see: the model token, the API key. */
  secrets: string[],
): Record<string, string> {
  const out: Record<string, string> = {};
  const hidden = secrets.filter((s) => s.length >= 8);
  for (const [k, v] of Object.entries(base)) {
    const upper = k.toUpperCase();
    if (STRIPPED_PREFIXES.some((p) => upper.startsWith(p))) continue;
    if (hidden.some((s) => v.includes(s))) continue;
    out[k] = v;
  }
  out.TERM = "xterm-256color";
  out.COLORTERM = "truecolor";
  return out;
}
