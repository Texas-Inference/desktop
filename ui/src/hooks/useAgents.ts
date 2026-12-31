import { useMemo } from "react";
import type { Approval, Escalation } from "../core/types.gen";
import { buildAgents, summarizeTeam, type AgentInfo, type TeamSummary } from "../lib/agents";
import { useApprovals } from "../stores/approvals";
import { useChats } from "../stores/chats";
import { EMPTY_LOG, useEvents, type ChatLog } from "../stores/events";

const NONE: Approval[] = [];

export interface Team {
  log: ChatLog;
  agents: AgentInfo[];
  summary: TeamSummary;
  running: boolean;
  /** Pending escalations in this chat. */
  escalations: Escalation[];
}

/** The roster of a chat, from the shared stores (the Agents tab, the Graph view, and Code mode). */
export function useAgents(chatId: string | null): Team {
  const log = useEvents((s) => (chatId ? s.logs[chatId] : undefined)) ?? EMPTY_LOG;
  const pending = useApprovals((s) => (chatId ? s.queues[chatId] : undefined)) ?? NONE;
  const requestedAt = useApprovals((s) => s.requestedAt);
  const settled = useApprovals((s) => s.settled);
  const allEgress = useApprovals((s) => s.egress);
  const allEscalations = useApprovals((s) => s.escalations);
  const running = useChats((s) => (chatId ? (s.running[chatId] ?? false) : false));
  const usage = useChats((s) => (chatId ? s.usage[chatId] : undefined));
  const turnStartedAt = useChats((s) => (chatId ? s.turnStartedAt[chatId] : undefined));
  const lastStop = useChats((s) => (chatId ? s.lastStop[chatId] : undefined));
  return useMemo(() => {
    const egress = allEgress.filter((e) => e.chatId === chatId);
    const escalations: Escalation[] = allEscalations
      .filter((e) => e.chatId === chatId)
      .map((e) => e.escalation);
    const agents = buildAgents(log, {
      chatId,
      pending,
      egress,
      escalations,
      running,
      requestedAt,
      settled,
      usage,
      turnStartedAt,
      lastStop,
    });
    return { log, agents, summary: summarizeTeam(agents, running), running, escalations };
  }, [
    chatId,
    log,
    pending,
    allEgress,
    allEscalations,
    running,
    requestedAt,
    settled,
    usage,
    turnStartedAt,
    lastStop,
  ]);
}
