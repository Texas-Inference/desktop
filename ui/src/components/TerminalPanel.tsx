import {
  ChevronDown,
  ExternalLink,
  Maximize2,
  Minimize2,
  Plus,
  SendHorizontal,
  SquareTerminal,
  X,
} from "lucide-react";
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import type { CoreClient } from "../core/client";
import { relativeTo } from "../lib/commands";
import { plainText } from "../lib/terminalMessage";
import { TERMINAL_MIN, useTerminals, type TerminalTab } from "../stores/terminals";

/** What the panel needs from xterm.js: the parts this file uses. */
interface TermLike {
  write(data: string): void;
  getSelection(): string;
  dispose(): void;
}

const terms = new Map<string, TermLike>();

/** Opens a user terminal tab at a folder (spec 6.16). */
export async function openTerminalTab(
  client: CoreClient | null,
  projectId: string,
  cwd: string,
  title?: string,
): Promise<void> {
  if (!client) return;
  const id = await client.terminalOpen(projectId, cwd);
  if (!id) return;
  const folder = cwd.split(/[\\/]/).filter(Boolean).at(-1) ?? cwd;
  useTerminals.getState().addTab({ id, projectId, cwd, title: title ?? folder, exited: false });
}

function cssVar(name: string, fallback: string): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

/** A real terminal with xterm.js. jsdom has no layout, so tests get the plain fallback below. */
function XtermView({ tab, client }: { tab: TerminalTab; client: CoreClient | null }) {
  const ref = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let disposed = false;
    let cleanup = () => {};
    void (async () => {
      try {
        if (typeof window.matchMedia !== "function") throw new Error("no layout");
        const [{ Terminal }, { FitAddon }] = await Promise.all([
          import("@xterm/xterm"),
          import("@xterm/addon-fit"),
        ]);
        await import("@xterm/xterm/css/xterm.css");
        if (disposed) return;
        const term = new Terminal({
          fontFamily: 'ui-monospace, "SF Mono", "Cascadia Mono", Menlo, Consolas, monospace',
          fontSize: 12.5,
          lineHeight: 1.25,
          cursorBlink: true,
          scrollback: 5000,
          allowProposedApi: false,
          theme: {
            background: cssVar("--term", "#1b1916"),
            foreground: cssVar("--term-ink", "#e9e5dd"),
            cursor: cssVar("--accent", "#f0883a"),
            selectionBackground: "#f0883a55",
          },
        });
        const fit = new FitAddon();
        term.loadAddon(fit);
        term.open(el);
        fit.fit();
        terms.set(tab.id, term);
        let written = 0;
        const flush = (all: string) => {
          if (all.length < written) {
            term.reset();
            written = 0;
          }
          if (all.length > written) {
            term.write(all.slice(written));
            written = all.length;
          }
        };
        flush(useTerminals.getState().output[tab.id] ?? "");
        const unsub = useTerminals.subscribe((s) => flush(s.output[tab.id] ?? ""));
        const data = term.onData((d) => {
          useTerminals.getState().markInput(tab.id, d);
          void client?.terminalWrite(tab.id, d);
        });
        const ro = new ResizeObserver(() => {
          try {
            fit.fit();
            void client?.terminalResize(tab.id, term.cols, term.rows);
          } catch {
            // Hidden tabs have no size.
          }
        });
        ro.observe(el);
        cleanup = () => {
          ro.disconnect();
          data.dispose();
          unsub();
          terms.delete(tab.id);
          term.dispose();
        };
      } catch {
        if (!disposed) setFailed(true);
      }
    })();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [tab.id, client]);
  if (failed) return <PlainTerminal tab={tab} client={client} />;
  return <div ref={ref} data-xterm={tab.id} className="h-full w-full px-2 pt-1.5" />;
}

/** The fallback where xterm.js cannot run: the output as text and a line input. */
function PlainTerminal({ tab, client }: { tab: TerminalTab; client: CoreClient | null }) {
  const output = useTerminals((s) => s.output[tab.id] ?? "");
  const [line, setLine] = useState("");
  return (
    <div className="flex h-full flex-col font-mono text-[12px] text-term-ink">
      <pre
        aria-label="Terminal output"
        className="min-h-0 flex-1 overflow-auto px-3 py-2 whitespace-pre-wrap"
      >
        {plainText(output)}
      </pre>
      <input
        aria-label="Terminal input"
        value={line}
        onChange={(e) => setLine(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter") return;
          useTerminals.getState().markInput(tab.id, "\r");
          void client?.terminalWrite(tab.id, `${line}\r`);
          setLine("");
        }}
        className="border-t border-white/10 bg-transparent px-3 py-1.5 text-term-ink outline-none"
      />
    </div>
  );
}

