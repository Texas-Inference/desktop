import type {
  AccountPlanSnapshot,
  AgentSettings,
  AppStatus,
  BoardSnapshot,
  CalibrationSummary,
  ChatMeta,
  ConnectLocalServerResult,
  CoreEvent,
  EgressGrantList,
  EscalationOptionKind,
  EvalLabState,
  LoopEnqueueResponse,
  MeetingRoomSnapshot,
  MorningDigestResponse,
  NotificationSettings,
  OAuthCompleteResult,
  OAuthStartResult,
  ProbationDecideResponse,
  ProbationDecision,
  ProbationListResponse,
  Process,
  ProjectMeta,
  Report,
  ReportPeriod,
  RuleDraft,
  ShootoutReport,
  UpdateCheck,
} from "./types.gen";

/** A failed core command, with the core's stable code (first run and Settings show these). */
export class CoreError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
    this.name = "CoreError";
  }
}

/** A discovered skill (Settings, Skills, and the `/` menu). */
export interface SkillInfo {
  name: string;
  /** "bundled" (imported in Settings) or the project folder it came from. */
  source: string;
  /** Set when the skill names Claude Code-only tools. */
  note?: string;
}

/** A user MCP server of a project. Secret values stay in the keychain. */
export interface McpServer {
  name: string;
  command: string;
  /** Secret arguments read `[secret]`. */
  args: string[];
  /** Non-secret env values. */
  env: Record<string, string>;
  /** Names of env values kept in the keychain. */
  secretEnv: string[];
  secretArgs: number[];
  enabled: boolean;
}

/** `import_skill`: the skill name, and the dot folders it skipped. */
export interface ImportedSkill {
  name: string;
  skipped: string[];
}

/** The env value an edit sends for a keychain value it keeps (core `KEEP_SECRET`). */
export const KEEP_SECRET = "[keychain]";

/** About: version and update state. */
export interface AppInfo {
  version: string;
  gooseCommit: string;
  patches: number;
  updatesConfigured: boolean;
  /** "macos", "windows", or "linux". */
  os: string;
}

/** Content of a file before the chat's first agent write, and now. */
export interface FileDiff {
  /** Snapshot content, or null when the agent created the file. */
  before: string | null;
  /** Current content, or null when the file is gone. */
  after: string | null;
}

/** Result of probing Chrome's loopback DevTools JSON endpoint from Rust. */
export interface ChromeDebugProbeResult {
  connected: boolean;
  browser?: string | null;
  detail: string;
}

export type AttestationStatus = "verified" | "unverified" | "failed";
export type AttestationOverall = "verified" | "unverified" | "local_dev" | "error";

export interface AttestationStep {
  id: string;
  label: string;
  status: AttestationStatus;
  detail: string;
}

export interface AttestationReport {
  overall: AttestationOverall;
  endpoint: string;
  checkedAt: string;
  summary: string;
  steps: AttestationStep[];
}

/** Availability of local on-device speech-to-text (AB-305). */
export interface VoiceStatus {
  localAvailable: boolean;
  engine: string | null;
  modelConfigured: boolean;
}

/** Result of local on-device audio transcription (AB-305). */
export interface TranscriptResult {
  text: string;
  engine: string;
  durationMs: number;
}

export interface InitialState {
  projects: ProjectMeta[];
  chats: ChatMeta[];
  activeChatId: string | null;
}

export interface CoreHandlers {
  event(event: CoreEvent): void;
  /** A prompt the user sent (the fixture replays these). */
  userPrompt(chatId: string, text: string): void;
}

/**
 * Everything the UI asks of the core (spec section 7). Two implementations:
 * `fixtureClient` for the browser build and tests, `tauriClient` in the app.
 */
/** Answers to an egress prompt (spec 6.9). */
export type EgressAnswer = "once" | "session" | "always" | "deny";

