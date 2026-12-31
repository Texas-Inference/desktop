import { Globe, PauseCircle, X } from "lucide-react";
import { useState } from "react";
import type { CoreClient, EgressAnswer } from "../core/client";
import { cdPrefix } from "../lib/commands";
import { Choice, useArmed } from "./choice";

function errorCode(err: unknown): string | null {
  if (err && typeof err === "object" && "code" in err) {
    return String((err as { code: unknown }).code);
  }
  return null;
}

/**
 * Answers an egress prompt and drops it from the store only when the command
 * does not reject with `cancelled` (for example, cancelling the native confirm
 * for "Always allow").
 */
export async function submitEgressAnswer(
  client: CoreClient | null,
  requestId: string,
  answer: EgressAnswer,
  dropEgress: (requestId: string) => void,
): Promise<void> {
  if (!client) {
    dropEgress(requestId);
    return;
  }
  try {
    await client.answerEgress(requestId, answer);
    dropEgress(requestId);
  } catch (err: unknown) {
    if (errorCode(err) === "cancelled") return;
    throw err;
  }
}

export interface EgressPromptProps {
  requestId?: string;
  host: string;
  /** The Unicode form, when the ASCII host is an IDNA name. */
  hostUnicode?: string;
  port: number;
  command: string;
  /** A known host group (offered together, spec 6.9). */
  group?: string;
  /** The chat that runs the command (shown in the modal form). */
  chatTitle?: string;
  /** The command's absolute working folder, shown as the `cd` prefix (spec 10.2). */
  cwd?: string | null;
  onAnswer(a: EgressAnswer): void | Promise<void>;
}

/**
 * The egress prompt (spec 6.9, 10.2): the host in ASCII (and Unicode when
 * different), the port, the chat, and the `cd`-prefixed command. Allow
 * once, for this app session, or always in this project, or Deny (the
 * primary button). "Always" raises a native confirm in the core. The 700 ms
 * input lock applies, and nothing has default focus.
 */
export function EgressPrompt({
  requestId,
  host,
  hostUnicode,
  port,
  command,
  group,
  chatTitle,
  cwd,
  onAnswer,
}: EgressPromptProps) {
  const armed = useArmed(requestId);
  const reqKey = requestId ?? "__egress__";
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [errorState, setErrorState] = useState<{ key: string; message: string } | null>(null);
  const pending = pendingKey === reqKey;
  const error = errorState?.key === reqKey ? errorState.message : null;
  const unicode = hostUnicode && hostUnicode !== host ? hostUnicode : null;

  const choose = (answer: EgressAnswer) => {
    if (!armed || pending) return;
    setErrorState(null);
    let result: void | Promise<void>;
    try {
      result = onAnswer(answer);
    } catch (err: unknown) {
      if (errorCode(err) !== "cancelled") {
        setErrorState({ key: reqKey, message: err instanceof Error ? err.message : String(err) });
      }
      return;
    }
    if (result && typeof (result as Promise<void>).then === "function") {
      setPendingKey(reqKey);
      void Promise.resolve(result).then(
        () => setPendingKey((cur) => (cur === reqKey ? null : cur)),
        (err: unknown) => {
          setPendingKey((cur) => (cur === reqKey ? null : cur));
          if (errorCode(err) !== "cancelled") {
            setErrorState({
              key: reqKey,
              message: err instanceof Error ? err.message : String(err),
            });
          }
        },
      );
    }
  };

  return (
    <section
      aria-label="Network access requested"
      className="rounded-xl border border-amber-line bg-surface shadow-card"
    >
      <div className="flex items-center gap-2 border-b border-amber-line/40 bg-amber-soft px-4 py-2.5">
        <Globe size={15} className="text-amber" />
        <span className="text-[13px] font-semibold">Network access requested</span>
        {chatTitle && <span className="ml-auto truncate text-[12px] text-ink-3">{chatTitle}</span>}
      </div>
      <div className="space-y-2 px-4 py-3 text-[12.5px]">
        <p>
          <code data-host="" className="font-mono text-ink">
            {host}
          </code>
          {unicode && (
            <span className="text-ink-3">
              {" "}
              (shown as <span className="font-medium text-amber">{unicode}</span>)
            </span>
          )}
          <span className="text-ink-3"> on port {port}</span>
          {group && <span className="text-ink-3">, part of the {group} group</span>}
        </p>
        <pre
          aria-label="Command"
          className="rounded-md border border-line bg-sunken px-3 py-2 font-mono text-[12px] whitespace-pre-wrap [overflow-wrap:anywhere]"
        >
          {cwd && (
            <span data-cd-prefix="" className="text-ink-3">
              {cdPrefix(cwd)}
            </span>
          )}
          {command}
        </pre>
        {error && (
          <p role="alert" className="text-[12px] text-bad">
            {error}
          </p>
        )}
      </div>
      <div className="flex flex-wrap gap-2 border-t border-line bg-sunken/50 px-4 py-2.5">
        <Choice
          armed={armed}
          disabled={pending}
          label="Allow once"
          onClick={() => choose("once")}
        />
        <Choice
          armed={armed}
          disabled={pending}
          label="Allow for this app session"
          onClick={() => choose("session")}
        />
        <Choice
          armed={armed}
          disabled={pending}
          label={
            group
              ? "Always allow this group in this project"
              : "Always allow this host in this project"
          }
          onClick={() => choose("always")}
        />
        <Choice
          armed={armed}
          disabled={pending}
          primary
          label="Deny"
          onClick={() => choose("deny")}
        />
      </div>
    </section>
  );
}

