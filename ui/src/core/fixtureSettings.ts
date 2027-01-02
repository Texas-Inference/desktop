import { CoreError, KEEP_SECRET } from "./client";
import type { AppInfo, CoreClient, McpServer, SkillInfo } from "./client";
import type { Timeline } from "./timeline";
import type {
  AgentSettings,
  AppStatus,
  ChatMeta,
  CoreEvent,
  EgressGrantList,
  Process,
  ProjectMeta,
  Report,
  RuleDraft,
} from "./types.gen";

/** What the browser demo starts with. `firstRun` starts with no key and no project. */
export interface FixtureSettingsOptions {
  firstRun?: boolean;
  reports?: Report[];
  /** Demo diagnostics path, so the shot shows a result. */
  os?: string;
}

type Step7 = Pick<
  CoreClient,
  | "appStatus"
  | "createChat"
  | "setApiKey"
  | "connectLocalServer"
  | "oauthStart"
  | "oauthComplete"
  | "oauthCancel"
  | "getAccountPlan"
  | "clearApiKey"
  | "pickFolder"
  | "createProject"
  | "openProject"
  | "locateProject"
  | "listModels"
  | "setModel"
  | "getSettings"
  | "setAgentSettings"
  | "setWindowsCommands"
  | "listSkills"
  | "importSkill"
  | "removeSkill"
  | "mcpList"
  | "mcpAdd"
  | "mcpRemove"
  | "probeChromeDebugPort"
  | "verifyAttestation"
  | "egressGrants"
  | "revokeEgressGrant"
  | "exportDiagnostics"
  | "setLogLevel"
  | "checkUpdates"
  | "installUpdate"
  | "appInfo"
  | "listProcesses"
  | "stopProcess"
  | "draftRule"
  | "applyRule"
>;

const DEMO_FOLDER = "/Users/demo/Documents/Texas Inference";
const DEMO_PICKED = "/Users/demo/Projects";

/**
 * The browser demo's answers to the step 7 commands, in memory. The real
 * core validates the key, raises the native dialogs, and writes the files.
 * A key that starts with "bad" is rejected, like a key the API refuses.
 */
