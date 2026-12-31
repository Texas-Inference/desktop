import { ArrowRight, CircleStop, Check, OctagonAlert, Reply } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import type { Escalation, EscalationOptionKind } from "../core/types.gen";
import { cdPrefix } from "../lib/commands";
import type { AgentRole } from "../lib/roles";
import { INPUT_LOCK_MS } from "./ApprovalCard";
import { RoleChip } from "./RoleChip";

export interface EscalationCardProps {
  escalation: Escalation;
  /** The project root, the `cd` folder when the evidence has none. */
  root?: string | null;
  onAnswer(kind: EscalationOptionKind, text?: string): void | Promise<void>;
  /**
   * Pinned above the composer: the evidence and the attempts fold behind one
   * toggle, so the chat stays readable. The Executive Desk shows everything.
   */
  compact?: boolean;
}

function Label({ children }: { children: string }) {
  return <h4 className="label-caps mb-1">{children}</h4>;
}

/**
 * A decision only the user can make (spec 9.4): the lead tried to fix a
 * failure on its own and stopped at a guardrail, for example a budget the
 * user set. Red-orange, distinct from the amber approvals. The same input
 * lock as approvals holds: nothing answers for 700 ms after it appears, no
 * option has focus, and Enter never approves.
 */
export function EscalationCard({
  escalation,
  root = null,
  onAnswer,
  compact = false,
}: EscalationCardProps) {
  const [armed, setArmed] = useState(false);
  const [details, setDetails] = useState(!compact);
  const [replying, setReplying] = useState(false);
  const [text, setText] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const pendingRef = useRef(false);
  useEffect(() => {
    const t = setTimeout(() => setArmed(true), INPUT_LOCK_MS);
    return () => clearTimeout(t);
  }, []);
  const e = escalation;
  const cwd = e.evidence.workingDir ?? root;
  const blockEnter = (ev: ReactKeyboardEvent) => {
    if (ev.key === "Enter" && !(ev.target instanceof HTMLTextAreaElement)) {
      ev.preventDefault();
      ev.stopPropagation();
    }
  };
  const submit = (kind: EscalationOptionKind, replyText?: string) => {
    if (!armed || pendingRef.current) return;
    setError(null);
    let result: void | Promise<void>;
    try {
      result = onAnswer(kind, replyText);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
      return;
    }
    if (result && typeof (result as Promise<void>).then === "function") {
      pendingRef.current = true;
      setPending(true);
      void Promise.resolve(result).then(
        () => {
          pendingRef.current = false;
          setPending(false);
        },
        (err: unknown) => {
          pendingRef.current = false;
          setPending(false);
          setError(err instanceof Error ? err.message : String(err));
        },
      );
    }
  };
  const answer = (kind: EscalationOptionKind) => {
    if (!armed || pendingRef.current) return;
    if (kind === "reply") {
      setError(null);
      setReplying(true);
      return;
    }
    submit(kind);
  };
  const sendReply = () => {
    if (armed && !pendingRef.current && text.trim()) submit("reply", text.trim());
  };

  return (
    <section
      id={`escalation-${e.id}`}
      role="alertdialog"
      aria-label="Needs a decision"
      aria-describedby={`esc-title-${e.id}`}
      data-escalation-card={e.id}
      data-armed={armed ? "true" : "false"}
      onKeyDownCapture={blockEnter}
      className="relative scroll-mt-6 overflow-hidden rounded-xl border border-decide-line bg-surface shadow-card"
    >
      {!armed && (
        <span aria-hidden className="arming-bar absolute inset-x-0 top-0 h-[2px] bg-decide" />
      )}
      <div className="flex flex-wrap items-center gap-2 border-b border-decide-line/60 bg-decide-soft px-4 py-2.5">
        <OctagonAlert size={15} className="shrink-0 text-decide" />
        <span className="text-[13px] font-semibold text-decide">Needs a decision</span>
        <RoleChip role={e.agent.role as AgentRole} size="sm" />
        <span className="ml-auto text-[11px] text-ink-3">
          The lead stopped at a guardrail. Nothing changes until you answer.
        </span>
      </div>

      <div className="max-h-[46vh] space-y-3 overflow-y-auto px-4 py-3">
        <p id={`esc-title-${e.id}`} className="text-[14px] leading-snug font-semibold text-ink">
          {e.title}
        </p>
        {compact && (
          <button
            type="button"
            aria-expanded={details}
            onClick={() => setDetails(!details)}
            className="text-[12px] font-medium text-ink-3 underline-offset-2 hover:text-ink hover:underline"
          >
            {details ? "Hide the evidence" : "Show what failed, why, and what was tried"}
          </button>
        )}
        {details && (
          <>
            <div>
              <Label>What failed</Label>
              <p className="text-[12.5px] leading-relaxed text-ink-2">{e.failed}</p>
            </div>

            <div>
              <Label>Why</Label>
              <div className="overflow-hidden rounded-lg border border-black/10 bg-term font-mono text-[11.5px] text-term-ink dark:border-white/5">
                {e.evidence.command && (
                  <div className="flex items-start gap-2 border-b border-white/5 px-3 py-2">
                    <span className="text-term-dim select-none">$</span>
                    <span className="min-w-0 flex-1 break-all whitespace-pre-wrap">
                      {cwd && (
                        <span data-cd-prefix="" className="text-term-dim">
                          {cdPrefix(cwd)}
                        </span>
                      )}
                      {e.evidence.command}
                    </span>
                    {e.evidence.exitCode !== undefined && (
                      <span className="shrink-0 rounded bg-bad/20 px-1.5 text-[10.5px] text-bad">
                        exit {e.evidence.exitCode}
                      </span>
                    )}
                  </div>
                )}
                {e.evidence.test && (
                  <p className="border-b border-white/5 px-3 py-1.5 text-term-dim">
                    Failing test: <span className="text-term-ink">{e.evidence.test}</span>
                  </p>
                )}
                {e.evidence.lines.length > 0 && (
                  <pre className="px-3 py-2 leading-[1.5] whitespace-pre-wrap text-term-ink/85">
                    {e.evidence.lines.join("\n")}
                  </pre>
                )}
              </div>
            </div>

            {e.tried.length > 0 && (
              <div>
                <Label>{`What was tried (${e.tried.length} of 3 attempts)`}</Label>
                <ol className="space-y-1">
                  {e.tried.map((t, i) => (
                    <li key={i} className="flex gap-2 text-[12.5px] leading-relaxed text-ink-2">
                      <span className="mt-[3px] flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-raised text-[10px] font-semibold text-ink-2 tabular-nums">
                        {i + 1}
                      </span>
                      <span>{t}</span>
                    </li>
                  ))}
                </ol>
              </div>
            )}
          </>
        )}

        <div className="rounded-lg border border-decide-line/70 bg-decide-soft/60 px-3 py-2">
          <Label>Recommendation</Label>
          <p className="text-[13px] leading-relaxed font-medium text-ink">{e.recommendation}</p>
        </div>

        {replying && (
          <div className="space-y-1.5">
            <label htmlFor={`esc-reply-${e.id}`} className="label-caps">
              Your instruction
            </label>
            <textarea
              id={`esc-reply-${e.id}`}
              autoFocus
              rows={3}
              disabled={pending}
              value={text}
              onChange={(ev) => setText(ev.target.value)}
              placeholder="For example: keep the chart library and raise the budget to 240 kB."
              className="block w-full resize-none rounded-lg border border-line-strong bg-canvas px-3 py-2 text-[13px] leading-relaxed text-ink outline-none placeholder:text-ink-3 focus:border-decide disabled:opacity-60"
            />
          </div>
        )}
        {error && (
          <p role="alert" className="rounded-lg bg-bad-soft px-3 py-2 text-[12px] text-bad">
            {error}
          </p>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-2 border-t border-line bg-sunken/50 px-4 py-2.5">
        {replying ? (
          <>
            <button
              type="button"
              disabled={pending}
              aria-disabled={!armed || pending || !text.trim()}
              onClick={sendReply}
              className={`inline-flex items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12.5px] font-medium text-canvas transition hover:opacity-90 disabled:cursor-wait disabled:opacity-55 ${armed && !pending && text.trim() ? "" : "cursor-not-allowed opacity-55"}`}
            >
              Send to the lead
              <ArrowRight size={12} />
            </button>
            <button
              type="button"
              disabled={pending}
              onClick={() => setReplying(false)}
              className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12.5px] font-medium text-ink hover:border-ink-3 disabled:opacity-55"
            >
              Back
            </button>
          </>
        ) : (
          e.options.map((o) => (
            <button
              key={o.id}
              type="button"
              disabled={pending}
              aria-disabled={!armed || pending}
              data-kind={o.kind}
              onClick={() => answer(o.kind)}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-[12.5px] font-medium transition disabled:cursor-wait disabled:opacity-55 ${
                o.kind === "approve"
                  ? "bg-decide text-white dark:text-[#2a0f06] hover:opacity-90"
                  : o.kind === "stop"
                    ? "border border-line-strong bg-surface text-ink hover:border-bad hover:text-bad"
                    : "border border-line-strong bg-surface text-ink hover:border-ink-3"
              } ${armed && !pending ? "" : "cursor-wait opacity-55"}`}
            >
              {o.kind === "approve" ? (
                <Check size={13} />
              ) : o.kind === "reply" ? (
                <Reply size={13} />
              ) : (
                <CircleStop size={13} />
              )}
              {o.label}
            </button>
          ))
        )}
        <span className="ml-auto text-[11px] text-ink-3">
          Your answer goes to the lead as your next message.
        </span>
      </div>
    </section>
  );
}
