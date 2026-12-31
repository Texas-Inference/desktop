/** Line diff and unified hunks for DiffView (step 7 swaps in @codemirror/merge). */

export interface DiffLine {
  type: "ctx" | "add" | "del";
  text: string;
  oldNo?: number;
  newNo?: number;
}

export interface Hunk {
  header: string;
  lines: DiffLine[];
}

function split(text: string): string[] {
  if (text === "") return [];
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

const MAX_CELLS = 4_000_000;

/** Longest-common-subsequence line diff. Very large inputs fall back to replace-all. */
export function diffLines(before: string, after: string): DiffLine[] {
  const a = split(before);
  const b = split(after);
  const n = a.length;
  const m = b.length;
  const out: DiffLine[] = [];
  if (n * m > MAX_CELLS) {
    a.forEach((text, i) => out.push({ type: "del", text, oldNo: i + 1 }));
    b.forEach((text, j) => out.push({ type: "add", text, newNo: j + 1 }));
    return out;
  }
  const w = m + 1;
  const lcs = new Uint32Array((n + 1) * w);
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      lcs[i * w + j] =
        a[i] === b[j]
          ? (lcs[(i + 1) * w + j + 1] ?? 0) + 1
          : Math.max(lcs[(i + 1) * w + j] ?? 0, lcs[i * w + j + 1] ?? 0);
    }
  }
  let i = 0;
  let j = 0;
  while (i < n || j < m) {
    if (i < n && j < m && a[i] === b[j]) {
      out.push({ type: "ctx", text: a[i] ?? "", oldNo: i + 1, newNo: j + 1 });
      i++;
      j++;
    } else if (j < m && (i >= n || (lcs[i * w + j + 1] ?? 0) > (lcs[(i + 1) * w + j] ?? 0))) {
      // Ties go to the deletion, so a replaced line shows - before +.
      out.push({ type: "add", text: b[j] ?? "", newNo: j + 1 });
      j++;
    } else {
      out.push({ type: "del", text: a[i] ?? "", oldNo: i + 1 });
      i++;
    }
  }
  return out;
}

/** Groups a diff into hunks with `context` unchanged lines around each change. */
export function toHunks(lines: DiffLine[], context = 3): Hunk[] {
  const changed = lines.map((l) => l.type !== "ctx");
  const keep = lines.map((_, idx) => {
    for (let k = Math.max(0, idx - context); k <= Math.min(lines.length - 1, idx + context); k++) {
      if (changed[k]) return true;
    }
    return false;
  });
  const hunks: Hunk[] = [];
  let cur: DiffLine[] = [];
  const flush = () => {
    if (cur.length === 0) return;
    const first = cur[0];
    const oldStart = cur.find((l) => l.oldNo !== undefined)?.oldNo ?? first?.oldNo ?? 0;
    const newStart = cur.find((l) => l.newNo !== undefined)?.newNo ?? first?.newNo ?? 0;
    const oldLen = cur.filter((l) => l.type !== "add").length;
    const newLen = cur.filter((l) => l.type !== "del").length;
    hunks.push({ header: `@@ -${oldStart},${oldLen} +${newStart},${newLen} @@`, lines: cur });
    cur = [];
  };
  lines.forEach((line, idx) => {
    if (keep[idx]) cur.push(line);
    else flush();
  });
  flush();
  return hunks;
}

/** Parses a unified diff body (hunks only, as the core sends it in approvals). */
export function parseUnified(text: string): Hunk[] {
  const hunks: Hunk[] = [];
  let cur: Hunk | null = null;
  let oldNo = 0;
  let newNo = 0;
  for (const raw of split(text)) {
    const header = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
    if (header) {
      cur = { header: raw, lines: [] };
      hunks.push(cur);
      oldNo = Number(header[1]);
      newNo = Number(header[2]);
      continue;
    }
    if (!cur || raw.startsWith("---") || raw.startsWith("+++")) continue;
    const body = raw.slice(1);
    if (raw.startsWith("+")) cur.lines.push({ type: "add", text: body, newNo: newNo++ });
    else if (raw.startsWith("-")) cur.lines.push({ type: "del", text: body, oldNo: oldNo++ });
    else cur.lines.push({ type: "ctx", text: body, oldNo: oldNo++, newNo: newNo++ });
  }
  return hunks;
}

export function countChanges(lines: DiffLine[]): { added: number; removed: number } {
  return {
    added: lines.filter((l) => l.type === "add").length,
    removed: lines.filter((l) => l.type === "del").length,
  };
}
