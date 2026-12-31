import { FileText, Sparkles } from "lucide-react";
import type { SkillInfo } from "../core/client";

/** Shown when the project has no skills (spec 10.2). */
export const NO_SKILLS = "No skills yet. Import a skill folder in Settings, Skills.";

function Shell({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div
      role="listbox"
      aria-label={label}
      className="absolute right-0 bottom-[calc(100%+6px)] left-0 z-30 max-h-[280px] overflow-y-auto rounded-xl border border-line bg-surface p-1 shadow-[var(--shadow)]"
    >
      {children}
    </div>
  );
}

/** The `/` menu: discovered skills. Picking one inserts "Use the `name` skill.". */
export function SkillMenu({
  skills,
  active,
  onPick,
  onHover,
}: {
  skills: SkillInfo[];
  active: number;
  onPick(skill: SkillInfo): void;
  onHover(index: number): void;
}) {
  return (
    <Shell label="Skills">
      {skills.length === 0 ? (
        <p className="px-3 py-2.5 text-[12.5px] text-ink-3">{NO_SKILLS}</p>
      ) : (
        skills.map((s, i) => (
          <button
            key={`${s.source}/${s.name}`}
            type="button"
            role="option"
            aria-selected={i === active}
            onMouseDown={(e) => {
              e.preventDefault();
              onPick(s);
            }}
            onMouseEnter={() => onHover(i)}
            className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left ${i === active ? "bg-raised" : ""}`}
          >
            <Sparkles size={13} className="shrink-0 text-accent" />
            <span className="font-mono text-[12.5px] text-ink">{s.name}</span>
            <span className="ml-auto truncate text-[11px] text-ink-3">
              {s.source === "bundled" ? "imported" : s.source}
            </span>
          </button>
        ))
      )}
    </Shell>
  );
}

/** The `@` list: project files, fuzzy matched. Picking one inserts its relative path. */
export function FileMention({
  files,
  active,
  onPick,
  onHover,
}: {
  files: string[];
  active: number;
  onPick(path: string): void;
  onHover(index: number): void;
}) {
  return (
    <Shell label="Files">
      {files.length === 0 ? (
        <p className="px-3 py-2.5 text-[12.5px] text-ink-3">No matching files.</p>
      ) : (
        files.map((f, i) => {
          const cut = f.lastIndexOf("/") + 1;
          return (
            <button
              key={f}
              type="button"
              role="option"
              aria-selected={i === active}
              onMouseDown={(e) => {
                e.preventDefault();
                onPick(f);
              }}
              onMouseEnter={() => onHover(i)}
              className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left ${i === active ? "bg-raised" : ""}`}
            >
              <FileText size={13} className="shrink-0 text-ink-3" />
              <span className="font-mono text-[12.5px] text-ink">{f.slice(cut)}</span>
              <span className="truncate font-mono text-[11px] text-ink-3">{f.slice(0, cut)}</span>
            </button>
          );
        })
      )}
    </Shell>
  );
}