export interface CoreClient {
  readonly kind: "fixture" | "tauri";
  /** The fixture client records the commands it got, for tests. */
  readonly calls?: ReadonlyArray<{ command: string; args: unknown[] }>;
  initialState(): Promise<InitialState>;
  /** Starts the event feed. Returns an unsubscribe function. */
  subscribe(handlers: CoreHandlers): () => void;
  /** Lazily loads and replays one chat's stored history once (idempotent). Returns unreadable line count. */
  loadChat(chatId: string): Promise<number>;
  listTree(projectId: string): Promise<string[]>;
  listChats(projectId: string): Promise<ChatMeta[]>;
  readFile(projectId: string, path: string): Promise<string | null>;
  fileDiff(projectId: string, path: string): Promise<FileDiff | null>;
  sendPrompt(chatId: string, text: string): Promise<void>;
  cancelTurn(chatId: string): Promise<void>;
  /** Goose manual compaction (`/compact`). Does not start a turn. */
  compactChat(chatId: string): Promise<void>;
  renameChat(chatId: string, title: string): Promise<void>;
  deleteChat(chatId: string): Promise<void>;
  answerApproval(chatId: string, approvalId: string, optionId: string): Promise<void>;
  answerEgress(requestId: string, answer: EgressAnswer): Promise<void>;
  answerSpendPause(resume: boolean): Promise<void>;
  /**
   * Answers an escalation (spec 7, `answer_escalation`). The answer becomes
   * the user's next message in that chat's main session, prefixed so the
   * model sees which escalation it settles. `text` is the reply for `reply`.
   */
  answerEscalation(
    chatId: string,
    escalationId: string,
    kind: EscalationOptionKind,
    text?: string,
  ): Promise<void>;
  /** Auto mode for one chat (spec 6.8.1). Also becomes the project's default for new chats. */
  setAutoMode(chatId: string, on: boolean): Promise<void>;
  /** The project's auto mode default for new chats (Settings, Projects). */
  setProjectAutoMode(projectId: string, on: boolean): Promise<void>;
  /**
   * Opens the user's own terminal app in a project folder (spec 7,
   * `open_terminal`), after a native confirm. Never types into the agent's process.
   */
  openTerminal(projectId: string, relPath: string): Promise<void>;
  /**
   * A user terminal (spec 6.16): the user's login shell in a project folder,
   * outside the agent sandbox. Returns the terminal id. Output arrives as
   * `terminal_output` events. The agent can never write to it.
   */
  terminalOpen(projectId: string, cwd: string): Promise<string>;
  terminalWrite(terminalId: string, data: string): Promise<void>;
  terminalResize(terminalId: string, cols: number, rows: number): Promise<void>;
  terminalClose(terminalId: string): Promise<void>;
  /** Stored reports and update drafts, newest first (spec 10.7). */
  listReports(): Promise<Report[]>;
  /** Builds a report from the stored events. `scope` is a project id or "all". It arrives as `report_ready`. */
  generateReport(scope: string, period: ReportPeriod): Promise<void>;
  restoreFile(projectId: string, path: string): Promise<void>;
  openWithDefaultApp(projectId: string, path: string): Promise<void>;
  openInObsidian(projectId: string, path: string): Promise<void>;
  revealInOs(projectId: string, path: string): Promise<void>;
  openLink(url: string): Promise<void>;

