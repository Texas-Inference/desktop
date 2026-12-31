/**
 * Fuzzy match for the `@` file list: every query character in order, with
 * a better score for matches in the file name, at word starts, and in runs.
 * Returns null when the query does not match.
 */
function fuzzyScoreLower(text: string, q: string): number | null {
  if (!q) return 0;
  if (text.length < q.length) return null;
  const t = text.toLowerCase();
  const first = t.indexOf(q.charAt(0));
  if (first < 0) return null;
  const nameStart = t.lastIndexOf("/") + 1;
  let score = 0;
  let at = first;
  let prev = -2;
  for (let qi = 0; qi < q.length; qi++) {
    const ch = q.charAt(qi);
    const i = qi === 0 ? first : t.indexOf(ch, at);
    if (i < 0) return null;
    score += 1;
    if (i === prev + 1) score += 3;
    if (i >= nameStart) score += 2;
    const before = i === 0 ? "/" : t.charAt(i - 1);
    if (before === "/" || before === "-" || before === "_" || before === ".") score += 2;
    prev = i;
    at = i + 1;
  }
  // Shorter paths win ties.
  return score - t.length / 1000;
}

export function fuzzyScore(text: string, query: string): number | null {
  if (!query) return 0;
  return fuzzyScoreLower(text, query.toLowerCase());
}

/** Max matched paths scored per keystroke on huge trees (keeps 20k+ path search sub-frame). */
export const FUZZY_MATCH_CAP = 2000;

function betterThan(
  a: { item: string; score: number },
  b: { item: string; score: number },
): boolean {
  return a.score > b.score || (a.score === b.score && a.item.localeCompare(b.item) < 0);
}

export function fuzzyFilter(items: string[], query: string, limit = 8): string[] {
  if (limit <= 0 || items.length === 0) return [];
  const q = query.toLowerCase();
  const top: Array<{ item: string; score: number }> = [];

  const insert = (item: string, score: number) => {
    const candidate = { item, score };
    if (top.length < limit) {
      top.push(candidate);
      let i = top.length - 1;
      while (i > 0 && betterThan(top[i] as typeof candidate, top[i - 1] as typeof candidate)) {
        const tmp = top[i - 1] as typeof candidate;
        top[i - 1] = top[i] as typeof candidate;
        top[i] = tmp;
        i -= 1;
      }
      return;
    }
    const worst = top[top.length - 1] as typeof candidate;
    if (!betterThan(candidate, worst)) return;
    top[top.length - 1] = candidate;
    let i = top.length - 1;
    while (i > 0 && betterThan(top[i] as typeof candidate, top[i - 1] as typeof candidate)) {
      const tmp = top[i - 1] as typeof candidate;
      top[i - 1] = top[i] as typeof candidate;
      top[i] = tmp;
      i -= 1;
    }
  };

  if (!q) {
    const scanCap = Math.min(items.length, FUZZY_MATCH_CAP);
    for (let i = 0; i < scanCap; i++) {
      insert(items[i] as string, 0);
    }
    return top.map((x) => x.item);
  }

  for (let i = 0; i < items.length; i++) {
    const item = items[i] as string;
    const score = fuzzyScoreLower(item, q);
    if (score === null) continue;
    insert(item, score);
  }
  return top.map((x) => x.item);
}

/** The `/` or `@` token that ends at the caret, if any. */
export interface Trigger {
  kind: "skill" | "file";
  /** Where the trigger character sits. */
  start: number;
  query: string;
}

export function triggerAt(text: string, caret: number): Trigger | null {
  const before = text.slice(0, caret);
  const match = /(^|\s)([/@])([^\s/@]*(?:\/[^\s@]*)*)$/.exec(before);
  if (!match) return null;
  const sign = match[2];
  const query = match[3] ?? "";
  const start = caret - query.length - 1;
  if (sign === "/") {
    // Skill names only: a path like /usr/bin is not a skill trigger.
    if (!/^[a-z0-9-]*$/i.test(query)) return null;
    return { kind: "skill", start, query };
  }
  return { kind: "file", start, query };
}

/** The text after picking `insert` for the trigger, and the new caret. */
export function applyPick(
  text: string,
  caret: number,
  trigger: Trigger,
  insert: string,
): { text: string; caret: number } {
  const next = `${text.slice(0, trigger.start)}${insert} ${text.slice(caret)}`;
  return { text: next, caret: trigger.start + insert.length + 1 };
}

/** A skill name the core would accept (`policy::valid_skill_name`, top level). */
export function validSkillName(name: string): boolean {
  return /^[a-z0-9][a-z0-9-]{0,63}$/.test(name);
}

/** What the `/` menu inserts (spec 10.2). Null for a name that is not a valid skill name. */
export function skillInsert(name: string): string | null {
  return validSkillName(name) ? `Use the \`${name}\` skill.` : null;
}
