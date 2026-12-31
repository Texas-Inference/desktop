import { create } from "zustand";
import type {
  Approval,
  CoreEvent,
  DecidedBy,
  Decision,
  Escalation,
  EscalationAnswer,
} from "../core/types.gen";
import { clock } from "./clock";

export interface Settled {
  decision: Decision;
  by: DecidedBy;
  reason: string;
  /** The policy allowed it under auto mode (spec 6.8.1). */
  autoMode?: boolean;
  /** The request, so the UI can check an auto-mode decision against its own rules. */
  approval?: Approval;
}

/** An escalation waiting for the user's decision (spec 9.4). */
export interface PendingEscalation {
  chatId: string;
  escalation: Escalation;
  at: number;
}

export type EgressRequest = Omit<Extract<CoreEvent, { type: "egress_request" }>, "type">;

export interface SpendPause {
  requests: number;
  window: number;
  at: number;
}

/** Chat-scoped key for `useApprovals.settled` so colliding toolCallIds across chats never overwrite. */
export function settledKey(chatId: string, toolCallId: string): string {
  return `${chatId}:${toolCallId}`;
}

/** Looks up a settled decision by chat-scoped key first, with bare toolCallId fallback for isolated fixtures. */
export function lookupSettled(
  settled: Record<string, Settled>,
  toolCallId: string,
  chatId?: string | null,
): Settled | undefined {
  if (chatId) {
    const scoped = settled[settledKey(chatId, toolCallId)];
    if (scoped) return scoped;
  }
  return settled[toolCallId];
}

interface ApprovalsState {
  /** Pending approvals per chat, oldest first. */
  queues: Record<string, Approval[]>;
  /** Approval id to the clock time it arrived. */
  requestedAt: Record<string, number>;
  /** `${chatId}:${toolCallId}` to how its approval was settled. */
  settled: Record<string, Settled>;
  /** Egress requests waiting for an answer, oldest first. */
  egress: Array<EgressRequest & { at: number }>;
  spendPause: SpendPause | null;
  /** Escalations waiting for a decision, oldest first. */
  escalations: PendingEscalation[];
  /** Every escalation seen, pending or answered, by id (for the chat row). */
  escalationById: Record<string, Escalation>;
  /** Owning chatId of each escalation id, so deleted chats prune escalations cleanly. */
  escalationChatById: Record<string, string>;
  /** How each answered escalation was answered. */
  escalationAnswers: Record<string, { answer: EscalationAnswer; text?: string }>;
  request(chatId: string, approval: Approval): void;
  resolve(
    chatId: string,
    approvalId: string,
    decision: Decision,
    by: DecidedBy,
    autoMode?: boolean,
  ): void;
  addEscalation(chatId: string, escalation: Escalation): void;
  answerEscalation(escalationId: string, answer: EscalationAnswer, text?: string): void;
  addEgress(request: EgressRequest): void;
  dropEgress(requestId: string): void;
  setSpendPause(pause: SpendPause | null): void;
  pruneChats(keepIds: Iterable<string>): void;
}

const known = new Map<string, { chatId: string; approval: Approval }>();
const knownKey = (chatId: string, approvalId: string) => `${chatId}:${approvalId}`;

/** Current count of pending approval records retained in the internal `known` map. */
export function knownApprovalCount(): number {
  return known.size;
}

/** Clears internal non-reactive caches (used by `resetStores`). */
export function resetApprovalsInternals(): void {
  known.clear();
}