export function fixtureSettings(
  timeline: Timeline,
  calls: Array<{ command: string; args: unknown[] }>,
  emit: (event: CoreEvent) => void,
  options: FixtureSettingsOptions = {},
): Step7 {
  let keySet = !options.firstRun;
  let localEndpoint: string | undefined;
  const projects: ProjectMeta[] = options.firstRun ? [] : [...timeline.projects];
  let settings: AgentSettings = {
    model: "ti-large",
    autoModeDefault: true,
    windowsCommands: true,
    subagentMaxTurns: 50,
    notifications: { approvals: true, finished: true, failures: true },
    logLevel: "warn",
  };
  let skills: SkillInfo[] = [
    { name: "ship-card", source: "bundled" },
    { name: "ship-workflow", source: "bundled" },
    {
      name: "brainstorm",
      source: "project .claude/skills",
      note: "Names Claude Code-only tools (Task). Parts of it may not work here.",
    },
  ];
  const mcp: Record<string, McpServer[]> = {
    proj_acme: [
      {
        name: "github",
        command: "npx",
        args: ["-y", "@modelcontextprotocol/server-github"],
        env: { GITHUB_API_URL: "https://api.github.com" },
        secretEnv: ["GITHUB_TOKEN"],
        secretArgs: [],
        enabled: true,
      },
    ],
  };
  const grants: Record<string, EgressGrantList> = {
    proj_acme: { always: ["registry.npmjs.org", "github.com"], session: ["pypi.org"] },
  };
  const processes: Record<string, Process[]> = {};
  const record = (command: string, ...args: unknown[]) => calls.push({ command, args });
  const lessons = () => (options.reports ?? []).flatMap((r) => r.lessons);
  let override = "";

  const draft = (lessonId: string): RuleDraft => {
    const lesson = lessons().find((l) => l.id === lessonId);
    if (!lesson) throw new CoreError("lesson_unknown", "No such lesson.");
    const base = override || "# Rules approved in Texas Inference\n";
    return {
      lessonId,
      removed: [],
      file: "Agent hints (app override)",
      old: override,
      new: `${base}\n- ${lesson.ruleDraft}\n`,
    };
  };

  return {
    async appStatus(): Promise<AppStatus> {
      return {
        apiKeySet: keySet || Boolean(localEndpoint),
        harness: "ready",
        model: settings.model,
        windowsCommands: true,
        projectsFolder: DEMO_FOLDER,
        localEndpoint,
      };
    },
    async setApiKey(key) {
      record("set_api_key", key.length);
      await new Promise((r) => setTimeout(r, 0));
      if (!key.trim()) throw new CoreError("api_key", "Paste a key first.");
      if (key.startsWith("bad")) {
        throw new CoreError("api_key", "The API rejected this key. Check it and paste it again.");
      }
      localEndpoint = undefined;
      keySet = true;
    },
    async connectLocalServer(baseUrl, apiKey) {
      record("connect_local_server", baseUrl, Boolean(apiKey?.trim()));
      await new Promise((r) => setTimeout(r, 0));
      const trimmed = baseUrl.trim().replace(/\/+$/, "");
      if (!trimmed) {
        throw new CoreError(
          "invalid_url",
          "Enter a loopback server URL such as http://127.0.0.1:8001/v1.",
        );
      }
      if (!/^https?:\/\/(127\.0\.0\.1|\[::1\])(:\d+)?(\/.*)?$/.test(trimmed)) {
        throw new CoreError(
          "egress_refused",
          "Only literal 127.0.0.1 or [::1] loopback URLs are allowed.",
        );
      }
      if (trimmed.includes(":9999")) {
        throw new CoreError(
          "local_unreachable",
          `Cannot reach ${trimmed}. Check that your local server or SSH tunnel is running.`,
        );
      }
      if (apiKey?.trim().startsWith("bad")) {
        throw new CoreError(
          "local_auth",
          "The local server rejected the Bearer API key (HTTP 401).",
        );
      }
      localEndpoint = trimmed;
      keySet = true;
      const model = "texas-foundry/glm-5.3-uncensored";
      settings.model = model;
      return { baseUrl: trimmed, models: [model], activeModel: model };
    },
    async oauthStart() {
      record("oauth_start");
      const sessionId = `fixture-oauth-${Date.now()}`;
      return {
        sessionId,
        authorizeUrl: `https://console.texasinference.ai/oauth/authorize?client_id=ti-desktop&redirect_uri=http%3A%2F%2F127.0.0.1%3A54321%2Fcallback&response_type=code&code_challenge=demo&code_challenge_method=S256&state=${sessionId}`,
        browserOpened: true,
        expiresAtMs: Date.now() + 300_000,
      };
    },
    async oauthComplete(sessionId) {
      record("oauth_complete", sessionId);
      await new Promise((r) => setTimeout(r, 0));
      localEndpoint = undefined;
      keySet = true;
      return { signedIn: true };
    },
    async oauthCancel(sessionId) {
      record("oauth_cancel", sessionId);
    },
    async getAccountPlan() {
      record("get_account_plan");
      if (!keySet || localEndpoint) {
        throw new CoreError(
          "no_api_key",
          "Sign in with Texas Inference or save an API key to view your plan.",
        );
      }
      return {
        asOf: new Date().toISOString(),
        brand: "texas_inference",
        brandDisplayName: "Texas Inference",
        organization: { name: "Personal", status: "active" },
        activePlan: {
          slug: "pro",
          name: "Pro",
          brand: "texas_inference",
          status: "ACTIVE",
          billingIntervalMonths: 1,
          currentPeriodEnd: "2027-01-31T00:00:00.000Z",
          rpm: 60,
          keyRpm: 30,
          concurrencyCap: 4,
          contextCapTokens: 131072,
          maxOutputTokens: 16384,
          monthlyAllowanceCredits: "8000000",
          weeklyAllowanceCredits: "1847575",
          dailyAllowanceCredits: null,
          allowanceText: "8,000,000 plan credits a month",
        },
        planCredits: {
          unit: "plan_credits",
          requestsResumeAt: null,
          weekly: {
            limit: "1847575",
            used: "247575",
            remaining: "1600000",
            requestFloor: "5000",
            resetAt: "2027-01-04T00:00:00.000Z",
            spent: false,
          },
          daily: null,
        },
        plans: [
          {
            slug: "starter",
            name: "Starter",
            description: "Coding plan for everyday builds.",
            brand: "texas_inference",
            priceMonthlyUsd: 30,
            billingIntervalMonths: 1,
            monthlyAllowanceCredits: "3000000",
            weeklyAllowanceCredits: "692841",
            dailyAllowanceCredits: null,
            allowanceText: "3,000,000 plan credits a month",
            rpm: 40,
            keyRpm: 20,
            concurrencyCap: 3,
            contextCapTokens: 131072,
            maxOutputTokens: 16384,
            sortOrder: 1,
            isCurrent: false,
          },
          {
            slug: "pro",
            name: "Pro",
            description: "Higher weekly plan credits and concurrency.",
            brand: "texas_inference",
            priceMonthlyUsd: 60,
            billingIntervalMonths: 1,
            monthlyAllowanceCredits: "8000000",
            weeklyAllowanceCredits: "1847575",
            dailyAllowanceCredits: null,
            allowanceText: "8,000,000 plan credits a month",
            rpm: 60,
            keyRpm: 30,
            concurrencyCap: 4,
            contextCapTokens: 131072,
            maxOutputTokens: 16384,
            sortOrder: 2,
            isCurrent: true,
          },
        ],
      };
    },
    async createChat(projectId) {
      record("create_chat", projectId);
      const now = new Date().toISOString();
      const chat: ChatMeta = {
        id: `chat-local-${calls.length}`,
        projectId,
        title: "New chat",
        created: now,
        updated: now,
        running: false,
        pendingApprovals: 0,
        imported: false,
      };
      emit({ type: "chat_updated", chat });
      return chat;
    },
    async clearApiKey() {
      record("clear_api_key");
      keySet = false;
    },
    async pickFolder() {
      record("pick_folder");
      return DEMO_PICKED;
    },
    async createProject(parent, name) {
      record("create_project", parent, name);
      if (!name.trim() || name.startsWith(".")) {
        throw new CoreError("project_refused", "Project names cannot start with a dot.");
      }
      const project: ProjectMeta = {
        id: `proj_${name.toLowerCase().replace(/[^a-z0-9]+/g, "_")}`,
        name,
        root: `${parent}/${name}`,
        missing: false,
      };
      projects.push(project);
      return project;
    },
    async openProject(folder) {
      record("open_project", folder);
      const name = folder.split("/").filter(Boolean).pop() ?? "project";
      const project: ProjectMeta = {
        id: `proj_${name.toLowerCase()}`,
        name,
        root: folder,
        missing: false,
      };
      projects.push(project);
      return project;
    },
    async locateProject(projectId, folder) {
      record("locate_project", projectId, folder);
      const idx = projects.findIndex((p) => p.id === projectId);
      const existing = idx >= 0 ? projects[idx] : undefined;
      if (!existing) throw new CoreError("project_unknown", "No such project.");
      const updated: ProjectMeta = { ...existing, root: folder, missing: false };
      projects[idx] = updated;
      return updated;
    },
    async listModels() {
      return ["ti-large", "ti-fast", "gpt-5-preview"];
    },
    async setModel(model) {
      record("set_model", model);
      settings = { ...settings, model };
    },
    async getSettings() {
      return settings;
    },
    async setAgentSettings(autoModeDefault, subagentMaxTurns, notifications) {
      record("set_agent_settings", autoModeDefault, subagentMaxTurns, notifications);
      if (subagentMaxTurns < 1 || subagentMaxTurns > 200) {
        throw new CoreError("bad_turns", "Use a number from 1 to 200.");
      }
      settings = { ...settings, autoModeDefault, subagentMaxTurns, notifications };
      return settings;
    },
    async setWindowsCommands(on) {
      record("set_windows_commands", on);
      settings = { ...settings, windowsCommands: on };
    },
    async listSkills() {
      return skills;
    },
    async importSkill() {
      record("import_skill");
      const name = "release-notes";
      skills = [...skills.filter((s) => s.name !== name), { name, source: "bundled" }];
      return { name, skipped: [".git"] };
    },
    async removeSkill(name) {
      record("remove_skill", name);
      skills = skills.filter((s) => !(s.name === name && s.source === "bundled"));
    },
    async mcpList(projectId) {
      return mcp[projectId] ?? [];
    },
    async mcpAdd(projectId, name, command, args, env) {
      record("mcp_add", projectId, name, command, args, env);
      const previous = (mcp[projectId] ?? []).find((s) => s.name === name);
      const secretEnv = Object.entries(env)
        .filter(
          ([k, v]) =>
            (v === KEEP_SECRET && previous?.secretEnv.includes(k)) || /token|key|secret/i.test(k),
        )
        .map(([k]) => k);
      const plain = Object.fromEntries(Object.entries(env).filter(([k]) => !secretEnv.includes(k)));
      const server: McpServer = {
        name,
        command,
        args,
        env: plain,
        secretEnv,
        secretArgs: [],
        enabled: true,
      };
      mcp[projectId] = [...(mcp[projectId] ?? []).filter((s) => s.name !== name), server];
      return server;
    },
    async mcpRemove(projectId, name) {
      record("mcp_remove", projectId, name);
      mcp[projectId] = (mcp[projectId] ?? []).filter((s) => s.name !== name);
    },
    async probeChromeDebugPort(port = 9222) {
      record("probe_chrome_debug_port", port);
      return {
        connected: false,
        browser: null,
        detail: `Chrome remote debugging is not listening on 127.0.0.1:${port}.`,
      };
    },
    async verifyAttestation() {
      return {
        overall: "local_dev" as const,
        endpoint: "http://127.0.0.1:8000/v1",
        checkedAt: new Date().toISOString(),
        summary:
          "Local dev preview is not attested. Connect to an attested Texas Inference endpoint.",
        steps: [
          {
            id: "no_plaintext_leaves_device",
            label: "No plaintext leaves device",
            status: "unverified" as const,
            detail: "Cleartext HTTP loopback. Client-side encrypted transport is not active.",
          },
          {
            id: "nvidia_attestation",
            label: "NVIDIA attestation",
            status: "unverified" as const,
            detail: "Local dev endpoint has no NVIDIA CC GPU quote.",
          },
          {
            id: "tdx_attestation",
            label: "TDX attestation",
            status: "unverified" as const,
            detail: "Local dev endpoint has no Intel TDX Quote v4.",
          },
          {
            id: "worker_attestation",
            label: "Worker attestation",
            status: "unverified" as const,
            detail: "Local dev endpoint has no admitted worker manifest.",
          },
        ],
      };
    },
    async egressGrants(projectId) {
      return grants[projectId] ?? { always: [], session: [] };
    },
    async revokeEgressGrant(projectId, host) {
      record("revoke_egress_grant", projectId, host);
      const g = grants[projectId];
      if (!g) return;
      grants[projectId] = {
        always: g.always.filter((h) => h !== host),
        session: g.session.filter((h) => h !== host),
      };
    },
    async exportDiagnostics() {
      record("export_diagnostics");
      return "/Users/demo/Desktop/texas-inference-diagnostics.zip";
    },
    async setLogLevel(level) {
      record("set_log_level", level);
      settings = { ...settings, logLevel: level };
    },
    async checkUpdates() {
      record("check_updates");
      return { status: "not_configured" };
    },
    async installUpdate() {
      record("install_update");
    },
    async appInfo(): Promise<AppInfo> {
      return {
        version: "0.1.5",
        gooseCommit: "c546eaa1cd02696e4cd628e203df51429e158175",
        patches: 12,
        updatesConfigured: false,
        os: options.os ?? "macos",
      };
    },
    async listProcesses(chatId) {
      return processes[chatId] ?? [];
    },
    async stopProcess(chatId, pid) {
      record("stop_process", chatId, pid);
      emit({ type: "processes_changed", chatId, processes: [] });
    },
    async draftRule(lessonId) {
      record("draft_rule", lessonId);
      return draft(lessonId);
    },
    async applyRule(lessonId) {
      record("apply_rule", lessonId);
      const d = draft(lessonId);
      override = d.new;
      return d;
    },
  };
}