export interface TerminalPanelProps {
  client: CoreClient | null;
  projectId: string | null;
  root: string | null;
  /** True while the active chat is running a turn: disables "Send to agent". */
  busy?: boolean;
  /** Sends text to the chat as a user-provided message. */
  onSend(text: string, cwd: string): void | Promise<void>;
  /** Fills the center when maximized, else sits at its height. */
  fill?: boolean;
}

/**
 * The user's terminals (spec 6.16), docked at the bottom of the center like
 * VS Code's panel: tabs, resize by dragging the top edge, maximize, and "Send
 * to agent". The agent never writes here. Its own command runs stay as
 * read-only cards in the chat.
 */
export function TerminalPanel({
  client,
  projectId,
  root,
  busy = false,
  onSend,
}: TerminalPanelProps) {
  const allTabs = useTerminals((s) => s.tabs);
  const tabs = useMemo(
    () => allTabs.filter((t) => t.projectId === projectId),
    [allTabs, projectId],
  );
  const active = useTerminals((s) =>
    projectId ? (s.activeByProject[projectId] ?? s.active) : s.active,
  );
  const current = tabs.find((t) => t.id === active) ?? tabs[0];
  const currentId = current?.id ?? null;
  const lastRun = useTerminals((s) => (currentId ? (s.lastRun[currentId] ?? "") : ""));
  const height = useTerminals((s) => s.height);
  const maximized = useTerminals((s) => s.maximized);
  const ui = useTerminals.getState();
  const demo = client?.kind === "fixture";
  const drag = useRef<{ y: number; h: number } | null>(null);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<{ key: string; message: string } | null>(null);
  const errorKey = `${projectId ?? ""}:${currentId ?? ""}`;
  const error = sendError?.key === errorKey ? sendError.message : null;

  const onPointerDown = (e: ReactPointerEvent) => {
    drag.current = { y: e.clientY, h: height };
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
  };
  const onPointerMove = (e: ReactPointerEvent) => {
    if (drag.current) ui.setHeight(drag.current.h + (drag.current.y - e.clientY));
  };

  const send = () => {
    if (!current || busy || sending) return;
    const selected = terms.get(current.id)?.getSelection() ?? "";
    const text = selected.trim() ? selected : lastRun.trim();
    if (!text) return;
    setSendError(null);
    let result: void | Promise<void>;
    try {
      result = onSend(text, current.cwd);
    } catch (err: unknown) {
      setSendError({ key: errorKey, message: err instanceof Error ? err.message : String(err) });
      return;
    }
    if (result && typeof (result as Promise<void>).then === "function") {
      setSending(true);
      void Promise.resolve(result).then(
        () => setSending(false),
        (err: unknown) => {
          setSending(false);
          setSendError({
            key: errorKey,
            message: err instanceof Error ? err.message : String(err),
          });
        },
      );
    }
  };

  return (
    <section
      data-region="terminal"
      aria-label="Terminal"
      className={`relative flex shrink-0 flex-col overflow-hidden border-t border-line bg-term ${maximized ? "min-h-0 flex-1" : ""}`}
      style={maximized ? undefined : { height }}
    >
      {!maximized && (
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Resize terminal"
          aria-valuemin={TERMINAL_MIN}
          aria-valuenow={height}
          tabIndex={0}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={() => (drag.current = null)}
          onKeyDown={(e) => {
            if (e.key === "ArrowUp") ui.setHeight(height + 24);
            if (e.key === "ArrowDown") ui.setHeight(height - 24);
          }}
          className="absolute inset-x-0 top-0 z-10 h-[5px] cursor-row-resize hover:bg-accent/40"
        />
      )}
      <div
        role="tablist"
        aria-label="Terminals"
        className="flex h-9 shrink-0 items-center gap-0.5 border-b border-white/[0.07] pr-1.5 pl-2 font-sans"
      >
        <SquareTerminal size={13} className="mr-1 text-term-dim" />
        {tabs.map((t) => {
          const on = t.id === current?.id;
          return (
            <span
              key={t.id}
              className={`group inline-flex h-7 items-center gap-1 rounded-md pr-1 pl-2.5 text-[11.5px] ${
                on ? "bg-white/[0.09] text-term-ink" : "text-term-dim hover:text-term-ink"
              }`}
            >
              <button
                type="button"
                role="tab"
                aria-selected={on}
                onClick={() => ui.setActive(t.id)}
                title={t.cwd}
                className="max-w-[160px] truncate"
              >
                {t.title}
                {t.exited && <span className="text-term-dim"> (exited)</span>}
              </button>
              <button
                type="button"
                aria-label={`Close ${t.title}`}
                onClick={() => {
                  void client?.terminalClose(t.id);
                  ui.closeTab(t.id);
                }}
                className="rounded p-0.5 opacity-50 group-hover:opacity-100 hover:bg-white/10"
              >
                <X size={11} />
              </button>
            </span>
          );
        })}
        <button
          type="button"
          aria-label="New terminal"
          title="New terminal in the project folder"
          disabled={!projectId || !root}
          onClick={() => projectId && root && void openTerminalTab(client, projectId, root)}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-term-dim hover:bg-white/10 hover:text-term-ink"
        >
          <Plus size={13} />
        </button>
        <span className="flex-1" />
        {demo && (
          <span
            title="This preview build has no core. The terminal runs a scripted demo shell."
            className="mr-1.5 rounded-full border border-amber-line/60 px-2 text-[10.5px] leading-[18px] font-semibold text-amber-line"
          >
            Demo shell
          </span>
        )}
        <button
          type="button"
          onClick={send}
          disabled={!current || busy || sending}
          title={
            busy
              ? "Wait for the current turn to finish before sending terminal output"
              : "Send the selection, or the last command's output, to the chat as your message"
          }
          className="mr-1 inline-flex h-7 items-center gap-1.5 rounded-md border border-white/10 px-2 text-[11.5px] font-medium text-term-ink hover:border-white/25 hover:bg-white/10 disabled:opacity-40"
        >
          <SendHorizontal size={12} />
          Send to agent
        </button>
        {current && projectId && root && relativeTo(root, current.cwd) !== null && (
          <button
            type="button"
            aria-label="Open in external terminal"
            title="Open this folder in your own terminal app"
            onClick={() =>
              void client?.openTerminal(projectId, relativeTo(root, current.cwd) ?? "")
            }
            className="inline-flex h-7 w-7 items-center justify-center rounded-md text-term-dim hover:bg-white/10 hover:text-term-ink"
          >
            <ExternalLink size={12.5} />
          </button>
        )}
        <button
          type="button"
          aria-label={maximized ? "Restore terminal" : "Maximize terminal"}
          onClick={() => ui.setMaximized(!maximized)}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-term-dim hover:bg-white/10 hover:text-term-ink"
        >
          {maximized ? <Minimize2 size={12.5} /> : <Maximize2 size={12.5} />}
        </button>
        <button
          type="button"
          aria-label="Hide terminal"
          onClick={() => {
            ui.setMaximized(false);
            ui.setOpen(false);
          }}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-term-dim hover:bg-white/10 hover:text-term-ink"
        >
          <ChevronDown size={14} />
        </button>
      </div>
      {error && (
        <p
          role="alert"
          className="shrink-0 border-b border-bad/30 bg-bad-soft px-3 py-1 font-sans text-[11.5px] text-bad"
        >
          {error}
        </p>
      )}
      <div className="relative min-h-0 flex-1">
        {tabs.length === 0 && (
          <p className="flex h-full items-center justify-center font-sans text-[12px] text-term-dim">
            No terminal open. Press + to start one in the project folder.
          </p>
        )}
        {tabs.map((t) => (
          <div
            key={t.id}
            role="tabpanel"
            aria-label={t.title}
            className={`absolute inset-0 ${t.id === current?.id ? "" : "invisible"}`}
          >
            <XtermView tab={t} client={client} />
          </div>
        ))}
      </div>
    </section>
  );
}
