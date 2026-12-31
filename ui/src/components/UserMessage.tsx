import { SquareTerminal } from "lucide-react";
import { TERMINAL_HEADER } from "../lib/terminalMessage";

export function UserMessage({ text }: { text: string }) {
  const fromTerminal = text.startsWith(TERMINAL_HEADER);
  return (
    <div className="anim-rise flex justify-end">
      <div
        data-source={fromTerminal ? "terminal" : undefined}
        className={`max-w-[85%] rounded-2xl rounded-br-md border px-3.5 py-2 text-[14px] leading-relaxed whitespace-pre-wrap text-ink ${
          fromTerminal
            ? "border-line-strong bg-surface font-mono text-[12px]"
            : "border-line bg-raised"
        }`}
      >
        {fromTerminal && (
          <span className="mb-1 flex items-center gap-1.5 font-sans text-[11px] font-semibold text-ink-3">
            <SquareTerminal size={12} />
            From your terminal, sent by you
          </span>
        )}
        {fromTerminal ? text.slice(text.indexOf("\n") + 1) : text}
      </div>
    </div>
  );
}
