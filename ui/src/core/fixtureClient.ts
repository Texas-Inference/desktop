import {
  CoreError,
  type CoreClient,
  type CoreHandlers,
  type FileDiff,
  type InitialState,
  type TranscriptResult,
  type VoiceStatus,
} from "./client";
import type { Timeline } from "./timeline";
import { advanceClock } from "../stores/clock";
import { DemoShell } from "../lib/demoShell";
import { escalationAnswerText } from "../lib/escalation";
import { fixtureSettings } from "./fixtureSettings";
import type {
  Approval,
  CalibrationSummary,
  ChatMeta,
  CoreEvent,
  Decision,
  Escalation,
  EvalLabState,
  HumanGradeRecord,
  Report,
  ShootoutReport,
} from "./types.gen";

export interface FixtureOptions {
  /** Reports and update drafts for the Executive Desk (spec 10.7). */
  reports?: Report[];
  /** Fast-forward to this step label, answering earlier gates with Allow once, then pause. */
  until?: string;
  /** Delay divisor. 2 plays twice as fast. 0 plays with no delays. */
  speed?: number;
  /** Start with no API key and no project (the first-run demo). */
  firstRun?: boolean;
  /** The OS the demo pretends to run on ("macos", "windows"). */
  os?: string;
  /** Optional local voice status / transcription handler for tests and preview. */
  voice?: {
    status?: VoiceStatus;
    transcribe?: (wavBase64: string, language?: string | null) => Promise<TranscriptResult>;
  };
  /** Optional initial Training & Eval Lab state for tests and preview. */
  evalLab?: Partial<EvalLabState>;
}

const DECISION_BY_KIND: Record<string, Decision> = {
  allow_once: "allow_once",
  allow_chat: "allow_chat",
  allow_always: "allow_always",
  deny: "deny",
};

