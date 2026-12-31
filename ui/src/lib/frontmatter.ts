export interface Frontmatter {
  data: Array<[string, string]>;
  body: string;
}

/** Splits simple YAML frontmatter (`key: value` lines) from a markdown body. */
export function splitFrontmatter(text: string): Frontmatter {
  const m = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?/.exec(text);
  if (!m) return { data: [], body: text };
  const data: Array<[string, string]> = [];
  for (const line of (m[1] ?? "").split(/\r?\n/)) {
    const kv = /^([A-Za-z0-9_-]+):\s*(.*)$/.exec(line);
    if (kv) data.push([kv[1] ?? "", kv[2] ?? ""]);
  }
  return { data, body: text.slice(m[0].length) };
}
