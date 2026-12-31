/**
 * Makes invisible and direction-changing characters visible, so an approval
 * shows exactly what will run (spec 10.2). Newlines stay as line breaks but
 * also get a visible `\n` marker.
 */

export interface Segment {
  text: string;
  /** True when `text` is a visible escape standing for one hidden character. */
  escape: boolean;
}

const NAMED: Record<number, string> = { 0x09: "\\t", 0x0a: "\\n", 0x0d: "\\r" };

const ZERO_WIDTH = new Set([0x00ad, 0x180e, 0x200b, 0x200c, 0x200d, 0x2060, 0xfeff]);

/** Bidirectional formatting characters (Trojan Source, CVE-2021-42574). */
const BIDI = new Set([
  0x061c, 0x200e, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069,
]);

export function isHidden(cp: number): boolean {
  return (
    cp < 0x20 ||
    (cp >= 0x7f && cp <= 0x9f) ||
    ZERO_WIDTH.has(cp) ||
    BIDI.has(cp) ||
    cp === 0x00ad ||
    cp === 0x2028 ||
    cp === 0x2029 ||
    cp === 0xfeff ||
    (cp >= 0x2061 && cp <= 0x2064) ||
    (cp >= 0xe0000 && cp <= 0xe007f)
  );
}

export function escapeFor(cp: number): string {
  return NAMED[cp] ?? `\\u{${cp.toString(16).toUpperCase().padStart(4, "0")}}`;
}

/**
 * Splits `text` into plain runs and visible escapes. With `markNewlines`
 * false (file content), a newline stays a plain line break.
 */
export function toSegments(text: string, markNewlines = true): Segment[] {
  const out: Segment[] = [];
  let run = "";
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    if (!isHidden(cp) || (cp === 0x0a && !markNewlines)) {
      run += ch;
      continue;
    }
    if (run) out.push({ text: run, escape: false });
    run = "";
    out.push({ text: escapeFor(cp), escape: true });
    if (cp === 0x0a) out.push({ text: "\n", escape: false });
  }
  if (run) out.push({ text: run, escape: false });
  return out;
}

/** The visible form as one string (newline markers followed by the newline). */
export function visible(text: string): string {
  return toSegments(text)
    .map((s) => s.text)
    .join("");
}

export function hasHidden(text: string): boolean {
  for (const ch of text) if (isHidden(ch.codePointAt(0) ?? 0) && ch !== "\n") return true;
  return false;
}
