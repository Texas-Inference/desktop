import { useApprovals } from "../stores/approvals";
import { useBanners } from "../stores/banners";
import { clock } from "../stores/clock";
import { useChats } from "../stores/chats";
import { useEvents } from "../stores/events";
import { useProcesses } from "../stores/processes";
import { useProjects } from "../stores/projects";
import { useQuota } from "../stores/quota";
import { useReports } from "../stores/reports";
import { useTerminals } from "../stores/terminals";
import { useUi } from "../stores/ui";
import type { CoreEvent } from "./types.gen";

let promptSeq = 0;

/** The user sent a prompt (the app adds it itself when it calls `send_prompt`). */
export function applyUserPrompt(chatId: string, text: string): void {
  useEvents.getState().addUser(chatId, `user-${++promptSeq}`, text);
}

/** Routes one `CoreEvent` to the stores. */
export function applyEvent(event: CoreEvent): void {
  const events = useEvents.getState();
  const chats = useChats.getState();
  if ("chatId" in event && event.chatId) chats.touch(event.chatId, clock());
  useBanners.getState().fromEvent(event);
  switch (event.type) {
    case "harness_status":
      chats.setHarness(event.state, event.detail);
      break;
    case "chat_updated":
      chats.upsert(event.chat);
      break;
    case "turn_started":
      chats.setRunning(event.chatId, true);
      break;
    case "turn_ended":
      chats.setRunning(event.chatId, false, event.stopReason);
      events.endTurn(event.chatId, event.stopReason);
      break;
    case "assistant_delta":
      events.appendText(event.chatId, "assistant", event.messageId, event.text);
      break;
    case "assistant_message":
      events.finishAssistant(event.chatId, event.messageId, event.text);
      break;
    case "thought_delta":
      events.appendText(event.chatId, "thought", event.messageId, event.text);
      break;
    case "tool_call":
      events.addToolCall(event.chatId, event.call);
      break;
    case "tool_update":
      events.updateTool(event.chatId, event.toolCallId, event);
      break;
    case "approval_requested":
      useApprovals.getState().request(event.chatId, event.approval);
      break;
    case "approval_resolved":
      useApprovals
        .getState()
        .resolve(event.chatId, event.approvalId, event.decision, event.by, event.autoMode);
      break;
    case "tasks_updated":
      events.setTasks(event.chatId, event.tasks);
      if (event.tasks.length > 0 && chats.selectedChatId === event.chatId) {
        useUi.getState().autoOpen(event.chatId, "tasks");
      }
      break;
    case "context_compacted": {
      events.addCompacted(event.chatId, event.before, event.after);
      const size = chats.usage[event.chatId]?.size ?? 0;
      chats.setUsage(event.chatId, { used: event.after, size });
      break;
    }
    case "usage":
      chats.setUsage(event.chatId, { used: event.used, size: event.size });
      break;
    case "files_changed":
      useProjects.getState().applyChanges(event.projectId, event.paths);
      if (event.chatId && event.source === "agent") {
        events.addChanges(event.chatId, event.paths);
        const files = event.paths.some((p) => !p.path.endsWith("/"));
        if (files && chats.selectedChatId === event.chatId) {
          useUi.getState().autoOpen(event.chatId, "changes");
        }
      }
      break;
    case "processes_changed":
      useProcesses.getState().set(event.chatId, event.processes);
      break;
    case "error":
      if (event.code === "harness_failed") {
        chats.setHarness("failed", event.message);
      }
      if (event.chatId) {
        if (event.code !== "history_unreadable") {
          chats.setRunning(event.chatId, false, "interrupted");
        }
        events.addError(event.chatId, event.code, event.message);
      }
      break;
    case "egress_request": {
      const { type: _type, ...request } = event;
      void _type;
      useApprovals.getState().addEgress(request);
      break;
    }
    case "escalation_requested":
      useApprovals.getState().addEscalation(event.chatId, event.escalation);
      break;
    case "escalation_resolved":
      useApprovals.getState().answerEscalation(event.escalationId, event.answer, event.text);
      break;
    case "terminal_output":
      useTerminals.getState().append(event.terminalId, event.data);
      break;
    case "terminal_exited":
      useTerminals.getState().exited(event.terminalId);
      break;
    case "report_ready":
      useReports.getState().upsert(event.report);
      break;
    case "spend_pause":
      useApprovals
        .getState()
        .setSpendPause({ requests: event.requests, window: event.window, at: clock() });
      break;
    case "quota_updated":
      useQuota.getState().setLive({
        billingMode: event.billingMode,
        frontierSlotsActive: event.frontierSlotsActive,
        frontierSlotsMax: event.frontierSlotsMax,
        frontierPausedUntilMs: event.frontierPausedUntilMs,
        localSlotsActive: event.localSlotsActive,
        localSlotsMax: event.localSlotsMax,
        dailyPct: event.dailyPct,
        weeklyPct: event.weeklyPct,
        monthlyPct: event.monthlyPct,
      });
      break;
    case "probation_alert":
      useReports.getState().applyProbationAlert(event.ruleId, event.status, event.reason);
      break;
  }
}
