import { Check, Copy, ShieldAlert, TriangleAlert } from "lucide-react";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import type { Approval, ApprovalOption } from "../core/types.gen";
import { cdPrefix, copyText, withCd } from "../lib/commands";
import { toSegments } from "../lib/escapes";
import { useCommandActions } from "./commandActions";
import { approvalCommand, assessRisk } from "../lib/risk";
import { DiffView } from "./DiffView";
import { Kbd } from "./ui";

/** All input is ignored for this long after a card appears or changes (spec 10.2). */
export const INPUT_LOCK_MS = 700;

/** First lines of new content shown for a write. */
export const PREVIEW_LINES = 40;

export interface ApprovalCardProps {
  approval: Approval;
  /** 1-based position in the chat's queue. */
  position: number;
  queueLength: number;
  onAnswer(option: ApprovalOption): void | Promise<void>;
  /**
   * Where the number keys and Esc listen. `window` for the one card pinned
   * above the composer. `card` when several cards share a screen (Waiting
   * for you), so a key answers only the card that has focus.
   */
  scope?: "window" | "card";
  /** Explicit project root (overrides CommandActionsContext when provided). */
  root?: string | null;
}

/** Text with hidden characters shown as visible escapes, never truncated. */
export function Exact({
  text,
  label,
  markNewlines = false,
  prefix,
}: {
  text: string;
  label: string;
  /** Commands mark each newline, since a newline starts another command. */
  markNewlines?: boolean;
  /** The `cd <folder> && ` prefix, shown as its own muted segment. */
  prefix?: string;
}) {
  return (
    <pre
      aria-label={label}
      className="rounded-md border border-line bg-sunken px-3 py-2 font-mono text-[12px] leading-[1.55] break-all whitespace-pre-wrap text-ink"
    >
      {prefix !== undefined && (
        <span data-cd-prefix="" className="text-ink-3">
          {toSegments(prefix).map((s, i) =>
            s.escape ? (
              <span key={i} data-escape="" className="text-bad">
                {s.text}
              </span>
            ) : (
              <span key={i}>{s.text}</span>
            ),
          )}
        </span>
      )}
      {toSegments(text, markNewlines).map((s, i) =>
        s.escape ? (
          <span
            key={i}
            data-escape=""
            className="mx-px rounded-[3px] border border-bad/40 bg-bad-soft px-[3px] text-[0.92em] text-bad"
          >
            {s.text}
          </span>
        ) : (
          <span key={i}>{s.text}</span>
        ),
      )}
    </pre>
  );
}

function hashKey(approval: Approval, queueLength: number): string {
  // Any change to the request or to the queue length remounts the card,
  // which restarts the input lock.
  return `${approval.id}|${queueLength}|${JSON.stringify(approval)}`;
}

/**
 * The approval card, pinned above the composer. Keyboard: 1, 2, 3 select
 * options (not on high-risk cards), Esc denies. Enter never approves and no
 * option has focus when the card appears.
 */
export function ApprovalCard(props: ApprovalCardProps) {
  return <ArmedApprovalCard key={hashKey(props.approval, props.queueLength)} {...props} />;
}

function isEditable(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return (
    target.isContentEditable ||
    target.tagName === "INPUT" ||
    target.tagName === "TEXTAREA" ||
    target.tagName === "SELECT"
  );
}

