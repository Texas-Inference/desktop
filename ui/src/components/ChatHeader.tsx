import {
  FoldVertical,
  MessagesSquare,
  PanelRight,
  SquareTerminal,
  Workflow,
  Zap,
} from "lucide-react";
import { useRef, useState, type ReactNode } from "react";
import type { ChatMeta } from "../core/types.gen";
import type { Usage } from "../stores/chats";
import type { ChatPane } from "../stores/ui";
import { ContextMeter } from "./ContextMeter";
import { IconButton } from "./ui";

export interface ChatHeaderProps {
  chat: ChatMeta;
  projectName: string;
  usage?: Usage;
  running: boolean;
  panelOpen: boolean;
  onRename(title: string): void;
  /** Error message when persisting a chat rename fails. */
  renameError?: string | null;
  onCompact(): void | Promise<void>;
  onTogglePanel(): void;
  /** Work mode: the chat region shows the messages or the workflow graph. Leave out to hide the switch. */
  pane?: ChatPane;
  onPane?(pane: ChatPane): void;
  /** Code mode has no right panel to toggle. */
  showPanelToggle?: boolean;
  /** Auto mode with the project default applied (spec 6.8.1). */
  autoMode?: boolean;
  /** The user's terminal panel (spec 6.16). */
  terminalOpen?: boolean;
  onToggleTerminal?(): void;
  /** Running processes (spec 10.2: shown when any). */
  processes?: ReactNode;
  /** Authenticated brand plan & remaining plan credits badge (AB-279). */
  planSummary?: ReactNode;
}

/** Messages or Graph, for the chat region in Work mode. */
export function PaneSwitch({ pane, onPane }: { pane: ChatPane; onPane(pane: ChatPane): void }) {
  const items: Array<{ id: ChatPane; label: string; Icon: typeof Workflow }> = [
    { id: "messages", label: "Chat", Icon: MessagesSquare },
    { id: "graph", label: "Graph", Icon: Workflow },
  ];
  return (
    <div role="tablist" aria-label="Chat view" className="flex shrink-0 rounded-md bg-raised p-0.5">
      {items.map(({ id, label, Icon }) => (
        <button
          key={id}
          role="tab"
          type="button"
          aria-selected={pane === id}
          onClick={() => onPane(id)}
          className={`inline-flex items-center gap-1 rounded-[5px] px-2 py-[3px] text-[11.5px] font-medium transition ${
            pane === id
              ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
              : "text-ink-3 hover:text-ink"
          }`}
        >
          <Icon size={12} />
          {label}
        </button>
      ))}
    </div>
  );
}

