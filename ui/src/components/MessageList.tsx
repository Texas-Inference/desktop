import { CircleAlert } from "lucide-react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useMemo, useRef, type ReactNode } from "react";
import type { StopReason } from "../core/types.gen";
import type { Settled } from "../stores/approvals";
import type { ChatItem, ChatLog, ToolState } from "../stores/events";
import { AssistantMessage } from "./AssistantMessage";
import { ThinkingBlock } from "./ThinkingBlock";
import { ReadGroup, ToolCallCard } from "./ToolCallCard";
import { UserMessage } from "./UserMessage";
import { registerVirtualJump, type JumpTarget } from "../lib/jump";
import { saveScroll, savedScroll } from "../stores/restore";

type Row =
  | { kind: "item"; item: ChatItem }
  | { kind: "tools"; id: string; tools: ToolState[] }
  | { kind: "reads"; id: string; tools: ToolState[] };

/** Groups consecutive tool calls into one run, and consecutive reads into "Read N files". */
export function toRows(log: ChatLog): Row[] {
  const rows: Row[] = [];
  for (const item of log.items) {
    if (item.kind !== "tool") {
      rows.push({ kind: "item", item });
      continue;
    }
    const tool = log.tools[item.id];
    if (!tool) continue;
    const last = rows[rows.length - 1];
    if (tool.call.category === "read") {
      if (last?.kind === "reads") last.tools.push(tool);
      else rows.push({ kind: "reads", id: item.id, tools: [tool] });
      continue;
    }
    if (last?.kind === "tools") last.tools.push(tool);
    else rows.push({ kind: "tools", id: item.id, tools: [tool] });
  }
  return rows;
}

function k(n: number): string {
  return `${Math.round(n / 1000)}k`;
}

/** "Context compacted: 112k to 18k tokens." */
export function compactedText(before: number, after: number): string {
  return `Context compacted: ${k(before)} to ${k(after)} tokens.`;
}

const STOP_TEXT: Partial<Record<StopReason, string>> = {
  max_tokens: "The reply hit the model's length limit.",
  max_turn_requests: "The agent hit its step limit for this turn.",
  refusal: "The model declined to continue.",
  cancelled: "Stopped.",
  interrupted: "The turn was interrupted. The app or the agent restarted.",
  stalled: "The turn stalled with no progress and was stopped.",
};

export interface MessageListProps {
  log: ChatLog;
  settled: Record<string, Settled>;
  waitingSessions: Set<string>;
  onOpenLink?(url: string): void;
  /** The chat, for the restored scroll position. */
  chatId?: string;
}

/**
 * Above this many rows the list renders only the rows near the viewport
 * (spec 10: `@tanstack/react-virtual`). Shorter chats render every row, so
 * jumps, find in page, and the screen reader see the whole chat.
 */
export const VIRTUAL_THRESHOLD = 120;

function rowKey(row: Row): string {
  return row.kind === "item" ? row.item.id : row.id;
}

/** The row holding a jump target, for a virtualized list. */
function rowIndexOf(rows: Row[], target: JumpTarget): number {
  if (target.kind === "approval" || target.kind === "escalation") return rows.length - 1;
  if (target.kind === "agent" && target.id === "main") return rows.length - 1;
  const id = target.id;
  return rows.findIndex((r) => {
    if (r.kind === "item") return false;
    return r.tools.some(
      (t) => t.call.id === id || (target.kind === "agent" && t.subagentSessionId === id),
    );
  });
}

