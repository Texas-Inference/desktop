import type { ChangedPath } from "../core/types.gen";
import { ChangeBadge } from "./ui";

export function ChangesList({
  changes,
  selected,
  onSelect,
}: {
  changes: ChangedPath[];
  selected: string | null;
  onSelect(path: string): void;
}) {
  if (changes.length === 0) {
    return (
      <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">
        No files changed in this chat yet.
      </p>
    );
  }
  return (
    <ul aria-label="Changes" className="px-1.5 py-2">
      {changes.map((c) => {
        const slash = c.path.lastIndexOf("/");
        const dir = slash >= 0 ? c.path.slice(0, slash + 1) : "";
        const name = c.path.slice(slash + 1);
        const isSel = selected === c.path;
        return (
          <li key={c.path}>
            <button
              type="button"
              onClick={() => onSelect(c.path)}
              aria-current={isSel ? "true" : undefined}
              className={`flex w-full items-center gap-2 rounded px-2 py-[5px] text-left text-[12.5px] ${
                isSel ? "bg-accent-soft" : "hover:bg-raised"
              }`}
            >
              <ChangeBadge kind={c.kind} />
              <span className="min-w-0 truncate">
                <span className="font-medium text-ink">{name}</span>
                {dir && <span className="ml-1.5 text-[11.5px] text-ink-3">{dir}</span>}
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}