/**
 * Several chats running: the request shows as a small modal over the app,
 * since no single chat owns the screen (spec 10.2).
 */
export function EgressModal({
  count,
  onClose,
  ...prompt
}: EgressPromptProps & { count: number; onClose(): void }) {
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Network access request"
      className="fixed inset-0 z-40 flex items-start justify-center bg-ink/25 pt-[14vh] backdrop-blur-[2px]"
    >
      <div className="w-[560px] max-w-[92vw]">
        <div className="mb-2 flex items-center text-[12px] text-canvas">
          <span className="rounded-full bg-ink/70 px-2 py-0.5 font-medium">
            {count === 1 ? "1 request" : `1 of ${count} requests`}
          </span>
          <button
            type="button"
            aria-label="Hide for now"
            onClick={onClose}
            className="ml-auto rounded-full bg-ink/70 p-1 hover:bg-ink"
          >
            <X size={12} />
          </button>
        </div>
        <EgressPrompt {...prompt} />
      </div>
    </div>
  );
}

/** The spend pause (spec 6.4): every chat waits until the user chooses. */
export function SpendPause({
  requests,
  window,
  onAnswer,
}: {
  requests: number;
  window: number;
  onAnswer(resume: boolean): void;
}) {
  const armed = useArmed(`${requests}-${window}`);
  return (
    <section
      aria-label="Spend pause"
      className="rounded-xl border border-amber-line bg-surface shadow-card"
    >
      <div className="flex items-center gap-2 border-b border-amber-line/40 bg-amber-soft px-4 py-2.5">
        <PauseCircle size={15} className="text-amber" />
        <span className="text-[13px] font-semibold">Paused to protect your spend</span>
      </div>
      <p className="px-4 py-3 text-[12.5px] text-ink-2">
        The agents made {requests} model requests in {Math.max(1, Math.round(window / 60))} minutes.
        Every chat is paused until you choose.
      </p>
      <div className="flex gap-2 border-t border-line bg-sunken/50 px-4 py-2.5">
        <Choice armed={armed} label="Keep going" onClick={() => onAnswer(true)} />
        <Choice armed={armed} primary label="Stop all chats" onClick={() => onAnswer(false)} />
      </div>
    </section>
  );
}
