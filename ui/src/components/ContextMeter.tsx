import type { Usage } from "../stores/chats";

function k(n: number): string {
  return n >= 1000 ? `${Math.round(n / 100) / 10}k`.replace(".0k", "k") : String(n);
}

/** Context window use for the chat (ACP `usage_update`). */
export function ContextMeter({ usage }: { usage: Usage | undefined }) {
  if (!usage || usage.size <= 0) return null;
  const pct = Math.min(100, Math.round((usage.used / usage.size) * 100));
  const fill = pct >= 85 ? "bg-bad" : pct >= 65 ? "bg-amber-line" : "bg-accent";
  return (
    <div
      role="meter"
      aria-label="Context used"
      aria-valuemin={0}
      aria-valuemax={usage.size}
      aria-valuenow={usage.used}
      title={`${usage.used.toLocaleString("en-US")} of ${usage.size.toLocaleString("en-US")} tokens`}
      className="flex items-center gap-2 text-[11.5px] text-ink-3 tabular-nums"
    >
      <span className="relative h-1.5 w-16 overflow-hidden rounded-full bg-raised">
        <span
          className={`absolute inset-y-0 left-0 rounded-full ${fill}`}
          style={{ width: `${Math.max(pct, 2)}%` }}
        />
      </span>
      <span>
        {k(usage.used)} / {k(usage.size)}
      </span>
    </div>
  );
}