  // ---- step 7: first run, Settings, processes, rules, updates ----
  // These throw `CoreError` when the core refuses, so the screen can say why.
  appStatus(): Promise<AppStatus>;
  createChat(projectId: string): Promise<ChatMeta>;
  /** Validated against the API, then stored in the keychain. */
  setApiKey(key: string): Promise<void>;
  /** Validates a loopback (`127.0.0.1` / `[::1]`) GPU/local server and optional Bearer key. */
  connectLocalServer(baseUrl: string, apiKey?: string | null): Promise<ConnectLocalServerResult>;
  /** Starts a 1-click PKCE OAuth loopback sign-in flow against Texas Inference Console. */
  oauthStart(): Promise<OAuthStartResult>;
  /** Waits for the loopback OAuth callback, exchanges the code, and saves the token in keychain. */
  oauthComplete(sessionId: string): Promise<OAuthCompleteResult>;
  /** Cancels an active pending OAuth loopback sign-in session. */
  oauthCancel(sessionId: string): Promise<void>;
  /** Fetches the authenticated organization's brand, plans, and plan credits. */
  getAccountPlan?(): Promise<AccountPlanSnapshot>;
  clearApiKey(): Promise<void>;
  /** A native folder picker. Null when the user cancels. */
  pickFolder(): Promise<string | null>;
  createProject(parent: string, name: string): Promise<ProjectMeta>;
  /** After a native confirm. */
  openProject(folder: string): Promise<ProjectMeta>;
  /** Locate a moved project folder after a native confirm. */
  locateProject(projectId: string, folder: string): Promise<ProjectMeta>;
  listModels(): Promise<string[]>;
  setModel(model: string): Promise<void>;
  getSettings(): Promise<AgentSettings>;
  setAgentSettings(
    autoModeDefault: boolean,
    subagentMaxTurns: number,
    notifications: NotificationSettings,
  ): Promise<AgentSettings>;
  /** Turning it on raises a native confirm with the warning. */
  setWindowsCommands(on: boolean): Promise<void>;
  listSkills(projectId: string): Promise<SkillInfo[]>;
  /** A native folder picker and confirm, then the copy. Null when cancelled. */
  importSkill(): Promise<ImportedSkill | null>;
  removeSkill(name: string): Promise<void>;
  mcpList(projectId: string): Promise<McpServer[]>;
  /** Adds or replaces (edit) a server after a native confirm that shows the command. */
  mcpAdd(
    projectId: string,
    name: string,
    command: string,
    args: string[],
    env: Record<string, string>,
  ): Promise<McpServer>;
  mcpRemove(projectId: string, name: string): Promise<void>;
  /** Probes Chrome remote debugging on 127.0.0.1:<port> via Rust (bypasses WebView CSP). */
  probeChromeDebugPort(port?: number): Promise<ChromeDebugProbeResult>;
  verifyAttestation?(): Promise<AttestationReport>;
  egressGrants(projectId: string): Promise<EgressGrantList>;
  revokeEgressGrant(projectId: string, host: string): Promise<void>;
  /** A native save dialog, then the redacted zip. Its path, or null when cancelled. */
  exportDiagnostics(): Promise<string | null>;
  setLogLevel(level: "warn" | "info" | "debug"): Promise<void>;
  checkUpdates(): Promise<UpdateCheck>;
  /** Downloads, verifies, and installs the checked update, then restarts the app. */
  installUpdate(): Promise<void>;
  appInfo(): Promise<AppInfo>;
  listProcesses(chatId: string): Promise<Process[]>;
  stopProcess(chatId: string, pid: number): Promise<void>;
  /** The proposed change for a lesson. Nothing is written. */
  draftRule(lessonId: string): Promise<RuleDraft>;
  /** Writes the change after a native confirm that shows it. */
  applyRule(lessonId: string): Promise<RuleDraft>;
  /** Availability of local on-device speech-to-text (AB-305). */
  voiceStatus(): Promise<VoiceStatus>;
  /** Transcribes base64 RIFF/WAVE audio locally on-device (AB-305). */
  transcribeAudio(wavBase64: string, language?: string | null): Promise<TranscriptResult>;
  /** Reads a live Markdown/Obsidian board, dependency graph, PIP scorecards, and meetings. */
  boardGetSnapshot(root: string): Promise<BoardSnapshot>;
  /** Atomically records a human decision on a card and returns the refreshed board snapshot. */
  boardRecordDecision(
    root: string,
    cardId: string,
    choice: string,
    note: string,
  ): Promise<BoardSnapshot>;
  /** Creates a bounded meeting room folder scoped to the chosen participants. */
  boardCallMeeting(
    root: string,
    topic: string,
    participants: string[],
    agenda: string,
  ): Promise<MeetingRoomSnapshot>;
  /** Lists candidate rules under the 7-day dogfooding probation protocol (RFC-1 L4). */
  probationList(): Promise<ProbationListResponse>;
  /** Applies a human decision (`promote`, `retire`, or `extend`) to a probation rule. */
  probationDecide(
    ruleId: string,
    decision: ProbationDecision,
    expectedOld?: string | null,
  ): Promise<ProbationDecideResponse>;
  /** Returns the 5-minute Morning Executive Digest (RFC-1 L5). */
  morningDigestGet(date?: string | null): Promise<MorningDigestResponse>;
  /** Enqueues a work item into a project's 24/7 Loop Engine queue (RFC-1 L2/L5). */
  loopEnqueue(
    projectId: string,
    title: string,
    prompt: string,
    startStage: string,
    source: string,
    priority?: number,
  ): Promise<LoopEnqueueResponse>;
  /** Loads persisted Training & Eval Lab shootout reports and calibration summary. */
  evalLabGetState(): Promise<EvalLabState>;
  /** Runs a NeMo Gym + vLLM shootout (or dry-run) against loopback endpoints. */
  evalLabRunShootout(
    gymUrl: string,
    modelUrl: string,
    modelName: string,
    split: string,
    dryRun: boolean,
  ): Promise<ShootoutReport>;
  /** Records one blind human grade and returns the updated Cohen's kappa summary. */
  evalLabRecordGrade(
    runId: string,
    taskId: string,
    humanPass: boolean,
    judgePass: boolean,
    critique: string,
  ): Promise<CalibrationSummary>;
}
