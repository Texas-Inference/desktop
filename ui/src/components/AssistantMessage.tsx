import { MarkdownView } from "./MarkdownView";

export function formatAssistantSpeedMeta(
  thoughtDurationMs?: number,
  tokensPerSec?: number,
): string | null {
  const parts: string[] = [];
  if (
    thoughtDurationMs !== undefined &&
    Number.isFinite(thoughtDurationMs) &&
    thoughtDurationMs >= 100
  ) {
    parts.push(`Thought for ${(thoughtDurationMs / 1000).toFixed(1)}s`);
  }
  if (tokensPerSec !== undefined && Number.isFinite(tokensPerSec) && tokensPerSec > 0) {
    const formatted =
      tokensPerSec >= 10 ? String(Math.round(tokensPerSec)) : tokensPerSec.toFixed(1);
    parts.push(`${formatted} t/s`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function AssistantMessage({
  text,
  streaming,
  thoughtDurationMs,
  tokensPerSec,
  onOpenLink,
}: {
  text: string;
  streaming: boolean;
  thoughtDurationMs?: number;
  tokensPerSec?: number;
  onOpenLink?(url: string): void;
}) {
  const meta = !streaming ? formatAssistantSpeedMeta(thoughtDurationMs, tokensPerSec) : null;
  return (
    <div className={`anim-rise text-[14px] text-ink ${streaming ? "streaming" : ""}`}>
      <MarkdownView text={text} onOpenLink={onOpenLink} />
      {meta && (
        <div
          data-testid="assistant-speed-meta"
          className="mt-1.5 inline-flex items-center rounded-full bg-raised/70 px-2 py-0.5 text-[11px] text-ink-3 tabular-nums select-none"
        >
          {meta}
        </div>
      )}
    </div>
  );
}