export function ChatHeader({
  chat,
  projectName,
  usage,
  running,
  panelOpen,
  onRename,
  renameError,
  onCompact,
  onTogglePanel,
  pane,
  onPane,
  showPanelToggle = true,
  autoMode,
  terminalOpen = false,
  onToggleTerminal,
  processes,
  planSummary,
}: ChatHeaderProps) {
  const [editing, setEditing] = useState<{ chatId: string; draft: string } | null>(null);
  const doneRef = useRef(false);
  const isEditing = editing !== null && editing.chatId === chat.id;
  const [compactingChats, setCompactingChats] = useState<Record<string, boolean>>({});
  const [compactErr, setCompactErr] = useState<{ chatId: string; message: string } | null>(null);
  const compactingRef = useRef<Set<string>>(new Set());
  const compacting = Boolean(compactingChats[chat.id]);
  const compactError = compactErr?.chatId === chat.id ? compactErr.message : null;
  const commit = () => {
    if (doneRef.current) return;
    if (editing && editing.chatId === chat.id) {
      const trimmed = editing.draft.trim();
      if (trimmed && trimmed !== chat.title) {
        doneRef.current = true;
        onRename(trimmed);
      }
    }
    setEditing(null);
  };
  const handleCompact = () => {
    if (compactingRef.current.has(chat.id) || running || !usage) return;
    const targetId = chat.id;
    compactingRef.current.add(targetId);
    setCompactingChats((cur) => ({ ...cur, [targetId]: true }));
    setCompactErr((cur) => (cur?.chatId === targetId ? null : cur));
    Promise.resolve(onCompact())
      .catch((err: unknown) => {
        setCompactErr({
          chatId: targetId,
          message: err instanceof Error ? err.message : String(err),
        });
      })
      .finally(() => {
        compactingRef.current.delete(targetId);
        setCompactingChats((cur) =>
          Object.fromEntries(Object.entries(cur).filter(([k]) => k !== targetId)),
        );
      });
  };
  return (
    <header className="flex h-12 shrink-0 items-center gap-3 border-b border-line px-4">
      <div className="flex min-w-0 flex-1 items-baseline gap-2">
        {!isEditing ? (
          <button
            type="button"
            title="Rename chat"
            onClick={() => {
              doneRef.current = false;
              setEditing({ chatId: chat.id, draft: chat.title });
            }}
            className="min-w-0 truncate rounded px-1 text-[13.5px] font-semibold tracking-[-0.01em] hover:bg-raised"
          >
            {chat.title}
          </button>
        ) : (
          <input
            aria-label="Chat title"
            autoFocus
            value={editing.draft}
            onChange={(e) =>
              setEditing((prev) =>
                prev && prev.chatId === chat.id ? { ...prev, draft: e.target.value } : prev,
              )
            }
            onBlur={commit}
            onKeyDown={(e) => {
              if (e.key === "Enter") commit();
              if (e.key === "Escape") {
                doneRef.current = true;
                setEditing(null);
              }
            }}
            className="min-w-0 flex-1 rounded border border-line-strong bg-surface px-1 text-[13.5px] font-semibold outline-none"
          />
        )}
        {showPanelToggle && (
          <span className="shrink-0 truncate text-[12px] text-ink-3">{projectName}</span>
        )}
        {renameError && (
          <span role="alert" className="shrink-0 truncate text-[11.5px] text-bad">
            {renameError}
          </span>
        )}
        {(autoMode ?? chat.autoMode) && (
          <span
            data-testid="auto-badge"
            title="Auto mode is on: edits and commands inside the project run without asking"
            className="inline-flex shrink-0 items-center gap-1 self-center rounded-full border border-accent/35 bg-accent-soft px-1.5 py-px text-[10.5px] font-semibold text-accent"
          >
            <Zap size={10} />
            Auto
          </span>
        )}
      </div>
      {pane && onPane && <PaneSwitch pane={pane} onPane={onPane} />}
      {processes}
      {planSummary}
      <ContextMeter usage={usage} />
      {compactError && (
        <span
          role="alert"
          className="max-w-[180px] truncate text-[11.5px] text-bad"
          title={compactError}
        >
          {compactError}
        </span>
      )}
      <button
        type="button"
        onClick={handleCompact}
        disabled={running || !usage || compacting}
        title={
          running
            ? "Compact is available when the turn ends"
            : "Summarize the conversation so far to free context"
        }
        className="inline-flex items-center gap-1.5 rounded-md border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium text-ink transition hover:border-ink-3 disabled:cursor-not-allowed disabled:opacity-45 disabled:hover:border-line-strong"
      >
        <FoldVertical size={12} />
        {compacting ? "Compacting" : "Compact"}
      </button>
      {onToggleTerminal && (
        <IconButton
          label={terminalOpen ? "Hide terminal" : "Show terminal"}
          active={terminalOpen}
          onClick={onToggleTerminal}
        >
          <SquareTerminal size={15} />
        </IconButton>
      )}
      {showPanelToggle && (
        <IconButton
          label={panelOpen ? "Hide right panel" : "Show right panel"}
          active={panelOpen}
          onClick={onTogglePanel}
        >
          <PanelRight size={15} />
        </IconButton>
      )}
    </header>
  );
}
