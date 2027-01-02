import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { CoreError } from "./client";
import type {
  AppInfo,
  AttestationReport,
  ChromeDebugProbeResult,
  CoreClient,
  CoreHandlers,
  FileDiff,
  ImportedSkill,
  InitialState,
  McpServer,
  SkillInfo,
  TranscriptResult,
  VoiceStatus,
} from "./client";
import { applyUserPrompt } from "./dispatch";
import { escalationAnswerText } from "../lib/escalation";
import { useApprovals } from "../stores/approvals";
import type {
  AccountPlanSnapshot,
  AgentSettings,
  AppStatus,
  BoardSnapshot,
  CalibrationSummary,
  ChatHistory,
  ChatMeta,
  ConnectLocalServerResult,
  CoreEvent,
  EgressGrantList,
  Escalation,
  EvalLabState,
  LoopEnqueueResponse,
  MeetingRoomSnapshot,
  MorningDigestResponse,
  OAuthCompleteResult,
  OAuthStartResult,
  ProbationDecideResponse,
  ProbationListResponse,
  Process,
  ProjectMeta,
  Report,
  RuleDraft,
  ShootoutReport,
  UpdateCheck,
} from "./types.gen";

/** Calls a core command and turns a refusal into a `CoreError`. */
export async function strict<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (err: unknown) {
    if (err && typeof err === "object" && "code" in err && "message" in err) {
      const e = err as { code: unknown; message: unknown };
      throw new CoreError(String(e.code), String(e.message));
    }
    throw new CoreError("unknown", String(err));
  }
}

/**
 * Calls a core command. A failed command resolves to `fallback`, so the
 * shell still renders (and the smoke launch still sees all three regions).
 */
async function call<T>(command: string, args: Record<string, unknown>, fallback: T): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (err: unknown) {
    console.warn(`core command ${command} failed`, err);
    return fallback;
  }
}

/** A command with no result, refusals thrown as `CoreError`. */
async function act(command: string, args: Record<string, unknown> = {}): Promise<void> {
  await strict<unknown>(command, args);
}

/** A command with no result. */
async function run(command: string, args: Record<string, unknown>): Promise<void> {
  await call<null>(command, args, null);
}

export interface ReplayOptions {
  /** Stops replay before or after awaiting `load` (e.g. StrictMode unmount). */
  shouldAbort?: () => boolean;
  /** Returns true when a user message was already delivered live during startup. */
  skipUserPrompt?: (text: string) => boolean;
}

/**
 * Replays a chat's stored history (every device merged, spec 6.10) through
 * the same handlers as live events, so a restored chat looks like a live one.
 */
export async function replayHistory(
  chatId: string,
  handlers: CoreHandlers,
  load: (chatId: string) => Promise<ChatHistory | null>,
  options?: ReplayOptions | (() => boolean),
): Promise<number> {
  const shouldAbort = typeof options === "function" ? options : options?.shouldAbort;
  const skipUserPrompt = typeof options === "function" ? undefined : options?.skipUserPrompt;
  if (shouldAbort?.()) return 0;
  const history = await load(chatId);
  if (shouldAbort?.() || !history) return 0;
  for (const entry of history.entries) {
    if (shouldAbort?.()) return 0;
    if (entry.kind === "user") {
      if (!skipUserPrompt?.(entry.text)) {
        handlers.userPrompt(chatId, entry.text);
      }
    } else {
      handlers.event(entry.event);
    }
  }
  return history.unreadable;
}

interface ActiveSubscription {
  handlers: CoreHandlers;
  isCancelled: () => boolean;
  ready: boolean;
  inFlight: Set<string>;
}

function eventChatId(event: CoreEvent): string | null {
  return "chatId" in event && typeof event.chatId === "string" ? event.chatId : null;
}

/** Bounded cap on live user prompts tracked before a chat's history finishes loading. */
const MAX_LIVE_PROMPTS = 64;

