import { Check, Copy, ExternalLink, RotateCcw, SquareTerminal } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { ToolStatus } from "../core/types.gen";
import { cdPrefix, copyText, withCd } from "../lib/commands";
import { toSegments } from "../lib/escapes";
import { Spinner } from "./ui";

export interface CommandOutputProps {
  command: string;
  output: string;
  status: ToolStatus;
  exitCode?: number;
  pid?: number;
  truncated?: boolean;
  /** Absolute working folder. The command shows as `cd <dir> && <command>`. */
  cwd?: string | null;
  /** Failed commands: run it again through the normal approval path. */
  onRerun?(): void;
  /** Rerun is off while the chat has a live turn. */
  rerunDisabled?: boolean;
  /** Failed commands: open an in-app terminal tab in the working folder. */
  onOpenTerminal?(): void;
  /** Failed commands, secondary: the user's own terminal app. */
  onOpenExternal?(): void;
}

function ActionButton({
  label,
  onClick,
  disabled,
  children,
  title,
}: {
  label: string;
  onClick(): void;
  disabled?: boolean;
  children: ReactNode;
  title?: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      title={title ?? label}
      className="inline-flex items-center gap-1.5 rounded-md border border-white/10 bg-white/5 px-2 py-[3px] font-sans text-[11.5px] font-medium text-term-ink transition hover:border-white/25 hover:bg-white/10 disabled:cursor-not-allowed disabled:opacity-45"
    >
      {children}
      {label}
    </button>
  );
}

/** A terminal block: `cd` and the command, live output, the exit status, and actions. */
export function CommandOutput({
  command,
  output,
  status,
  exitCode,
  pid,
  truncated,
  cwd,
  onRerun,
  rerunDisabled,
  onOpenTerminal,
  onOpenExternal,
}: CommandOutputProps) {
  const ref = useRef<HTMLPreElement>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [output]);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(t);
  }, [copied]);

  const running = status === "pending" || status === "in_progress";
  const failed =
    !running && !(exitCode === 0 || (exitCode === undefined && status === "completed"));
  const full = cwd ? withCd(cwd, command) : command;
  let badge;
  if (running) {
    badge = (
      <span className="inline-flex items-center gap-1.5 text-term-dim">
        <Spinner size={10} />
        {pid ? `Running, pid ${pid}` : "Running"}
      </span>
    );
  } else if (!failed) {
    badge = <span className="rounded bg-ok/20 px-1.5 text-ok">exit {exitCode ?? 0}</span>;
  } else {
    badge = (
      <span className="rounded bg-bad/20 px-1.5 text-bad">
        {exitCode !== undefined ? `exit ${exitCode}` : "failed"}
      </span>
    );
  }
  const copy = () => void copyText(full).then((ok) => setCopied(ok));

  return (
    <div
      data-command-card=""
      className="group/cmd overflow-hidden rounded-lg border border-black/10 bg-term font-mono text-[11.5px] text-term-ink dark:border-white/5"
    >
      <div className="flex items-start gap-2 border-b border-white/5 px-3 py-2">
        <span className="text-term-dim select-none">$</span>
        <span
          className="min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere]"
          data-full-command={full}
        >
          {cwd && (
            <span data-cd-prefix="" className="text-term-dim">
              {cdPrefix(cwd)}
            </span>
          )}
          {toSegments(command).map((s, i) =>
            s.escape ? (
              <span key={i} className="rounded bg-bad/25 px-0.5 text-bad">
                {s.text}
              </span>
            ) : (
              <span key={i}>{s.text}</span>
            ),
          )}
        </span>
        <button
          type="button"
          aria-label="Copy command"
          title="Copy command (with cd)"
          onClick={copy}
          className="-my-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-term-dim opacity-60 transition group-hover/cmd:opacity-100 hover:bg-white/10 hover:text-term-ink"
        >
          {copied ? <Check size={11} /> : <Copy size={11} />}
        </button>
        <span className="shrink-0 text-[10.5px]">{badge}</span>
      </div>
      {output && (
        <pre
          ref={ref}
          aria-label="Command output"
          className="max-h-64 overflow-auto px-3 py-2 leading-[1.5] whitespace-pre-wrap text-term-ink/85"
        >
          {output}
          {truncated && <span className="text-term-dim">{"\n"}[output cut at 1 MB]</span>}
        </pre>
      )}
      {failed && (
        <div
          role="group"
          aria-label="Failed command actions"
          className="flex flex-wrap items-center gap-1.5 border-t border-white/5 bg-white/[0.03] px-3 py-1.5"
        >
          {onRerun && (
            <ActionButton
              label="Rerun"
              onClick={onRerun}
              disabled={rerunDisabled}
              title={
                rerunDisabled
                  ? "Rerun is available when the turn ends"
                  : "Ask the agent to run it again. It goes through approval like any command."
              }
            >
              <RotateCcw size={11} />
            </ActionButton>
          )}
          <ActionButton label={copied ? "Copied" : "Copy command"} onClick={copy}>
            {copied ? <Check size={11} /> : <Copy size={11} />}
          </ActionButton>
          {onOpenTerminal && cwd && (
            <ActionButton
              label="Open in Terminal"
              onClick={onOpenTerminal}
              title="Open a terminal tab in this folder"
            >
              <SquareTerminal size={11} />
            </ActionButton>
          )}
          {onOpenExternal && cwd && (
            <button
              type="button"
              aria-label="Open in external terminal"
              title="Open this folder in your own terminal app"
              onClick={onOpenExternal}
              className="inline-flex h-[22px] w-[22px] items-center justify-center rounded-md text-term-dim hover:bg-white/10 hover:text-term-ink"
            >
              <ExternalLink size={11} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
