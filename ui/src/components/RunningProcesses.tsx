import { Activity, Square } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { Process } from "../core/types.gen";
import { useNow } from "../hooks/useNow";
import { useProcesses } from "../stores/processes";

const EMPTY: Process[] = [];

function since(started: string, now: number): string {
  const t = Date.parse(started);
  if (!Number.isFinite(t)) return "";
  const s = Math.max(0, Math.round((now - t) / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m}m ${s % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

/**
 * Running processes in the chat header (spec 10.2, 10.4): the agent's live
 * commands in this chat, each with Stop. Shown only while any run. Stop
 * ends the process tree in the core (`stop_process`).
 */
export function RunningProcesses({
  chatId,
  onStop,
}: {
  chatId: string;
  onStop(pid: number): void | Promise<void>;
}) {
  const processes = useProcesses((s) => s.byChat[chatId] ?? EMPTY);
  const [openFor, setOpenFor] = useState<string | null>(null);
  const [stopping, setStopping] = useState<Record<string, boolean>>({});
  const stoppingRef = useRef<Set<string>>(new Set());
  const mountedRef = useRef(true);
  const [problemState, setProblemState] = useState<{ chatId: string; text: string } | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const now = useNow(1000);

  const open = openFor === chatId;
  const problem = problemState?.chatId === chatId ? problemState.text : null;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const liveKeys = new Set(processes.map((p) => `${chatId}:${p.pid}`));
    for (const k of stoppingRef.current) {
      if (k.startsWith(`${chatId}:`) && !liveKeys.has(k)) stoppingRef.current.delete(k);
    }
  }, [chatId, processes]);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpenFor(null);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);

  if (processes.length === 0) return null;

  const handleStop = (pid: number) => {
    const key = `${chatId}:${pid}`;
    if (stoppingRef.current.has(key)) return;
    const targetChat = chatId;
    stoppingRef.current.add(key);
    setProblemState(null);
    setStopping((s) => ({ ...s, [key]: true }));
    Promise.resolve(onStop(pid))
      .catch((err: unknown) => {
        if (!mountedRef.current) return;
        setProblemState({
          chatId: targetChat,
          text: err instanceof Error ? err.message : String(err),
        });
      })
      .finally(() => {
        stoppingRef.current.delete(key);
        if (!mountedRef.current) return;
        setStopping((s) => Object.fromEntries(Object.entries(s).filter(([k]) => k !== key)));
      });
  };
  return (
    <div ref={box} className="relative">
      <button
        type="button"
        aria-expanded={open}
        aria-label={`${processes.length} running ${processes.length === 1 ? "process" : "processes"}`}
        onClick={() => setOpenFor(open ? null : chatId)}
        className="inline-flex items-center gap-1.5 rounded-md border border-line-strong bg-surface px-2 py-1 text-[12px] font-medium text-ink hover:border-ink-3"
      >
        <span className="relative flex h-2 w-2">
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-ok opacity-50" />
          <span className="relative inline-flex h-2 w-2 rounded-full bg-ok" />
        </span>
        <span className="tabular-nums">{processes.length}</span>
        <span className="text-ink-2">running</span>
      </button>
      {open && (
        <div
          role="dialog"
          aria-label="Running processes"
          className="absolute top-9 right-0 z-30 w-[420px] rounded-xl border border-line bg-surface p-1.5 shadow-[var(--shadow)]"
        >
          <p className="label-caps flex items-center gap-1.5 px-2.5 pt-1.5 pb-2">
            <Activity size={11} />
            Started by the agent in this chat
          </p>
          {problem && (
            <p
              role="alert"
              className="mx-2 mb-1.5 rounded-lg bg-bad-soft px-2.5 py-1.5 text-[11.5px] text-bad"
            >
              {problem}
            </p>
          )}
          <ul className="space-y-0.5">
            {processes.map((p) => {
              const isStopping = Boolean(stopping[`${chatId}:${p.pid}`]);
              return (
                <li
                  key={p.pid}
                  data-pid={p.pid}
                  className="group flex items-center gap-3 rounded-lg px-2.5 py-2 hover:bg-sunken"
                >
                  <div className="min-w-0 flex-1">
                    <code
                      className="block truncate font-mono text-[12px] text-ink"
                      title={p.command}
                    >
                      {p.command}
                    </code>
                    <span className="text-[11px] text-ink-3 tabular-nums">
                      pid {p.pid} · {since(p.started, now)}
                    </span>
                  </div>
                  <button
                    type="button"
                    disabled={isStopping}
                    onClick={() => handleStop(p.pid)}
                    className="inline-flex shrink-0 items-center gap-1 rounded-md border border-bad/40 px-2 py-1 text-[11.5px] font-medium text-bad hover:bg-bad-soft disabled:opacity-50"
                  >
                    <Square size={9} fill="currentColor" />
                    {isStopping ? "Stopping" : "Stop"}
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </div>
  );
}
