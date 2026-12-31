import { ChevronRight, Sparkles } from "lucide-react";
import { useState } from "react";

export function ThinkingBlock({
  text,
  streaming,
  durationMs,
}: {
  text: string;
  streaming: boolean;
  durationMs?: number;
}) {
  const [open, setOpen] = useState(false);
  const label = streaming
    ? "Thinking"
    : durationMs !== undefined && Number.isFinite(durationMs) && durationMs >= 100
      ? `Thought for ${(durationMs / 1000).toFixed(1)}s`
      : "Thought";
  return (
    <div className="anim-rise">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="group inline-flex items-center gap-1.5 rounded-md py-0.5 pr-1.5 text-[12.5px] text-ink-3 hover:text-ink-2"
      >
        <Sparkles size={13} className={streaming ? "animate-pulse text-accent" : ""} />
        <span className={`tabular-nums ${streaming ? "animate-pulse" : ""}`}>{label}</span>
        <ChevronRight size={12} className={`transition-transform ${open ? "rotate-90" : ""}`} />
      </button>
      {open && (
        <p className="mt-1 ml-[6px] border-l-2 border-line pl-3 text-[12.5px] leading-relaxed whitespace-pre-wrap text-ink-2 italic">
          {text}
        </p>
      )}
    </div>
  );
}
