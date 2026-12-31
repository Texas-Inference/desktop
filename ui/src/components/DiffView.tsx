import { useMemo } from "react";
import { diffLines, parseUnified, toHunks, type Hunk } from "../lib/diff";
import { escapeFor, isHidden } from "../lib/escapes";

/** Hidden, zero-width, and direction characters as visible escapes (tabs stay). */
export function showHidden(text: string): string {
  let out = "";
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    out += cp !== 9 && isHidden(cp) ? escapeFor(cp) : ch;
  }
  return out;
}

export type DiffViewProps =
  | { before: string | null; after: string | null; unified?: undefined; context?: number }
  | { unified: string; before?: undefined; after?: undefined; context?: undefined };

/** Unified diff with old and new line numbers. */
export function DiffView(props: DiffViewProps) {
  const hunks: Hunk[] = useMemo(() => {
    if (props.unified !== undefined) return parseUnified(props.unified);
    return toHunks(diffLines(props.before ?? "", props.after ?? ""), props.context ?? 3);
  }, [props.unified, props.before, props.after, props.context]);

  if (hunks.length === 0) {
    return <p className="px-3 py-2 text-[12px] text-ink-3">No changes.</p>;
  }

  return (
    <div
      role="table"
      aria-label="Diff"
      className="overflow-hidden rounded-md border border-line bg-surface font-mono text-[11.5px] leading-[1.55]"
    >
      {hunks.map((hunk, h) => (
        <div key={h} role="rowgroup">
          <div className="border-y border-line bg-sunken px-3 py-0.5 text-ink-3 first:border-t-0">
            {hunk.header}
          </div>
          {hunk.lines.map((line, i) => {
            const tone =
              line.type === "add"
                ? "bg-add-bg text-add-ink"
                : line.type === "del"
                  ? "bg-del-bg text-del-ink"
                  : "text-ink-2";
            const sign = line.type === "add" ? "+" : line.type === "del" ? "-" : " ";
            return (
              <div key={i} role="row" data-diff={line.type} className={`flex ${tone}`}>
                <span className="w-9 shrink-0 pr-1.5 text-right text-ink-3 select-none opacity-70">
                  {line.oldNo ?? ""}
                </span>
                <span className="w-9 shrink-0 pr-1.5 text-right text-ink-3 select-none opacity-70">
                  {line.newNo ?? ""}
                </span>
                <span className="w-4 shrink-0 text-center select-none">{sign}</span>
                <span className="min-w-0 pr-3 break-all whitespace-pre-wrap">
                  {showHidden(line.text)}
                </span>
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}