export const useApprovals = create<ApprovalsState>()((set) => ({
  queues: {},
  requestedAt: {},
  settled: {},
  egress: [],
  spendPause: null,
  escalations: [],
  escalationById: {},
  escalationChatById: {},
  escalationAnswers: {},
  request: (chatId, approval) => {
    known.set(knownKey(chatId, approval.id), { chatId, approval });
    set((s) => {
      const queue = s.queues[chatId] ?? [];
      if (queue.some((a) => a.id === approval.id)) return s;
      return {
        queues: { ...s.queues, [chatId]: [...queue, approval] },
        requestedAt: { ...s.requestedAt, [approval.id]: clock() },
      };
    });
  },
  resolve: (chatId, approvalId, decision, by, autoMode) =>
    set((s) => {
      const queue = s.queues[chatId] ?? [];
      const k = knownKey(chatId, approvalId);
      const approval = queue.find((a) => a.id === approvalId) ?? known.get(k)?.approval;
      known.delete(k);
      const settled = approval
        ? {
            ...s.settled,
            [settledKey(chatId, approval.toolCallId)]: {
              decision,
              by,
              reason: approval.reason,
              autoMode: autoMode || undefined,
              approval,
            },
          }
        : s.settled;
      const nextRequestedAt = Object.fromEntries(
        Object.entries(s.requestedAt).filter(([id]) => id !== approvalId),
      );
      return {
        queues: { ...s.queues, [chatId]: queue.filter((a) => a.id !== approvalId) },
        requestedAt: nextRequestedAt,
        settled,
      };
    }),
  addEgress: (request) =>
    set((s) =>
      s.egress.some((e) => e.requestId === request.requestId)
        ? s
        : { egress: [...s.egress, { ...request, at: clock() }] },
    ),
  addEscalation: (chatId, escalation) =>
    set((s) =>
      s.escalations.some((e) => e.escalation.id === escalation.id)
        ? s
        : {
            escalations: [...s.escalations, { chatId, escalation, at: clock() }],
            escalationById: { ...s.escalationById, [escalation.id]: escalation },
            escalationChatById: { ...s.escalationChatById, [escalation.id]: chatId },
          },
    ),
  answerEscalation: (escalationId, answer, text) =>
    set((s) => ({
      escalations: s.escalations.filter((e) => e.escalation.id !== escalationId),
      escalationAnswers: { ...s.escalationAnswers, [escalationId]: { answer, text } },
    })),
  dropEgress: (requestId) =>
    set((s) => ({ egress: s.egress.filter((e) => e.requestId !== requestId) })),
  setSpendPause: (spendPause) => set({ spendPause }),
  pruneChats: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      const removedApprovalIds = new Set<string>();
      for (const [k, entry] of known) {
        if (!keep.has(entry.chatId)) {
          known.delete(k);
          removedApprovalIds.add(entry.approval.id);
        }
      }
      const queues: Record<string, Approval[]> = {};
      for (const [chatId, q] of Object.entries(s.queues)) {
        if (keep.has(chatId)) queues[chatId] = q;
        else for (const a of q) removedApprovalIds.add(a.id);
      }
      const requestedAt: Record<string, number> = {};
      for (const [id, at] of Object.entries(s.requestedAt)) {
        if (!removedApprovalIds.has(id)) requestedAt[id] = at;
      }
      const settled: Record<string, Settled> = {};
      for (const [key, val] of Object.entries(s.settled)) {
        const sep = key.indexOf(":");
        if (sep < 0 || keep.has(key.slice(0, sep))) settled[key] = val;
      }
      const egress = s.egress.filter((e) => keep.has(e.chatId));
      const escalations = s.escalations.filter((e) => keep.has(e.chatId));
      const escalationById: Record<string, Escalation> = {};
      const escalationChatById: Record<string, string> = {};
      for (const [id, esc] of Object.entries(s.escalationById)) {
        const owner = s.escalationChatById[id];
        if (!owner || keep.has(owner)) {
          escalationById[id] = esc;
          if (owner) escalationChatById[id] = owner;
        }
      }
      const escalationAnswers: Record<string, { answer: EscalationAnswer; text?: string }> = {};
      for (const [id, ans] of Object.entries(s.escalationAnswers)) {
        const owner = s.escalationChatById[id];
        if (!owner || keep.has(owner)) escalationAnswers[id] = ans;
      }
      return {
        queues,
        requestedAt,
        settled,
        egress,
        escalations,
        escalationById,
        escalationChatById,
        escalationAnswers,
      };
    }),
}));
