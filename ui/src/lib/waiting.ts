import type { Approval } from "../core/types.gen";
import type { EgressRequest, PendingEscalation, SpendPause } from "../stores/approvals";
import type { ChatLog } from "../stores/events";
import { toolLabel } from "./tools";

/** No event for this long while a turn runs counts as stalled. */
export const STALL_MS = 120_000;

export type WaitItem =
  | {
      kind: "approval";
      key: string;
      at: number;
      chatId: string;
      approval: Approval;
      position: number;
      queueLength: number;
    }
  | { kind: "egress"; key: string; at: number; chatId: string; request: EgressRequest }
  | { kind: "spend"; key: string; at: number; pause: SpendPause }
  | { kind: "escalation"; key: string; at: number; chatId: string; item: PendingEscalation };

/**
 * Everything waiting on the user across all projects and chats, oldest
 * first: every pending approval (main agent and subagents at any depth),
 * every egress request, every escalation, and the spend pause.
 */
export function waitingItems(
  queues: Record<string, Approval[]>,
  requestedAt: Record<string, number>,
  egress: Array<EgressRequest & { at: number }>,
  spendPause: SpendPause | null,
  escalations: PendingEscalation[] = [],
): WaitItem[] {
  const items: WaitItem[] = [];
  for (const [chatId, queue] of Object.entries(queues)) {
    queue.forEach((approval, i) =>
      items.push({
        kind: "approval",
        key: `a:${approval.id}`,
        at: requestedAt[approval.id] ?? 0,
        chatId,
        approval,
        position: i + 1,
        queueLength: queue.length,
      }),
    );
  }
  for (const request of egress) {
    items.push({
      kind: "egress",
      key: `e:${request.requestId}`,
      at: request.at,
      chatId: request.chatId,
      request,
    });
  }
  for (const item of escalations) {
    items.push({
      kind: "escalation",
      key: `x:${item.escalation.id}`,
      at: item.at,
      chatId: item.chatId,
      item,
    });
  }
  if (spendPause) items.push({ kind: "spend", key: "spend", at: spendPause.at, pause: spendPause });
  return items.sort((a, b) => a.at - b.at);
}

/** What a running chat is doing now, for the Running group. */
export function currentStep(log: ChatLog | undefined): string {
  if (!log) return "Starting";
  const tools = Object.values(log.tools);
  for (let i = tools.length - 1; i >= 0; i--) {
    const t = tools[i];
    if (t && (t.status === "pending" || t.status === "in_progress")) {
      const l = toolLabel(t.call, t.status, t.result);
      return [l.verb, l.target, l.stat].filter(Boolean).join(" ");
    }
  }
  const last = log.items[log.items.length - 1];
  if (last?.kind === "thought" && last.streaming) return "Thinking";
  if (last?.kind === "assistant" && last.streaming) return "Writing a reply";
  return "Working";
}

/** "No activity for N min" once a running chat passes STALL_MS without events. */
export function stalledText(now: number, lastEvent: number | undefined): string | null {
  if (lastEvent === undefined || now - lastEvent < STALL_MS) return null;
  return `No activity for ${Math.floor((now - lastEvent) / 60_000)} min`;
}

export function formatWait(ms: number): string {
  const m = Math.floor(ms / 60_000);
  if (m < 1) return "just now";
  if (m < 60) return `${m} min`;
  return `${Math.floor(m / 60)} h ${m % 60} min`;
}