export function tauriClient(): CoreClient {
  const loadedChats = new Set<string>();
  const pendingChats = new Set<string>();
  const liveBuffers = new Map<string, CoreEvent[]>();
  const escalations = new Map<string, Escalation>();
  const livePrompts = new Map<string, string[]>();
  let activeSub: ActiveSubscription | null = null;
  const loadHistory = (chatId: string) => call<ChatHistory | null>("load_chat", { chatId }, null);

  const trackEvent = (event: CoreEvent) => {
    if (event.type === "escalation_requested") {
      escalations.set(event.escalation.id, event.escalation);
    }
  };

  const wrapHandlers = (handlers: CoreHandlers): CoreHandlers => ({
    event: (event) => {
      trackEvent(event);
      handlers.event(event);
    },
    userPrompt: (chatId, text) => handlers.userPrompt(chatId, text),
  });

  const deliverUserPrompt = (chatId: string, text: string) => {
    // Only track pre-load prompts while the chat is not yet loaded; never accumulate once loaded.
    if (!loadedChats.has(chatId)) {
      const list = livePrompts.get(chatId) ?? [];
      list.push(text);
      if (list.length > MAX_LIVE_PROMPTS) list.splice(0, list.length - MAX_LIVE_PROMPTS);
      livePrompts.set(chatId, list);
    }
    if (activeSub) activeSub.handlers.userPrompt(chatId, text);
    else applyUserPrompt(chatId, text);
  };

  const loadChatForSub = async (chatId: string, sub: ActiveSubscription): Promise<number> => {
    if (sub.isCancelled() || loadedChats.has(chatId) || sub.inFlight.has(chatId)) return 0;
    sub.inFlight.add(chatId);
    const buffer: CoreEvent[] = [];
    liveBuffers.set(chatId, buffer);
    let completed = false;
    try {
      const history = await loadHistory(chatId);
      if (sub.isCancelled() || loadedChats.has(chatId)) return 0;
      if (!history) return 0;

      // Track events already present in persisted history so buffered live events never duplicate.
      const seenEvents = new Set<string>();
      const finishedMessages = new Set<string>();
      for (const entry of history.entries) {
        if (entry.kind !== "event") continue;
        seenEvents.add(JSON.stringify(entry.event));
        if (entry.event.type === "assistant_message") {
          finishedMessages.add(entry.event.messageId);
        }
      }

      // Snapshot pre-load live prompts so a cancelled replay never mutates livePrompts mid-flight.
      const pendingLive = [...(livePrompts.get(chatId) ?? [])];
      const skipUserPrompt = (text: string): boolean => {
        const idx = pendingLive.indexOf(text);
        if (idx < 0) return false;
        pendingLive.splice(idx, 1);
        return true;
      };

      const unreadable = await replayHistory(chatId, sub.handlers, () => Promise.resolve(history), {
        shouldAbort: sub.isCancelled,
        skipUserPrompt,
      });
      if (sub.isCancelled()) return 0;

      if (unreadable > 0) {
        sub.handlers.event({
          type: "error",
          chatId,
          code: "history_unreadable",
          message: `${unreadable} ${unreadable === 1 ? "line" : "lines"} of history could not be read.`,
        });
      }

      loadedChats.add(chatId);
      pendingChats.delete(chatId);
      livePrompts.delete(chatId);
      completed = true;
      if (liveBuffers.get(chatId) === buffer) liveBuffers.delete(chatId);

      // Drain any live events that arrived while load_chat was in flight, skipping duplicates.
      for (const ev of buffer) {
        if (sub.isCancelled()) return unreadable;
        if (ev.type === "assistant_delta" && finishedMessages.has(ev.messageId)) continue;
        if (seenEvents.has(JSON.stringify(ev))) continue;
        sub.handlers.event(ev);
      }
      return unreadable;
    } finally {
      sub.inFlight.delete(chatId);
      if (!completed) {
        if (liveBuffers.get(chatId) === buffer) liveBuffers.delete(chatId);
        if (sub.isCancelled()) {
          // Preserve pending load across StrictMode unmount/remount.
          if (!loadedChats.has(chatId)) pendingChats.add(chatId);
        } else {
          // load_chat failed (returned null): never poison loadedChats, and deliver buffered live events.
          for (const ev of buffer) {
            if (!sub.isCancelled()) sub.handlers.event(ev);
          }
        }
      }
    }
  };

  return {
    kind: "tauri",
    async initialState(): Promise<InitialState> {
      const projects = await call<ProjectMeta[]>("list_projects", {}, []);
      const lists = await Promise.all(
        projects.map((p) => call<ChatMeta[]>("list_chats", { projectId: p.id }, [])),
      );
      const chats = lists.flat();
      return { projects, chats, activeChatId: null };
    },
    subscribe(handlers) {
      let off: (() => void) | null = null;
      let cancelled = false;
      const wrapped = wrapHandlers(handlers);
      const sub: ActiveSubscription = {
        handlers: wrapped,
        isCancelled: () => cancelled,
        ready: false,
        inFlight: new Set<string>(),
      };
      activeSub = sub;
      listen<CoreEvent>("core://event", (msg) => {
        if (cancelled) return;
        const ev = msg.payload;
        const cid = eventChatId(ev);
        if (cid && liveBuffers.has(cid)) {
          liveBuffers.get(cid)?.push(ev);
          return;
        }
        wrapped.event(ev);
      })
        .then(async (unlisten) => {
          if (cancelled) {
            unlisten();
            return;
          }
          off = unlisten;
          sub.ready = true;
          const queued = [...pendingChats];
          for (const chatId of queued) {
            if (cancelled) return;
            await loadChatForSub(chatId, sub);
            if (cancelled) return;
          }
        })
        .catch((err: unknown) => console.warn("cannot listen to core://event", err));
      return () => {
        cancelled = true;
        if (activeSub === sub) activeSub = null;
        off?.();
      };
    },
    async loadChat(chatId: string): Promise<number> {
      if (loadedChats.has(chatId)) return 0;
      pendingChats.add(chatId);
      const sub = activeSub;
      if (!sub || !sub.ready) return 0;
      return loadChatForSub(chatId, sub);
    },
    listTree: (projectId) => call<string[]>("list_tree", { projectId }, []),
    listChats: (projectId) => call<ChatMeta[]>("list_chats", { projectId }, []),
    readFile: (projectId, path) => call<string | null>("read_file", { projectId, path }, null),
    fileDiff: (projectId, path) => call<FileDiff | null>("file_diff", { projectId, path }, null),
    async sendPrompt(chatId, text) {
      await strict("send_prompt", { chatId, text });
      deliverUserPrompt(chatId, text);
    },
    cancelTurn: (chatId) => run("cancel_turn", { chatId }),
    compactChat: (chatId) => act("compact_chat", { chatId }),
    renameChat: (chatId, title) => act("rename_chat", { chatId, title }),
    deleteChat: async (chatId) => {
      await act("delete_chat", { chatId });
      loadedChats.delete(chatId);
      pendingChats.delete(chatId);
      liveBuffers.delete(chatId);
      livePrompts.delete(chatId);
    },
    answerEgress: (requestId, answer) => act("answer_egress", { requestId, answer }),
    answerSpendPause: (resume) => run("answer_spend_pause", { resume }),
    answerApproval: (chatId, approvalId, optionId) =>
      act("answer_approval", { chatId, approvalId, optionId }),
    async answerEscalation(chatId, escalationId, kind, text) {
      const escalation =
        escalations.get(escalationId) ?? useApprovals.getState().escalationById[escalationId];
      await strict("answer_escalation", { chatId, escalationId, kind, text: text ?? null });
      escalations.delete(escalationId);
      const message = escalation
        ? escalationAnswerText(escalation, kind, text)
        : kind === "reply" && (text ?? "").trim()
          ? `Answer to escalation ${escalationId}: ${(text ?? "").trim()}`
          : kind === "approve"
            ? `Answer to escalation ${escalationId}: Approved.`
            : `Answer to escalation ${escalationId}: Stop the task.`;
      deliverUserPrompt(chatId, message);
    },
    setAutoMode: (chatId, on) => run("set_auto_mode", { chatId, on }),
    setProjectAutoMode: (projectId, on) => run("set_project_auto_mode", { projectId, on }),
    openTerminal: (projectId, relPath) => run("open_terminal", { projectId, relPath }),
    terminalOpen: (projectId, cwd) => call<string>("terminal_open", { projectId, cwd }, ""),
    terminalWrite: (terminalId, data) => run("terminal_write", { terminalId, data }),
    terminalResize: (terminalId, cols, rows) => run("terminal_resize", { terminalId, cols, rows }),
    terminalClose: (terminalId) => run("terminal_close", { terminalId }),
    listReports: () => call<Report[]>("list_reports", {}, []),
    generateReport: (scope, period) => act("generate_report", { scope, period }),
    restoreFile: (projectId, path) => run("restore_file", { projectId, path }),
    openWithDefaultApp: (projectId, path) => act("open_with_default_app", { projectId, path }),
    openInObsidian: (projectId, path) => act("open_in_obsidian", { projectId, path }),
    revealInOs: (projectId, path) => act("reveal_in_os", { projectId, path }),
    openLink: (url) => run("open_link", { url }),
    appStatus: () => strict<AppStatus>("app_status"),
    createChat: async (projectId) => {
      const chat = await strict<ChatMeta>("create_chat", { projectId });
      loadedChats.add(chat.id);
      livePrompts.delete(chat.id);
      return chat;
    },
    setApiKey: async (key) => {
      await strict("set_api_key", { key });
    },
    connectLocalServer: (baseUrl, apiKey) =>
      strict<ConnectLocalServerResult>("connect_local_server", {
        baseUrl,
        apiKey: apiKey ?? null,
      }),
    oauthStart: () => strict<OAuthStartResult>("oauth_start"),
    oauthComplete: (sessionId) => strict<OAuthCompleteResult>("oauth_complete", { sessionId }),
    oauthCancel: (sessionId) => act("oauth_cancel", { sessionId }),
    getAccountPlan: () => strict<AccountPlanSnapshot>("get_account_plan"),
    clearApiKey: () => act("clear_api_key"),
    pickFolder: () => strict<string | null>("pick_folder"),
    createProject: (parent, name) => strict<ProjectMeta>("create_project", { parent, name }),
    openProject: (folder) => strict<ProjectMeta>("open_project", { folder }),
    locateProject: (projectId, folder) =>
      strict<ProjectMeta>("locate_project", { projectId, folder }),
    listModels: async () => {
      const list = await strict<{ data?: Array<{ id?: unknown }> }>("list_models");
      return (list.data ?? []).map((m) => String(m.id ?? "")).filter((id) => id.length > 0);
    },
    setModel: (model) => act("set_model", { model }),
    getSettings: () => strict<AgentSettings>("get_settings"),
    setAgentSettings: (autoModeDefault, subagentMaxTurns, notifications) =>
      strict<AgentSettings>("set_agent_settings", {
        autoModeDefault,
        subagentMaxTurns,
        notifications,
      }),
    setWindowsCommands: (on) => act("set_windows_commands", { on }),
    listSkills: (projectId) => strict<SkillInfo[]>("list_skills", { projectId }),
    importSkill: () => strict<ImportedSkill | null>("import_skill"),
    removeSkill: (name) => act("remove_skill", { name }),
    mcpList: (projectId) => strict<McpServer[]>("mcp_list", { projectId }),
    mcpAdd: (projectId, name, command, args, env) =>
      strict<McpServer>("mcp_add", { projectId, name, command, args, env }),
    mcpRemove: (projectId, name) => act("mcp_remove", { projectId, name }),
    probeChromeDebugPort: (port = 9222) =>
      strict<ChromeDebugProbeResult>("probe_chrome_debug_port", { port }),
    verifyAttestation: () => strict<AttestationReport>("verify_attestation"),
    egressGrants: (projectId) => strict<EgressGrantList>("egress_grants", { projectId }),
    revokeEgressGrant: async (projectId, host) => {
      await strict("revoke_egress_grant", { projectId, host });
    },
    exportDiagnostics: () => strict<string | null>("export_diagnostics"),
    setLogLevel: (level) => act("set_log_level", { level }),
    checkUpdates: () => strict<UpdateCheck>("check_updates"),
    installUpdate: () => act("install_update"),
    appInfo: async () => {
      const info = await strict<AppInfo>("app_info");
      try {
        const version = await getVersion();
        if (version && version.trim()) return { ...info, version: version.trim() };
      } catch {
        // Fallback to Rust CARGO_PKG_VERSION when Tauri app API is unavailable.
      }
      return info;
    },
    listProcesses: (chatId) => call<Process[]>("list_processes", { chatId }, []),
    stopProcess: async (chatId, pid) => {
      await strict("stop_process", { chatId, pid });
    },
    draftRule: (lessonId) => strict<RuleDraft>("draft_rule", { lessonId }),
    applyRule: (lessonId) => strict<RuleDraft>("apply_rule", { lessonId }),
    voiceStatus: () =>
      call<VoiceStatus>(
        "voice_status",
        {},
        {
          localAvailable: false,
          engine: null,
          modelConfigured: false,
        },
      ),
    transcribeAudio: (wavBase64, language) =>
      strict<TranscriptResult>("transcribe_audio", {
        wavBase64,
        language: language ?? null,
      }),
    boardGetSnapshot: (root) => strict<BoardSnapshot>("board_get_snapshot", { root }),
    boardRecordDecision: (root, cardId, choice, note) =>
      strict<BoardSnapshot>("board_record_decision", { root, cardId, choice, note }),
    boardCallMeeting: (root, topic, participants, agenda) =>
      strict<MeetingRoomSnapshot>("board_call_meeting", { root, topic, participants, agenda }),
    probationList: () => strict<ProbationListResponse>("probation_list"),
    probationDecide: (ruleId, decision, expectedOld) =>
      strict<ProbationDecideResponse>("probation_decide", {
        ruleId,
        decision,
        expectedOld: expectedOld ?? null,
      }),
    morningDigestGet: (date) =>
      strict<MorningDigestResponse>("morning_digest_get", { date: date ?? null }),
    loopEnqueue: (projectId, title, prompt, startStage, source, priority) =>
      strict<LoopEnqueueResponse>("loop_enqueue", {
        projectId,
        title,
        prompt,
        startStage,
        source,
        priority: priority ?? 0,
      }),
    evalLabGetState: () => strict<EvalLabState>("eval_lab_get_state"),
    evalLabRunShootout: (gymUrl, modelUrl, modelName, split, dryRun) =>
      strict<ShootoutReport>("eval_lab_run_shootout", {
        gymUrl,
        modelUrl,
        modelName,
        split,
        dryRun,
      }),
    evalLabRecordGrade: (runId, taskId, humanPass, judgePass, critique) =>
      strict<CalibrationSummary>("eval_lab_record_grade", {
        runId,
        taskId,
        humanPass,
        judgePass,
        critique,
      }),
  };
}