function ArmedApprovalCard({
  approval,
  position,
  queueLength,
  onAnswer,
  scope = "window",
  root: explicitRoot,
}: ApprovalCardProps) {
  const [armed, setArmed] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const cardRef = useRef<HTMLElement>(null);
  const { root: contextRoot } = useCommandActions();
  const root = explicitRoot !== undefined ? explicitRoot : contextRoot;
  const risk = assessRisk(approval, queueLength);
  const shortcuts = !risk.high;
  const deny = approval.options.find((o) => o.kind === "deny");

  const choose = useCallback(
    (option: ApprovalOption) => {
      if (!armed || submittingRef.current) return;
      submittingRef.current = true;
      setSubmitting(true);
      setError(null);
      Promise.resolve(onAnswer(option))
        .catch((err: unknown) => {
          setError(err instanceof Error ? err.message : String(err));
        })
        .finally(() => {
          submittingRef.current = false;
          setSubmitting(false);
        });
    },
    [armed, onAnswer],
  );

  useEffect(() => {
    const timer = setTimeout(() => setArmed(true), INPUT_LOCK_MS);
    return () => clearTimeout(timer);
  }, []);

  useEffect(() => {
    const target: HTMLElement | Window | null = scope === "card" ? cardRef.current : window;
    if (!target) return;
    const onKey = (event: KeyboardEvent) => {
      if (!armed || submittingRef.current || isEditable(event.target)) return;
      if (event.key === "Escape" && deny) {
        event.preventDefault();
        choose(deny);
        return;
      }
      if (!shortcuts || event.metaKey || event.ctrlKey || event.altKey) return;
      const n = Number(event.key);
      if (Number.isInteger(n) && n >= 1 && n <= approval.options.length) {
        const option = approval.options[n - 1];
        if (option) {
          event.preventDefault();
          choose(option);
        }
      }
    };
    const listener = onKey as EventListener;
    target.addEventListener("keydown", listener);
    return () => target.removeEventListener("keydown", listener);
  }, [armed, shortcuts, deny, approval.options, choose, scope]);

  // Enter never approves, even on a button the user tabbed to.
  const blockEnter = (event: ReactKeyboardEvent) => {
    if (event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
    }
  };

  const command = approvalCommand(approval);
  const cwd = approval.preview.workingDir ?? root;
  const path = approval.preview.path;
  const head = approval.preview.contentHead;
  const headLines = head ? head.split("\n") : [];
  const shownHead = headLines.slice(0, PREVIEW_LINES).join("\n");

  return (
    <section
      ref={cardRef}
      role="alertdialog"
      aria-label="Approval needed"
      aria-describedby={`reason-${approval.id}`}
      onKeyDownCapture={blockEnter}
      data-armed={armed ? "true" : "false"}
      className={`relative overflow-hidden rounded-xl border bg-surface shadow-card ${
        risk.high ? "border-bad/45" : "border-amber-line"
      }`}
    >
      {!armed && (
        <span
          aria-hidden
          className={`arming-bar absolute inset-x-0 top-0 h-[2px] ${risk.high ? "bg-bad" : "bg-amber-line"}`}
        />
      )}
      <div
        className={`flex items-center gap-2 border-b px-4 py-2.5 ${
          risk.high ? "border-bad/25 bg-bad-soft" : "border-amber-line/40 bg-amber-soft"
        }`}
      >
        {risk.high ? (
          <TriangleAlert size={15} className="shrink-0 text-bad" />
        ) : (
          <ShieldAlert size={15} className="shrink-0 text-amber" />
        )}
        <span className="text-[13px] font-semibold text-ink">Approval needed</span>
        {risk.high && (
          <span className="rounded-full bg-bad px-2 py-px text-[10.5px] font-semibold tracking-wide text-white uppercase">
            High risk
          </span>
        )}
        <span className="ml-auto text-[11.5px] text-ink-3 tabular-nums">
          {position} of {queueLength}
        </span>
      </div>

      <div className="max-h-[46vh] space-y-3 overflow-y-auto px-4 py-3">
        <p id={`reason-${approval.id}`} className="text-[13.5px] font-medium text-ink">
          {approval.reason}
        </p>

        <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1 text-[12px] text-ink-3">
          <span className="label-caps">Tool</span>
          <code className="font-mono text-[12px] text-ink">{approval.tool}</code>
          <span>from</span>
          <code className="font-mono text-[12px] text-ink">{approval.extension}</code>
        </div>

        {command !== null && (
          <div className="space-y-1">
            <div className="flex items-center gap-2">
              <span className="label-caps">Command</span>
              {cwd ? (
                <button
                  type="button"
                  onClick={() => void copyText(withCd(cwd, command)).then((ok) => setCopied(ok))}
                  className="ml-auto inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-ink-3 hover:bg-raised hover:text-ink"
                >
                  {copied ? <Check size={11} /> : <Copy size={11} />}
                  {copied ? "Copied" : "Copy command"}
                </button>
              ) : (
                <span className="ml-auto text-[11px] text-bad">
                  Working folder unknown. Auto mode never allows this.
                </span>
              )}
            </div>
            <Exact
              text={command}
              label="Exact command"
              markNewlines
              prefix={cwd ? cdPrefix(cwd) : undefined}
            />
          </div>
        )}

        {risk.decoded.map((d, i) => (
          <div key={i} className="space-y-1">
            <span className="label-caps text-bad!">
              {d.source === "powershell"
                ? "Decoded -EncodedCommand (UTF-16LE)"
                : "Decoded base64 payload (UTF-8)"}
            </span>
            {d.text === null ? (
              <p className="text-[12px] text-bad">The payload is not valid base64.</p>
            ) : (
              <Exact text={d.text} label="Decoded command" markNewlines />
            )}
          </div>
        ))}

        {path !== undefined && command === null && (
          <div className="space-y-1">
            <span className="label-caps">Path</span>
            <Exact text={path} label="Exact path" />
          </div>
        )}

        {head !== undefined && (
          <div className="space-y-1">
            <span className="label-caps">
              New content
              {headLines.length > PREVIEW_LINES ? `, first ${PREVIEW_LINES} lines` : ""}
            </span>
            <Exact text={shownHead} label="New content" />
          </div>
        )}

        {approval.preview.diff !== undefined && (
          <div className="space-y-1">
            <span className="label-caps">Change</span>
            <DiffView unified={approval.preview.diff} />
          </div>
        )}

        {approval.writtenFiles.length > 0 && (
          <div className="space-y-1.5">
            <span className="label-caps">Files this chat wrote that the command uses</span>
            {approval.writtenFiles.map((f) => (
              <div key={f.path} className="space-y-1">
                <code className="font-mono text-[12px] text-ink">{f.path}</code>
                <DiffView unified={f.diff} />
              </div>
            ))}
          </div>
        )}

        <details className="group text-[12px]">
          <summary className="cursor-pointer text-ink-3 select-none hover:text-ink-2">
            Arguments
          </summary>
          <div className="mt-1">
            <Exact text={JSON.stringify(approval.args, null, 2)} label="Arguments" />
          </div>
        </details>

        {risk.high && (
          <ul className="space-y-0.5 text-[11.5px] text-ink-3">
            {risk.reasons.map((r) => (
              <li key={r}>{r}</li>
            ))}
          </ul>
        )}
        {error && (
          <p role="alert" className="rounded-lg bg-bad-soft px-3 py-2 text-[12px] text-bad">
            {error}
          </p>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-2 border-t border-line bg-sunken/50 px-4 py-2.5">
        {approval.options.map((option, i) => {
          // High risk: Deny is the primary button. Otherwise the first option is.
          const primary = risk.high ? option.kind === "deny" : i === 0;
          return (
            <button
              key={option.id}
              type="button"
              disabled={submitting}
              aria-disabled={!armed || submitting}
              data-primary={primary ? "true" : undefined}
              onClick={() => choose(option)}
              className={`inline-flex items-center gap-2 rounded-lg px-3 py-1.5 text-[12.5px] font-medium transition disabled:cursor-wait disabled:opacity-55 ${
                primary
                  ? risk.high
                    ? "bg-bad text-white hover:opacity-90"
                    : "bg-ink text-canvas hover:opacity-90"
                  : option.kind === "deny"
                    ? "border border-line-strong bg-surface text-ink hover:border-bad hover:text-bad"
                    : "border border-line-strong bg-surface text-ink hover:border-ink-3"
              } ${armed ? "" : "cursor-wait opacity-55"}`}
            >
              {shortcuts && <Kbd>{i + 1}</Kbd>}
              {option.label}
            </button>
          );
        })}
        <span className="ml-auto flex items-center gap-1.5 text-[11px] text-ink-3">
          <Kbd>Esc</Kbd> denies
          {!shortcuts && <span className="ml-1">Number keys are off for this request</span>}
        </span>
      </div>
    </section>
  );
}