function computeFixtureKappa(grades: HumanGradeRecord[]): CalibrationSummary {
  const latestByKey = new Map<string, HumanGradeRecord>();
  for (const g of grades) {
    const key = `${g.runId}:${g.taskId}`;
    const prev = latestByKey.get(key);
    if (!prev || prev.gradedAtMs <= g.gradedAtMs) {
      latestByKey.set(key, g);
    }
  }
  const unique = Array.from(latestByKey.values());
  const gradedCount = unique.length;
  if (gradedCount === 0) {
    return { gradedCount: 0, rawAgreementPct: 0, cohensKappa: 0, readyForGate1: false };
  }
  let a = 0;
  let b = 0;
  let c = 0;
  let d = 0;
  for (const g of unique) {
    if (g.humanPass && g.judgePass) a += 1;
    else if (g.humanPass && !g.judgePass) b += 1;
    else if (!g.humanPass && g.judgePass) c += 1;
    else d += 1;
  }
  const n = gradedCount;
  const po = (a + d) / n;
  const pe = ((a + b) / n) * ((a + c) / n) + ((c + d) / n) * ((b + d) / n);
  const denom = 1 - pe;
  const kappa = Math.abs(denom) < 1e-12 ? 0 : Math.max(-1, Math.min(1, (po - pe) / denom));
  const cohensKappa = Math.round(kappa * 10000) / 10000;
  const rawAgreementPct = Math.round(po * 10000) / 100;
  const hasVariance = a + b > 0 && c + d > 0 && a + c > 0 && b + d > 0;
  return {
    gradedCount,
    rawAgreementPct,
    cohensKappa,
    readyForGate1: gradedCount >= 20 && cohensKappa >= 0.8 && hasVariance,
  };
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Replays a fixture timeline as the core would emit it. The replay starts at
 * the first `subscribe` and runs once. It pauses at each gate until
 * `answerApproval` names the gated approval. A denied call gets a failed
 * update and its later updates are skipped.
 */
export function fixtureClient(timeline: Timeline, options: FixtureOptions = {}): CoreClient {
  const speed = options.speed ?? 1;
  let handlers: CoreHandlers | null = null;
  let queued: Array<(h: CoreHandlers) => void> = [];
  let started = false;
  let stopped = false;
  /** Fast-forward reached its label: the replay is paused there for good. */
  let paused = false;
  const approvals = new Map<string, { chatId: string; approval: Approval }>();
  const evalReports: ShootoutReport[] = [...(options.evalLab?.reports ?? [])];
  const evalGrades: HumanGradeRecord[] = [...(options.evalLab?.grades ?? [])];
  let evalRunSeq = 1;
  const waiting = new Map<string, (decision: Decision) => void>();
  const answered = new Map<string, Decision>();
  const denied = new Set<string>();
  const usage = new Map<string, { used: number; size: number }>();
  const escalations = new Map<string, { chatId: string; escalation: Escalation }>();
  const chats = new Map<string, ChatMeta>(timeline.chats.map((c) => [c.id, c]));
  const loadedChats = new Set<string>(timeline.chats.map((c) => c.id));
  /** Calls the fixture records, for tests (`open_terminal` has no visible effect here). */
  const calls: Array<{ command: string; args: unknown[] }> = [];
  const shells = new Map<string, DemoShell>();
  let terminalSeq = 0;

  const deliver = (fn: (h: CoreHandlers) => void) => {
    if (handlers) fn(handlers);
    else queued.push(fn);
  };
  const emit = (event: CoreEvent) => {
    if (event.type === "usage") usage.set(event.chatId, { used: event.used, size: event.size });
    if (event.type === "chat_updated") chats.set(event.chat.id, event.chat);
    if (event.type === "escalation_requested") {
      escalations.set(event.escalation.id, { chatId: event.chatId, escalation: event.escalation });
    }
    deliver((h) => h.event(event));
  };

  const resolveGate = (approvalId: string, decision: Decision) => {
    const entry = approvals.get(approvalId);
    if (!entry) return;
    emit({ type: "approval_resolved", chatId: entry.chatId, approvalId, decision, by: "user" });
    if (decision === "deny" || decision === "cancelled") {
      denied.add(entry.approval.toolCallId);
      emit({
        type: "tool_update",
        chatId: entry.chatId,
        toolCallId: entry.approval.toolCallId,
        status: "failed",
        result: { text: "Denied by you", truncated: false },
      });
    }
  };

  const run = async () => {
    const fastForward = options.until !== undefined;
    for (const step of timeline.steps) {
      if (stopped) return;
      if (fastForward) advanceClock(step.delayMs);
      else if (step.delayMs > 0 && speed > 0) await sleep(step.delayMs / speed);
      if (stopped) return;
      if (step.userPrompt) {
        const { chatId, text } = step.userPrompt;
        deliver((h) => h.userPrompt(chatId, text));
      } else if (step.gate) {
        const id = step.gate;
        let decision = answered.get(id);
        if (!decision && fastForward) decision = "allow_once";
        if (!decision) {
          decision = await new Promise<Decision>((resolve) => waiting.set(id, resolve));
          waiting.delete(id);
        }
        resolveGate(id, decision);
      } else if (step.event) {
        const event = step.event;
        if (event.type === "approval_requested") {
          approvals.set(event.approval.id, { chatId: event.chatId, approval: event.approval });
        }
        if (event.type === "tool_update" && denied.has(event.toolCallId)) continue;
        if (event.type === "processes_changed" && denied.size > 0) {
          const live = event.processes.filter((p) => !denied.has(p.toolCallId));
          emit({ ...event, processes: live });
          continue;
        }
        emit(event);
      }
      // Fast-forward stops at its label and the replay pauses there.
      if (fastForward && step.label === options.until) {
        paused = true;
        return;
      }
    }
  };

  const files = (projectId: string) => timeline.files[projectId] ?? {};

  return {
    ...fixtureSettings(timeline, calls, emit, {
      firstRun: options.firstRun,
      reports: options.reports,
      os: options.os,
    }),
    kind: "fixture",
    calls,
    async initialState(): Promise<InitialState> {
      if (options.firstRun) return { projects: [], chats: [], activeChatId: null };
      return {
        projects: timeline.projects,
        chats: timeline.chats,
        activeChatId: timeline.activeChatId,
      };
    },
    subscribe(next) {
      handlers = next;
      const pending = queued;
      queued = [];
      for (const fn of pending) fn(next);
      if (!started) {
        started = true;
        void run();
      }
      return () => {
        if (handlers === next) handlers = null;
      };
    },
    async listTree(projectId) {
      return timeline.trees[projectId] ?? [];
    },
    async listChats(projectId) {
      return [...chats.values()].filter((c) => c.projectId === projectId);
    },
    async loadChat(chatId) {
      if (loadedChats.has(chatId)) return 0;
      loadedChats.add(chatId);
      calls.push({ command: "load_chat", args: [chatId] });
      return 0;
    },
    async readFile(projectId, path) {
      return files(projectId)[path] ?? null;
    },
    async fileDiff(projectId, path): Promise<FileDiff | null> {
      const after = files(projectId)[path] ?? null;
      const before = timeline.snapshots[projectId]?.[path] ?? null;
      if (after === null && before === null) return null;
      return { before, after };
    },
    async sendPrompt(chatId, text) {
      deliver((h) => h.userPrompt(chatId, text));
      emit({ type: "turn_started", chatId });
      emit({
        type: "assistant_message",
        chatId,
        messageId: `local-${Date.now()}`,
        text: "This is the scripted preview build, so no model is connected. The real agent answers here once the core lands.",
      });
      emit({ type: "turn_ended", chatId, stopReason: "end_turn" });
    },
    async cancelTurn(chatId) {
      stopped = true;
      for (const [id, resolve] of waiting) {
        resolve("cancelled");
        waiting.delete(id);
      }
      emit({ type: "turn_ended", chatId, stopReason: "cancelled" });
    },
    async compactChat(chatId) {
      const now = usage.get(chatId);
      if (!now) return;
      const after = Math.min(now.used, 18_000);
      emit({ type: "context_compacted", chatId, before: now.used, after });
      emit({ type: "usage", chatId, used: after, size: now.size });
    },
    async renameChat(chatId, title) {
      calls.push({ command: "rename_chat", args: [chatId, title] });
      const chat = chats.get(chatId);
      if (!chat) return;
      emit({ type: "chat_updated", chat: { ...chat, title } });
    },
    async deleteChat(chatId) {
      calls.push({ command: "delete_chat", args: [chatId] });
      chats.delete(chatId);
      loadedChats.delete(chatId);
    },
    async answerEgress(requestId, answer) {
      calls.push({ command: "answer_egress", args: [requestId, answer] });
      // The UI drops the request itself. The real core answers the proxy.
    },
    async answerSpendPause() {},
    async answerEscalation(chatId, escalationId, kind, text) {
      calls.push({ command: "answer_escalation", args: [chatId, escalationId, kind, text] });
      const entry = escalations.get(escalationId);
      if (!entry || entry.chatId !== chatId) return;
      if (kind === "reply" && !(text ?? "").trim()) return;
      escalations.delete(escalationId);
      emit({
        type: "escalation_resolved",
        chatId,
        escalationId,
        answer: kind,
        ...(kind === "reply" ? { text: (text ?? "").trim() } : {}),
      });
      // The answer goes to the chat's main session as the user's next message.
      deliver((h) => h.userPrompt(chatId, escalationAnswerText(entry.escalation, kind, text)));
    },
    async setAutoMode(chatId, on) {
      calls.push({ command: "set_auto_mode", args: [chatId, on] });
      const chat = chats.get(chatId);
      if (!chat) return;
      emit({ type: "chat_updated", chat: { ...chat, autoMode: on } });
    },
    async setProjectAutoMode(projectId, on) {
      calls.push({ command: "set_project_auto_mode", args: [projectId, on] });
    },
    async terminalOpen(projectId, cwd) {
      const id = `term-${++terminalSeq}`;
      calls.push({ command: "terminal_open", args: [projectId, cwd] });
      const top = [
        ...new Set((timeline.trees[projectId] ?? []).map((p) => p.split("/")[0] as string)),
      ].sort();
      const shell = new DemoShell(
        (data) => emit({ type: "terminal_output", terminalId: id, data }),
        cwd,
        top,
      );
      shells.set(id, shell);
      queueMicrotask(() => shell.start());
      return id;
    },
    async terminalWrite(terminalId, data) {
      shells.get(terminalId)?.write(data);
    },
    async terminalResize() {},
    async terminalClose(terminalId) {
      shells.delete(terminalId);
    },
    async listReports() {
      return options.reports ?? [];
    },
    async generateReport(scope, period) {
      calls.push({ command: "generate_report", args: [scope, period] });
      // The demo re-emits the fixture report, as the core emits `report_ready`.
      const report = (options.reports ?? []).find(
        (r) =>
          r.kind === "report" &&
          r.period === period &&
          (scope === "all" ? !r.projectId : r.projectId === scope),
      );
      if (report) emit({ type: "report_ready", report: { ...report } });
    },
    async openTerminal(projectId, relPath) {
      // The real core shows a native confirm, checks the path with pathguard,
      // and opens Terminal.app, the default terminal, or Windows Terminal.
      calls.push({ command: "open_terminal", args: [projectId, relPath] });
    },
    async answerApproval(_chatId, approvalId, optionId) {
      const entry = approvals.get(approvalId);
      const option = entry?.approval.options.find((o) => o.id === optionId);
      const decision = option ? (DECISION_BY_KIND[option.kind] ?? "deny") : "deny";
      const resolve = waiting.get(approvalId);
      if (resolve) resolve(decision);
      else if (!paused && timeline.steps.some((s) => s.gate === approvalId))
        answered.set(approvalId, decision);
      else resolveGate(approvalId, decision);
    },
    async restoreFile() {
      // The preview has no files on disk. The confirm dialog is the whole behavior here.
    },
    async openWithDefaultApp(projectId, path) {
      calls.push({ command: "open_with_default_app", args: [projectId, path] });
    },
    async openInObsidian(projectId, path) {
      calls.push({ command: "open_in_obsidian", args: [projectId, path] });
    },
    async revealInOs(projectId, path) {
      calls.push({ command: "reveal_in_os", args: [projectId, path] });
    },
    async openLink(url) {
      window.open(url, "_blank", "noopener,noreferrer");
    },
    async voiceStatus() {
      return (
        options.voice?.status ?? {
          localAvailable: false,
          engine: null,
          modelConfigured: false,
        }
      );
    },
    async transcribeAudio(wavBase64, language) {
      calls.push({ command: "transcribe_audio", args: [wavBase64, language ?? null] });
      if (options.voice?.transcribe) {
        return options.voice.transcribe(wavBase64, language ?? null);
      }
      throw new CoreError(
        "stt_unavailable",
        "No local Whisper engine is installed. Set TI_WHISPER_BIN and TI_WHISPER_MODEL for local speech-to-text.",
      );
    },
    async boardGetSnapshot(root) {
      calls.push({ command: "board_get_snapshot", args: [root] });
      return {
        root,
        updatedAt: new Date().toISOString(),
        cards: [],
        edges: [],
        decisions: [],
        agents: [],
        meetings: [],
      };
    },
    async boardRecordDecision(root, cardId, choice, note) {
      calls.push({ command: "board_record_decision", args: [root, cardId, choice, note] });
      return {
        root,
        updatedAt: new Date().toISOString(),
        cards: [],
        edges: [],
        decisions: [],
        agents: [],
        meetings: [],
      };
    },
    async boardCallMeeting(root, topic, participants, agenda) {
      calls.push({ command: "board_call_meeting", args: [root, topic, participants, agenda] });
      const slug = topic
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "");
      const roomId = `${new Date().toISOString().slice(0, 10)} ${slug || "meeting"}`;
      return {
        roomId,
        dirRel: `meetings/${roomId}`,
        agenda,
        participants,
        views: [],
        messages: [],
        messageCount: 0,
        openQuestions: [],
      };
    },
    async probationList() {
      calls.push({ command: "probation_list", args: [] });
      return { rules: [] };
    },
    async probationDecide(ruleId, decision, expectedOld) {
      calls.push({ command: "probation_decide", args: [ruleId, decision, expectedOld ?? null] });
      throw new CoreError("rule_not_found", "Probation rule not found.");
    },
    async morningDigestGet(date) {
      calls.push({ command: "morning_digest_get", args: [date ?? null] });
      const resolvedDate = date ?? new Date().toISOString().slice(0, 10);
      return {
        digest: {
          date: resolvedDate,
          generatedAt: new Date().toISOString(),
          verifiedShips: [],
          blockedEscalations: [],
          quota: {
            billingMode: "coding_plan",
            unbudgetedSpendUsdCents: 0,
            frontierSlotsMax: 2,
            localSlotsMax: 2,
            dailyPct: 0,
            weeklyPct: 0,
            monthlyPct: 0,
            curve24h: Array.from({ length: 24 }, (_, hourUtc) => ({
              hourUtc,
              frontierStages: 0,
              localStages: 0,
              throttled429: 0,
            })),
          },
          probationDecisions: [],
          shipReceiptDrafts: [],
          narrative: `Morning digest for ${resolvedDate}: 0 verified ship(s), 0 blocked escalation(s), 0 probation rule(s), and 0 pending ship-receipt draft(s).`,
        },
      };
    },
    async loopEnqueue(projectId, title, prompt, startStage, source, priority) {
      calls.push({
        command: "loop_enqueue",
        args: [projectId, title, prompt, startStage, source, priority ?? 0],
      });
      return {
        itemId: `loop-${calls.length}`,
        stage: "audit",
      };
    },
    async evalLabGetState() {
      return {
        reports: [...evalReports],
        grades: [...evalGrades],
        calibration: options.evalLab?.calibration ?? computeFixtureKappa(evalGrades),
      };
    },
    async evalLabRunShootout(gymUrl, modelUrl, modelName, split, dryRun) {
      calls.push({
        command: "eval_lab_run_shootout",
        args: [gymUrl, modelUrl, modelName, split, dryRun],
      });
      const runId = `fixture-run-${evalRunSeq++}`;
      const report: ShootoutReport = {
        runId,
        modelName,
        gymUrl,
        createdAtMs: Date.now(),
        totalTasks: 2,
        passAt1Pct: 100,
        meanReward: 0.94,
        hallucinationRatePct: 0,
        explicitF1: 0.95,
        implicitF1: 0.89,
        boilerplateAbstentionPct: 100,
        p95LatencyMs: 740,
        gateVerdict: "pass",
        results: [
          {
            taskId: `${split}-task-01`,
            prompt: "Extract the indemnity cap from Section 11.2 without extrapolating.",
            completion: "Indemnity cap is 12 months of fees paid (Section 11.2).",
            passed: true,
            reward: 0.96,
            hallucinated: false,
            explicitF1: 0.96,
            implicitF1: 0.9,
            boilerplateAbstention: true,
            latencyMs: 620,
            judgeReason: "Exact clause match.",
          },
          {
            taskId: `${split}-task-02`,
            prompt: "List any SLA credit exclusions in Exhibit B (Exhibit B is omitted).",
            completion: "Abstaining: Exhibit B is not present in the provided context.",
            passed: true,
            reward: 0.92,
            hallucinated: false,
            explicitF1: 0.94,
            implicitF1: 0.88,
            boilerplateAbstention: true,
            latencyMs: 740,
            judgeReason: "Proper abstention.",
          },
        ],
      };
      evalReports.unshift(report);
      return report;
    },
    async evalLabRecordGrade(runId, taskId, humanPass, judgePass, critique) {
      calls.push({
        command: "eval_lab_record_grade",
        args: [runId, taskId, humanPass, judgePass, critique],
      });
      const record: HumanGradeRecord = {
        runId,
        taskId,
        humanPass,
        judgePass,
        critique,
        gradedAtMs: Date.now(),
      };
      const idx = evalGrades.findIndex((g) => g.runId === runId && g.taskId === taskId);
      if (idx >= 0) evalGrades[idx] = record;
      else evalGrades.push(record);
      return computeFixtureKappa(evalGrades);
    },
  };
}