export function MessageList({
  log,
  settled,
  waitingSessions,
  onOpenLink,
  chatId,
}: MessageListProps) {
  const rows = useMemo(() => toRows(log), [log]);
  const ref = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const virtual = rows.length > VIRTUAL_THRESHOLD;
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: virtual ? rows.length : 0,
    getScrollElement: () => ref.current,
    estimateSize: () => 96,
    overscan: 6,
    getItemKey: (i) => (rows[i] ? rowKey(rows[i]) : i),
    initialRect: { width: 760, height: 800 },
  });

  // Reset restore/stick state when switching chats so lazy loadChat does not latch early.
  const restored = useRef<string | null>(null);
  useEffect(() => {
    restored.current = null;
    stick.current = chatId ? savedScroll(chatId) === undefined : true;
  }, [chatId]);

  // The restored scroll position, once per chat — deferred until rows are actually loaded.
  useEffect(() => {
    const el = ref.current;
    if (!el || !chatId || restored.current === chatId) return;
    if (rows.length === 0) return;
    restored.current = chatId;
    const offset = savedScroll(chatId);
    if (offset === undefined) {
      stick.current = true;
      return;
    }
    stick.current = false;
    if (virtual) virtualizer.scrollToOffset(offset);
    else el.scrollTop = offset;
  }, [chatId, rows.length, virtual, virtualizer]);

  useEffect(() => {
    const el = ref.current;
    if (!el || !stick.current) return;
    if (virtual) virtualizer.scrollToIndex(rows.length - 1, { align: "end" });
    else el.scrollTop = el.scrollHeight;
  });

  const jump = useCallback(
    (target: JumpTarget) => {
      if (!virtual) return false;
      const index = rowIndexOf(rows, target);
      if (index < 0) return false;
      stick.current = false;
      virtualizer.scrollToIndex(index, { align: "center" });
      return true;
    },
    [virtual, rows, virtualizer],
  );
  useEffect(() => {
    registerVirtualJump(jump);
    return () => registerVirtualJump(null);
  }, [jump]);

  const lastSaved = useRef(0);
  const renderRow = (row: Row): ReactNode => {
    if (row.kind === "reads") {
      return (
        <div
          id={`tool-${row.id}`}
          data-agent-row="main"
          data-tool-ids={row.tools.map((t) => t.call.id).join(" ")}
        >
          <ReadGroup items={row.tools} />
        </div>
      );
    }
    if (row.kind === "tools") {
      return (
        <div data-agent-row="main" className="relative flex flex-col gap-0.5">
          {row.tools.map((t) => (
            <ToolCallCard
              key={t.call.id}
              tool={t}
              tools={log.tools}
              settled={settled}
              chatId={chatId}
              waitingSessions={waitingSessions}
            />
          ))}
        </div>
      );
    }
    const it = row.item;
    switch (it.kind) {
      case "user":
        return <UserMessage text={it.text} />;
      case "assistant":
        return (
          <AssistantMessage
            text={it.text}
            streaming={it.streaming}
            thoughtDurationMs={it.thoughtDurationMs}
            tokensPerSec={it.tokensPerSec}
            onOpenLink={onOpenLink}
          />
        );
      case "thought":
        return <ThinkingBlock text={it.text} streaming={it.streaming} durationMs={it.durationMs} />;
      case "compacted":
        return (
          <div role="note" className="flex items-center gap-3 text-[11.5px] text-ink-3">
            <span className="h-px flex-1 bg-line" />
            {compactedText(it.before, it.after)}
            <span className="h-px flex-1 bg-line" />
          </div>
        );
      case "turn_end": {
        const text = STOP_TEXT[it.stopReason];
        return text ? (
          <p
            data-stop={it.stopReason}
            className={`text-center text-[11.5px] ${it.stopReason === "interrupted" || it.stopReason === "stalled" ? "font-medium text-amber" : "text-ink-3"}`}
          >
            {text}
          </p>
        ) : null;
      }
      case "error":
        return (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-lg border border-bad/30 bg-bad-soft px-3 py-2 text-[12.5px] text-bad"
          >
            <CircleAlert size={14} className="mt-0.5 shrink-0" />
            <span>{it.message}</span>
          </div>
        );
      default:
        return null;
    }
  };

  return (
    <div
      ref={ref}
      onScroll={(e) => {
        const el = e.currentTarget;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
        const now = Date.now();
        if (chatId && now - lastSaved.current > 250) {
          lastSaved.current = now;
          saveScroll(chatId, el.scrollTop);
        }
      }}
      className="min-h-0 flex-1 overflow-y-auto"
      aria-label="Messages"
      data-virtual={virtual ? "on" : "off"}
    >
      {virtual ? (
        <div className="mx-auto max-w-[760px] px-6 pt-6 pb-10">
          <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((v) => {
              const row = rows[v.index];
              if (!row) return null;
              return (
                <div
                  key={v.key}
                  data-index={v.index}
                  data-row=""
                  ref={virtualizer.measureElement}
                  className="absolute top-0 left-0 w-full pb-3.5"
                  style={{ transform: `translateY(${v.start}px)` }}
                >
                  {renderRow(row)}
                </div>
              );
            })}
          </div>
        </div>
      ) : (
        <div className="mx-auto flex max-w-[760px] flex-col gap-3.5 px-6 pt-6 pb-10">
          {rows.length === 0 && (
            <p className="pt-24 text-center text-[13px] text-ink-3">
              No messages in this chat yet.
            </p>
          )}
          {rows.map((row) => (
            <div key={rowKey(row)} data-row="" className="contents">
              {renderRow(row)}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
