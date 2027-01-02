import {
  Bell,
  Bot,
  ChevronDown,
  ChevronRight,
  Compass,
  Cpu,
  Download,
  Gauge,
  Globe,
  Info,
  KeyRound,
  Megaphone,
  Pencil,
  Plug,
  Plus,
  Sparkles,
  Trash2,
  Wrench,
  X,
  type LucideIcon,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  CoreError,
  KEEP_SECRET,
  type AppInfo,
  type CoreClient,
  type ImportedSkill,
  type McpServer,
  type SkillInfo,
} from "../core/client";
import type {
  AgentSettings,
  EgressGrantList,
  OAuthStartResult,
  UpdateCheck,
} from "../core/types.gen";
import type { BatchTaskSuggestion } from "../lib/codingPlan";
import { CORE_NOTICES, UI_NOTICES } from "../lib/notices";
import { useProjects } from "../stores/projects";
import { ChromeMcpSection } from "./ChromeMcpSection";
import { CiRunnerPanel } from "./CiRunnerPanel";
import { CodingPlanPanel } from "./CodingPlanPanel";
import { ContextOptimizerCard } from "./ContextOptimizerCard";
import { IdeBootstrapPanel } from "./IdeBootstrapPanel";
import { MarketingCoordinatorPanel } from "./MarketingCoordinatorPanel";
import { BrandMark, Spinner, Toggle } from "./ui";

export { Toggle };

export type SettingsSection =
  | "account"
  | "plan"
  | "ide"
  | "ci-runner"
  | "integrations"
  | "agent"
  | "marketing"
  | "skills"
  | "mcp"
  | "network"
  | "notifications"
  | "diagnostics"
  | "about";

const SECTIONS: Array<{ id: SettingsSection; label: string; Icon: LucideIcon }> = [
  { id: "account", label: "Account", Icon: KeyRound },
  { id: "plan", label: "Coding plan", Icon: Gauge },
  { id: "ide", label: "IDE & CLI", Icon: Wrench },
  { id: "ci-runner", label: "CI Runner", Icon: Cpu },
  { id: "integrations", label: "Integrations & Browser", Icon: Compass },
  { id: "agent", label: "Agent", Icon: Bot },
  { id: "marketing", label: "Marketing team", Icon: Megaphone },
  { id: "skills", label: "Skills", Icon: Sparkles },
  { id: "mcp", label: "MCP servers", Icon: Plug },
  { id: "network", label: "Network", Icon: Globe },
  { id: "notifications", label: "Notifications", Icon: Bell },
  { id: "diagnostics", label: "Diagnostics", Icon: Download },
  { id: "about", label: "About", Icon: Info },
];

/** Goose sends these to the Responses API, which the proxy refuses (spec 10.3). */
export function unavailableReason(model: string): string | null {
  return /(^|[^a-z])o\d/i.test(model) || /gpt-[56]/i.test(model)
    ? "Uses the Responses API, which this app does not support yet."
    : null;
}

function omitFlag(map: Record<string, boolean>, key: string): Record<string, boolean> {
  return Object.fromEntries(Object.entries(map).filter(([k]) => k !== key));
}

function errorText(err: unknown): string {
  return err instanceof CoreError || err instanceof Error ? err.message : String(err);
}

/* ---------- small parts ---------- */

function Heading({ title, body }: { title: string; body?: string }) {
  return (
    <header className="mb-5">
      <h2 className="text-[17px] font-semibold tracking-[-0.015em]">{title}</h2>
      {body && (
        <p className="mt-1 max-w-[560px] text-[12.5px] leading-relaxed text-ink-2">{body}</p>
      )}
    </header>
  );
}

function Row({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex items-start gap-6 border-b border-line py-3.5 last:border-b-0">
      <div className="min-w-0 flex-1">
        <p className="text-[13px] font-medium">{label}</p>
        {hint && <div className="mt-0.5 text-[12px] leading-relaxed text-ink-3">{hint}</div>}
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  );
}

function Button({
  children,
  onClick,
  primary = false,
  danger = false,
  disabled = false,
  label,
}: {
  children: ReactNode;
  onClick(): void;
  primary?: boolean;
  danger?: boolean;
  disabled?: boolean;
  label?: string;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-[12.5px] font-medium transition disabled:opacity-50 ${
        primary
          ? "bg-ink text-canvas hover:opacity-90"
          : danger
            ? "border border-bad/35 text-bad hover:bg-bad-soft"
            : "border border-line-strong bg-surface text-ink hover:border-ink-3"
      }`}
    >
      {children}
    </button>
  );
}

function Problem({ text }: { text: string | null }) {
  if (!text) return null;
  return (
    <p role="alert" className="mt-3 rounded-lg bg-bad-soft px-3 py-2 text-[12.5px] text-bad">
      {text}
    </p>
  );
}

function Empty({ children }: { children: ReactNode }) {
  return (
    <p className="rounded-xl border border-dashed border-line-strong px-4 py-6 text-center text-[12.5px] leading-relaxed text-ink-3">
      {children}
    </p>
  );
}

function ProjectPicker({ value, onChange }: { value: string; onChange(id: string): void }) {
  const projects = useProjects((s) => s.projects);
  return (
    <label className="flex items-center gap-2 text-[12.5px] text-ink-2">
      Project
      <select
        aria-label="Project"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="rounded-md border border-line-strong bg-surface px-2 py-1 text-[12.5px] text-ink"
      >
        {projects.map((p) => (
          <option key={p.id} value={p.id}>
            {p.name}
          </option>
        ))}
      </select>
    </label>
  );
}

/* ---------- sections ---------- */

function AccountSection({
  client,
  onAccountChanged,
}: {
  client: CoreClient;
  onAccountChanged?: () => void;
}) {
  const [set, setSet] = useState<boolean | null>(null);
  const [activeLocalEndpoint, setActiveLocalEndpoint] = useState<string | null>(null);
  const [key, setKey] = useState("");
  const [localUrl, setLocalUrl] = useState("http://127.0.0.1:8001/v1");
  const [localKey, setLocalKey] = useState("");
  const [oauthPending, setOauthPending] = useState<OAuthStartResult | null>(null);
  const [oauthCopied, setOauthCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const pendingSessionRef = useRef<string | null>(null);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const sid = pendingSessionRef.current;
      pendingSessionRef.current = null;
      if (sid) {
        void client.oauthCancel(sid).catch(() => {});
      }
    };
  }, [client]);
  useEffect(() => {
    let live = true;
    void client
      .appStatus()
      .then((s) => {
        if (!live) return;
        setSet(s.apiKeySet);
        setActiveLocalEndpoint(s.localEndpoint ?? null);
        if (s.localEndpoint) setLocalUrl(s.localEndpoint);
      })
      .catch((err: unknown) => {
        if (!live) return;
        setSet(false);
        setProblem(errorText(err));
      });
    return () => {
      live = false;
    };
  }, [client]);
  const save = async () => {
    if (busy || removing) return;
    setBusy(true);
    setProblem(null);
    setDone(null);
    try {
      await client.setApiKey(key);
      setKey("");
      setActiveLocalEndpoint(null);
      setSet(true);
      setDone("Key validated and saved in the keychain.");
      onAccountChanged?.();
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const connectLocal = async () => {
    if (busy || removing || !localUrl.trim()) return;
    setBusy(true);
    setProblem(null);
    setDone(null);
    try {
      const result = await client.connectLocalServer(
        localUrl.trim(),
        localKey.trim() ? localKey.trim() : null,
      );
      setLocalKey("");
      setActiveLocalEndpoint(result.baseUrl);
      setSet(true);
      setDone(
        `Connected to ${result.baseUrl}${result.activeModel ? ` (${result.activeModel})` : ""}.`,
      );
      onAccountChanged?.();
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const signInWithCloud = async () => {
    if (busy || removing || pendingSessionRef.current) return;
    setBusy(true);
    setProblem(null);
    setDone(null);
    setOauthCopied(false);
    try {
      const started = await client.oauthStart();
      if (!mountedRef.current) {
        void client.oauthCancel(started.sessionId).catch(() => {});
        return;
      }
      pendingSessionRef.current = started.sessionId;
      setOauthPending(started);
      await client.oauthComplete(started.sessionId);
      if (pendingSessionRef.current === started.sessionId) {
        pendingSessionRef.current = null;
      }
      if (!mountedRef.current) return;
      setOauthPending(null);
      setActiveLocalEndpoint(null);
      setSet(true);
      setDone("Signed in with Texas Inference and saved token in the keychain.");
      onAccountChanged?.();
    } catch (err) {
      pendingSessionRef.current = null;
      if (!mountedRef.current) return;
      setOauthPending(null);
      if (!(err instanceof CoreError && err.code === "cancelled")) {
        setProblem(errorText(err));
      }
    } finally {
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };
  const cancelOAuth = async () => {
    const sid = pendingSessionRef.current ?? oauthPending?.sessionId ?? null;
    pendingSessionRef.current = null;
    setOauthPending(null);
    if (sid) {
      await client.oauthCancel(sid).catch(() => {});
    }
  };
  const copyOAuthUrl = async () => {
    if (!oauthPending) return;
    try {
      await navigator.clipboard.writeText(oauthPending.authorizeUrl);
      setOauthCopied(true);
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  };
  const removeKey = async () => {
    if (busy || removing) return;
    setRemoving(true);
    setProblem(null);
    setDone(null);
    try {
      await client.clearApiKey();
      setActiveLocalEndpoint(null);
      setSet(false);
      onAccountChanged?.();
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setRemoving(false);
    }
  };
  return (
    <>
      <Heading
        title="Account"
        body="The API key lives in the system keychain. The app sends it only to the Texas Inference API over HTTPS, or to a loopback GPU server you configure on 127.0.0.1."
      />
      <Row
        label="API key"
        hint={
          set === null
            ? "Checking"
            : activeLocalEndpoint
              ? `Connected to local server: ${activeLocalEndpoint}`
              : set
                ? "Saved in the keychain."
                : "No key saved."
        }
      >
        {set && (
          <Button danger disabled={busy || removing} onClick={() => void removeKey()}>
            {removing && <Spinner size={11} />}
            Remove key
          </Button>
        )}
      </Row>
      <div className="mt-4 flex flex-wrap items-center gap-2">
        <Button primary disabled={busy || removing} onClick={() => void signInWithCloud()}>
          {oauthPending && <Spinner size={11} />}
          {oauthPending ? "Waiting for browser sign-in..." : "Sign in with Texas Inference"}
        </Button>
        {oauthPending && (
          <>
            <Button onClick={() => void copyOAuthUrl()}>
              {oauthCopied ? "Copied link" : "Copy sign-in link"}
            </Button>
            <Button onClick={() => void cancelOAuth()}>Cancel</Button>
          </>
        )}
      </div>
      <div className="mt-3 flex gap-2">
        <input
          type="password"
          aria-label="New API key"
          placeholder={set ? "Paste a new key to replace it" : "Paste your Texas Inference API key"}
          value={key}
          onChange={(e) => setKey(e.target.value)}
          className="min-w-0 flex-1 rounded-lg border border-line-strong bg-canvas px-3 py-1.5 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
        />
        <Button primary disabled={busy || removing || !key.trim()} onClick={() => void save()}>
          {busy && <Spinner size={11} />}
          Validate and save
        </Button>
      </div>
      <div className="mt-6 border-t border-line pt-5">
        <p className="text-[13px] font-medium">Connect to Local / GPU Server (127.0.0.1)</p>
        <p className="mt-0.5 text-[12px] text-ink-3">
          Point chat to an OpenAI-compatible server or SSH tunnel on literal 127.0.0.1 or [::1].
        </p>
        <div className="mt-3 space-y-2">
          <input
            type="text"
            aria-label="Local server base URL"
            placeholder="http://127.0.0.1:8001/v1"
            value={localUrl}
            onChange={(e) => setLocalUrl(e.target.value)}
            className="w-full rounded-lg border border-line-strong bg-canvas px-3 py-1.5 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
          />
          <div className="flex gap-2">
            <input
              type="password"
              aria-label="Local server Bearer API key"
              placeholder="Optional Bearer API key (stored in keychain)"
              value={localKey}
              onChange={(e) => setLocalKey(e.target.value)}
              className="min-w-0 flex-1 rounded-lg border border-line-strong bg-canvas px-3 py-1.5 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
            />
            <Button
              primary
              disabled={busy || removing || !localUrl.trim()}
              onClick={() => void connectLocal()}
            >
              {busy && <Spinner size={11} />}
              Connect
            </Button>
          </div>
        </div>
      </div>
      <Problem text={problem} />
      {done && <p className="mt-3 text-[12.5px] text-ok">{done}</p>}
    </>
  );
}

function AgentSection({
  client,
  os,
  projectId,
}: {
  client: CoreClient;
  os: string;
  projectId: string;
}) {
  const [s, setS] = useState<AgentSettings | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const [turns, setTurns] = useState("");
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void client
      .getSettings()
      .then((x) => {
        if (!live) return;
        setS(x);
        setTurns(String(x.subagentMaxTurns));
      })
      .catch((err: unknown) => {
        if (live) setLoadError(errorText(err));
      });
    void client
      .listModels()
      .then((list) => live && setModels(list))
      .catch(() => live && setModels([]));
    return () => {
      live = false;
    };
  }, [client]);
  if (loadError) return <Problem text={loadError} />;
  if (!s) return <Spinner />;
  const save = async (next: Partial<AgentSettings>) => {
    if (saving) return;
    const merged = { ...s, ...next };
    setSaving(true);
    setProblem(null);
    try {
      setS(
        await client.setAgentSettings(
          merged.autoModeDefault,
          merged.subagentMaxTurns,
          merged.notifications,
        ),
      );
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setSaving(false);
    }
  };
  const list = models.includes(s.model) ? models : [s.model, ...models];
  return (
    <>
      <Heading title="Agent" body="How the agent works in every project." />
      <Row label="Model" hint="The model every chat uses. Changing it restarts an idle agent.">
        <select
          aria-label="Model"
          value={s.model}
          disabled={saving}
          onChange={(e) => {
            if (saving) return;
            const model = e.target.value;
            setSaving(true);
            setProblem(null);
            void client
              .setModel(model)
              .then(() => setS((cur) => (cur ? { ...cur, model } : cur)))
              .catch((err: unknown) => setProblem(errorText(err)))
              .finally(() => setSaving(false));
          }}
          className="w-[220px] rounded-md border border-line-strong bg-surface px-2 py-1.5 font-mono text-[12px] disabled:opacity-50"
        >
          {list.map((m) => {
            const why = unavailableReason(m);
            return (
              <option key={m} value={m} disabled={why !== null} title={why ?? undefined}>
                {why ? `${m} (unavailable)` : m}
              </option>
            );
          })}
        </select>
      </Row>
      <Row
        label="Auto mode for new projects"
        hint="On: edits and commands that stay inside the project run without asking. Each project and chat can still change it."
      >
        <Toggle
          label="Auto mode for new projects"
          on={s.autoModeDefault}
          disabled={saving}
          onChange={(on) => void save({ autoModeDefault: on })}
        />
      </Row>
      <Row
        label="Subagent turn limit"
        hint="The most steps one subagent may take before it reports back. From 1 to 200."
      >
        <input
          aria-label="Subagent turn limit"
          type="number"
          min={1}
          max={200}
          disabled={saving}
          value={turns}
          onChange={(e) => setTurns(e.target.value)}
          onBlur={() => {
            const n = Number(turns);
            if (Number.isInteger(n) && n !== s.subagentMaxTurns) void save({ subagentMaxTurns: n });
            else setTurns(String(s.subagentMaxTurns));
          }}
          className="w-[84px] rounded-md border border-line-strong bg-surface px-2 py-1.5 text-right text-[12.5px] tabular-nums disabled:opacity-50"
        />
      </Row>
      {os === "windows" && (
        <Row
          label="Allow agent commands and local MCP servers"
          hint={
            <span className="text-amber">
              On Windows, commands the agent runs are not network-contained yet. A command you
              approve can reach the internet directly and can read the saved API key.
            </span>
          }
        >
          <Toggle
            label="Allow agent commands and local MCP servers"
            on={s.windowsCommands}
            disabled={saving}
            onChange={(on) => {
              if (saving) return;
              setSaving(true);
              setProblem(null);
              void client
                .setWindowsCommands(on)
                .then(() => setS((cur) => (cur ? { ...cur, windowsCommands: on } : cur)))
                .catch((err: unknown) => setProblem(errorText(err)))
                .finally(() => setSaving(false));
            }}
          />
        </Row>
      )}
      <Problem text={problem} />
      <ContextOptimizerCard client={client} projectId={projectId} />
    </>
  );
}

function SkillsSection({
  client,
  projectId,
  picker,
}: {
  client: CoreClient;
  projectId: string;
  picker: ReactNode;
}) {
  const [skills, setSkills] = useState<SkillInfo[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [imported, setImported] = useState<ImportedSkill | null>(null);
  const [importing, setImporting] = useState(false);
  const [removing, setRemoving] = useState<Record<string, boolean>>({});
  const loadSeq = useRef(0);
  const load = useCallback(() => {
    if (!projectId) return;
    const seq = ++loadSeq.current;
    void client
      .listSkills(projectId)
      .then((list) => {
        if (loadSeq.current === seq) setSkills(list);
      })
      .catch((err: unknown) => {
        if (loadSeq.current !== seq) return;
        setSkills([]);
        setProblem(errorText(err));
      });
  }, [client, projectId]);
  useEffect(() => {
    load();
    return () => {
      loadSeq.current += 1;
    };
  }, [load]);
  const visibleSkills = projectId ? skills : [];
  const importOne = async () => {
    if (importing) return;
    setImporting(true);
    setProblem(null);
    setImported(null);
    try {
      const result = await client.importSkill();
      if (result) {
        setImported(result);
        load();
      }
    } catch (err) {
      if (!(err instanceof CoreError && err.code === "cancelled")) setProblem(errorText(err));
    } finally {
      setImporting(false);
    }
  };
  return (
    <>
      <Heading
        title="Skills"
        body="Skills the agent can load: the project's own folders and the skills you imported. Type / in the composer to use one."
      />
      <div className="mb-4 flex items-center gap-3">
        {picker}
        <span className="flex-1" />
        <Button primary disabled={importing} onClick={() => void importOne()}>
          {importing ? <Spinner size={11} /> : <Plus size={13} />}
          Import skill folder
        </Button>
      </div>
      {imported && (
        <div className="mb-3 text-[12.5px]">
          <p className="text-ok">
            Imported <code className="font-mono">{imported.name}</code>.
          </p>
          {imported.skipped.length > 0 && (
            <p data-skipped="" className="text-ink-3">
              Skipped hidden folders: {imported.skipped.join(", ")}
            </p>
          )}
        </div>
      )}
      {visibleSkills === null ? (
        <Spinner />
      ) : visibleSkills.length === 0 ? (
        <Empty>
          No skills yet. Import a skill folder (a folder with a SKILL.md, for example
          ~/.claude/skills/ship-card). Only regular files are copied, at most 500 files and 20 MB.
        </Empty>
      ) : (
        <ul aria-label="Skills" className="divide-y divide-line rounded-xl border border-line">
          {visibleSkills.map((s) => (
            <li key={`${s.source}/${s.name}`} className="flex items-start gap-3 px-4 py-3">
              <Sparkles size={14} className="mt-0.5 shrink-0 text-accent" />
              <div className="min-w-0 flex-1">
                <p className="font-mono text-[12.5px] font-medium">{s.name}</p>
                <p className="text-[11.5px] text-ink-3">
                  {s.source === "bundled" ? "Imported into the app" : `From the ${s.source}`}
                </p>
                {s.note && (
                  <p className="mt-1 inline-block rounded-md bg-amber-soft px-2 py-0.5 text-[11.5px] text-amber">
                    {s.note}
                  </p>
                )}
              </div>
              {s.source === "bundled" && (
                <Button
                  label={`Remove ${s.name}`}
                  disabled={Boolean(removing[s.name])}
                  onClick={() => {
                    if (removing[s.name]) return;
                    setRemoving((r) => ({ ...r, [s.name]: true }));
                    setProblem(null);
                    void client
                      .removeSkill(s.name)
                      .then(load)
                      .catch((err: unknown) => setProblem(errorText(err)))
                      .finally(() => setRemoving((r) => omitFlag(r, s.name)));
                  }}
                >
                  <Trash2 size={12} />
                  Remove
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      <Problem text={problem} />
    </>
  );
}

interface McpDraft {
  name: string;
  command: string;
  args: string;
  env: Array<{ key: string; value: string; kept: boolean }>;
  editing: boolean;
}

const EMPTY_DRAFT: McpDraft = { name: "", command: "", args: "", env: [], editing: false };

const MCP_PRESETS: ReadonlyArray<{
  id: string;
  name: string;
  label: string;
  summary: string;
  note: string;
  command: string;
  args: string[];
}> = [
  {
    id: "ti-web",
    name: "ti-web",
    label: "Web Search & Fetch (ti-mcp-web)",
    summary:
      "Local SSRF-hardened web search (DuckDuckGo Lite / optional Brave API key) and https:// doc fetching.",
    note: "Zero API key required by default. Denied automatically for air-gapped read-only auditors.",
    command: "ti-mcp-web",
    args: [],
  },
  {
    id: "chrome",
    name: "chrome",
    label: "Chrome Browser Automation (Playwright MCP)",
    summary:
      "Controls an isolated headless/headed Chrome instance via @playwright/mcp (--isolated ephemeral profile).",
    note: "Requires Node.js (npx). No browser extension needed; never touches your personal Chrome cookies.",
    command: "npx",
    args: ["-y", "@playwright/mcp@latest", "--isolated"],
  },
];

function McpSection({
  client,
  projectId,
  picker,
}: {
  client: CoreClient;
  projectId: string;
  picker: ReactNode;
}) {
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [draftState, setDraftState] = useState<{ projectId: string; data: McpDraft } | null>(null);
  const [saving, setSaving] = useState(false);
  const [presetBusy, setPresetBusy] = useState<Record<string, boolean>>({});
  const [removing, setRemoving] = useState<Record<string, boolean>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const loadSeq = useRef(0);
  const draft = draftState && draftState.projectId === projectId ? draftState.data : null;
  const setDraft = (next: McpDraft | null) =>
    setDraftState(next && projectId ? { projectId, data: next } : null);
  const load = useCallback(() => {
    if (!projectId) return;
    const seq = ++loadSeq.current;
    void client
      .mcpList(projectId)
      .then((list) => {
        if (loadSeq.current === seq) setServers(list);
      })
      .catch((err: unknown) => {
        if (loadSeq.current !== seq) return;
        setServers([]);
        setProblem(errorText(err));
      });
  }, [client, projectId]);
  useEffect(() => {
    load();
    return () => {
      loadSeq.current += 1;
    };
  }, [load]);
  const visibleServers = projectId ? servers : [];
  const edit = (s: McpServer) =>
    setDraft({
      name: s.name,
      command: s.command,
      args: s.args.join("\n"),
      env: [
        ...Object.entries(s.env).map(([key, value]) => ({ key, value, kept: false })),
        ...s.secretEnv.map((key) => ({ key, value: KEEP_SECRET, kept: true })),
      ],
      editing: true,
    });
  const save = async () => {
    if (!draft || !projectId || saving) return;
    const targetProjectId = projectId;
    setSaving(true);
    setProblem(null);
    const env = Object.fromEntries(
      draft.env.filter((e) => e.key.trim()).map((e) => [e.key.trim(), e.value]),
    );
    const args = draft.args
      .split("\n")
      .map((a) => a.trim())
      .filter(Boolean);
    try {
      await client.mcpAdd(targetProjectId, draft.name.trim(), draft.command.trim(), args, env);
      setDraftState((cur) => (cur?.projectId === targetProjectId ? null : cur));
      load();
    } catch (err) {
      if (!(err instanceof CoreError && err.code === "cancelled")) setProblem(errorText(err));
    } finally {
      setSaving(false);
    }
  };
  const togglePreset = async (preset: (typeof MCP_PRESETS)[number], enabled: boolean) => {
    if (!projectId || presetBusy[preset.id]) return;
    const targetProjectId = projectId;
    setPresetBusy((cur) => ({ ...cur, [preset.id]: true }));
    setProblem(null);
    try {
      if (enabled) {
        await client.mcpRemove(targetProjectId, preset.name);
      } else {
        await client.mcpAdd(targetProjectId, preset.name, preset.command, [...preset.args], {});
      }
      load();
    } catch (err) {
      if (!(err instanceof CoreError && err.code === "cancelled")) setProblem(errorText(err));
    } finally {
      setPresetBusy((cur) => ({ ...cur, [preset.id]: false }));
    }
  };
  const box =
    "min-w-0 rounded-md border border-line-strong bg-canvas px-2.5 py-1.5 font-mono text-[12px] outline-none focus:border-accent";
  const field = `w-full ${box}`;
  return (
    <>
      <Heading
        title="MCP servers"
        body="Local servers that run for chats in this project. Secret values (tokens, keys) go to the keychain and never into a file. The app never reads a project's own .mcp.json."
      />
      <div className="mb-4 flex items-center gap-3">
        {picker}
        <span className="flex-1" />
        {!draft && (
          <Button
            primary
            disabled={!projectId}
            onClick={() => setDraft({ ...EMPTY_DRAFT, env: [] })}
          >
            <Plus size={13} />
            Add server
          </Button>
        )}
      </div>
      <section aria-label="1-click developer presets" className="mb-5 space-y-2">
        <p className="label-caps text-ink-3">1-click developer presets</p>
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          {MCP_PRESETS.map((preset) => {
            const installed = Boolean(visibleServers?.some((s) => s.name === preset.name));
            const busy = Boolean(presetBusy[preset.id]);
            return (
              <div
                key={preset.id}
                data-mcp-preset={preset.id}
                className="flex flex-col justify-between rounded-xl border border-line bg-sunken/50 p-3.5"
              >
                <div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[12.5px] font-semibold text-ink">{preset.label}</span>
                    {installed && (
                      <span className="rounded-full bg-ok-soft px-2 py-0.5 text-[10.5px] font-semibold text-ok">
                        Enabled
                      </span>
                    )}
                  </div>
                  <p className="mt-1 text-[11.5px] leading-relaxed text-ink-2">{preset.summary}</p>
                  <p className="mt-1 text-[11px] text-ink-3">{preset.note}</p>
                </div>
                <div className="mt-3 flex items-center justify-between gap-2">
                  <code className="truncate font-mono text-[10.5px] text-ink-3">
                    {preset.command} {preset.args.join(" ")}
                  </code>
                  <Button
                    primary={!installed}
                    disabled={!projectId || busy}
                    onClick={() => void togglePreset(preset, installed)}
                  >
                    {installed ? "Disable" : "Enable"}
                  </Button>
                </div>
              </div>
            );
          })}
        </div>
      </section>
      {draft && (
        <section
          aria-label={draft.editing ? "Edit server" : "Add server"}
          className="mb-5 space-y-3 rounded-xl border border-line-strong bg-sunken/60 p-4"
        >
          <div className="grid grid-cols-[1fr_2fr] gap-3">
            <label className="text-[11.5px] font-medium text-ink-2">
              Name
              <input
                aria-label="Server name"
                value={draft.name}
                disabled={draft.editing}
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                className={`${field} mt-1`}
              />
            </label>
            <label className="text-[11.5px] font-medium text-ink-2">
              Command
              <input
                aria-label="Command"
                value={draft.command}
                placeholder="npx"
                onChange={(e) => setDraft({ ...draft, command: e.target.value })}
                className={`${field} mt-1`}
              />
            </label>
          </div>
          <label className="block text-[11.5px] font-medium text-ink-2">
            Arguments, one per line
            <textarea
              aria-label="Arguments"
              rows={3}
              value={draft.args}
              onChange={(e) => setDraft({ ...draft, args: e.target.value })}
              className={`${field} mt-1 resize-y`}
            />
          </label>
          <div>
            <p className="mb-1 text-[11.5px] font-medium text-ink-2">Environment</p>
            <div className="space-y-1.5">
              {draft.env.map((e, i) => (
                <div key={i} className="flex gap-2">
                  <input
                    aria-label="Variable name"
                    value={e.key}
                    disabled={e.kept}
                    onChange={(ev) => {
                      const env = [...draft.env];
                      env[i] = { ...e, key: ev.target.value };
                      setDraft({ ...draft, env });
                    }}
                    className={`${box} w-[38%] shrink-0`}
                  />
                  <input
                    aria-label="Variable value"
                    type={!e.kept && /token|key|secret|pass/i.test(e.key) ? "password" : "text"}
                    value={e.kept ? "" : e.value}
                    placeholder={e.kept ? "Kept in the keychain. Type to replace." : ""}
                    onChange={(ev) => {
                      const env = [...draft.env];
                      env[i] = { ...e, value: ev.target.value, kept: false };
                      setDraft({ ...draft, env });
                    }}
                    className={`${box} flex-1`}
                  />
                  <button
                    type="button"
                    aria-label="Remove variable"
                    onClick={() => setDraft({ ...draft, env: draft.env.filter((_, j) => j !== i) })}
                    className="rounded-md px-1.5 text-ink-3 hover:bg-raised hover:text-ink"
                  >
                    <X size={13} />
                  </button>
                </div>
              ))}
              <button
                type="button"
                onClick={() =>
                  setDraft({ ...draft, env: [...draft.env, { key: "", value: "", kept: false }] })
                }
                className="text-[12px] font-medium text-accent"
              >
                Add variable
              </button>
            </div>
          </div>
          <div className="flex gap-2 pt-1">
            <Button
              primary
              disabled={saving || !draft.name.trim() || !draft.command.trim()}
              onClick={() => void save()}
            >
              {saving && <Spinner size={11} />}
              {draft.editing ? "Save changes" : "Add server"}
            </Button>
            <Button disabled={saving} onClick={() => setDraft(null)}>
              Cancel
            </Button>
            <span className="self-center text-[11.5px] text-ink-3">
              The app asks you to confirm the command before it saves.
            </span>
          </div>
        </section>
      )}
      {visibleServers === null ? (
        <Spinner />
      ) : visibleServers.length === 0 ? (
        <Empty>No MCP servers in this project.</Empty>
      ) : (
        <ul aria-label="MCP servers" className="divide-y divide-line rounded-xl border border-line">
          {visibleServers.map((s) => (
            <li key={s.name} className="flex items-start gap-3 px-4 py-3">
              <Plug size={14} className="mt-0.5 shrink-0 text-ink-3" />
              <div className="min-w-0 flex-1">
                <p className="text-[12.5px] font-medium">{s.name}</p>
                <code className="block truncate font-mono text-[11.5px] text-ink-2">
                  {[s.command, ...s.args].join(" ")}
                </code>
                {s.secretEnv.length > 0 && (
                  <p className="mt-1 text-[11.5px] text-ink-3">
                    In the keychain: {s.secretEnv.join(", ")}
                  </p>
                )}
              </div>
              <Button label={`Edit ${s.name}`} onClick={() => edit(s)}>
                <Pencil size={12} />
                Edit
              </Button>
              <Button
                danger
                label={`Remove ${s.name}`}
                disabled={Boolean(removing[s.name])}
                onClick={() => {
                  if (removing[s.name]) return;
                  setRemoving((r) => ({ ...r, [s.name]: true }));
                  setProblem(null);
                  void client
                    .mcpRemove(projectId, s.name)
                    .then(load)
                    .catch((err: unknown) => setProblem(errorText(err)))
                    .finally(() => setRemoving((r) => omitFlag(r, s.name)));
                }}
              >
                <Trash2 size={12} />
              </Button>
            </li>
          ))}
        </ul>
      )}
      <Problem text={problem} />
    </>
  );
}

function NetworkSection({
  client,
  projectId,
  picker,
}: {
  client: CoreClient;
  projectId: string;
  picker: ReactNode;
}) {
  const [grants, setGrants] = useState<EgressGrantList | null>(null);
  const [revoking, setRevoking] = useState<Record<string, boolean>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const loadSeq = useRef(0);
  const load = useCallback(() => {
    if (!projectId) return;
    const seq = ++loadSeq.current;
    void client
      .egressGrants(projectId)
      .then((next) => {
        if (loadSeq.current === seq) setGrants(next);
      })
      .catch((err: unknown) => {
        if (loadSeq.current !== seq) return;
        setGrants({ always: [], session: [] });
        setProblem(errorText(err));
      });
  }, [client, projectId]);
  useEffect(() => {
    load();
    return () => {
      loadSeq.current += 1;
    };
  }, [load]);
  const visibleGrants = projectId ? grants : { always: [], session: [] };
  const list = (title: string, hint: string, hosts: string[]) => (
    <section className="mb-6">
      <h3 className="label-caps mb-1">{title}</h3>
      <p className="mb-2 text-[12px] text-ink-3">{hint}</p>
      {hosts.length === 0 ? (
        <Empty>None.</Empty>
      ) : (
        <ul aria-label={title} className="divide-y divide-line rounded-xl border border-line">
          {hosts.map((h) => (
            <li key={h} className="flex items-center gap-3 px-4 py-2.5">
              <Globe size={13} className="shrink-0 text-ink-3" />
              <code className="flex-1 font-mono text-[12.5px]">{h}</code>
              <Button
                label={`Revoke ${h}`}
                disabled={Boolean(revoking[h])}
                onClick={() => {
                  if (revoking[h]) return;
                  setRevoking((r) => ({ ...r, [h]: true }));
                  setProblem(null);
                  void client
                    .revokeEgressGrant(projectId, h)
                    .then(load)
                    .catch((err: unknown) => setProblem(errorText(err)))
                    .finally(() => setRevoking((r) => omitFlag(r, h)));
                }}
              >
                Revoke
              </Button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
  return (
    <>
      <Heading
        title="Network"
        body="Hosts the agent's commands may reach in this project. Anything else asks first. Revoking takes effect for the next connection."
      />
      <div className="mb-4">{picker}</div>
      {visibleGrants === null ? (
        <Spinner />
      ) : (
        <>
          {list(
            "Always allowed",
            "Saved in app data, for this project only.",
            visibleGrants.always,
          )}
          {list("This app session", "Forgotten when the app quits.", visibleGrants.session)}
        </>
      )}
      <Problem text={problem} />
    </>
  );
}

function NotificationsSection({ client }: { client: CoreClient }) {
  const [s, setS] = useState<AgentSettings | null>(null);
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void client
      .getSettings()
      .then((x) => live && setS(x))
      .catch((err: unknown) => live && setLoadError(errorText(err)));
    return () => {
      live = false;
    };
  }, [client]);
  if (loadError) return <Problem text={loadError} />;
  if (!s) return <Spinner />;
  const set = (key: keyof AgentSettings["notifications"], on: boolean) => {
    if (saving) return;
    setSaving(true);
    setProblem(null);
    const notifications = { ...s.notifications, [key]: on };
    void client
      .setAgentSettings(s.autoModeDefault, s.subagentMaxTurns, notifications)
      .then(setS)
      .catch((err: unknown) => setProblem(errorText(err)))
      .finally(() => setSaving(false));
  };
  return (
    <>
      <Heading
        title="Notifications"
        body="System notifications while the window is in the background. They never show a command, a path, or file content."
      />
      <Row
        label="Approval or decision waiting"
        hint="An approval, a network request, or an escalation."
      >
        <Toggle
          label="Approval or decision waiting"
          on={s.notifications.approvals}
          disabled={saving}
          onChange={(on) => set("approvals", on)}
        />
      </Row>
      <Row label="Turn finished" hint="An agent finished and waits for your next message.">
        <Toggle
          label="Turn finished"
          on={s.notifications.finished}
          disabled={saving}
          onChange={(on) => set("finished", on)}
        />
      </Row>
      <Row label="Failure" hint="A turn was interrupted or stalled, or the agent stopped.">
        <Toggle
          label="Failure"
          on={s.notifications.failures}
          disabled={saving}
          onChange={(on) => set("failures", on)}
        />
      </Row>
      <Problem text={problem} />
    </>
  );
}

function DiagnosticsSection({ client }: { client: CoreClient }) {
  const [saved, setSaved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [savingLevel, setSavingLevel] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [level, setLevel] = useState("warn");
  useEffect(() => {
    let live = true;
    void client
      .getSettings()
      .then((s) => live && setLevel(s.logLevel))
      .catch((err: unknown) => live && setProblem(errorText(err)));
    return () => {
      live = false;
    };
  }, [client]);
  return (
    <>
      <Heading
        title="Diagnostics"
        body="A zip for support: versions, logs, the agent config, settings, the MCP list, harness status, the sandbox check, and the network log."
      />
      <div className="mb-5 grid grid-cols-2 gap-3 text-[12px]">
        <div className="rounded-xl border border-line bg-surface p-3.5">
          <p className="label-caps mb-1.5 text-ok">Included</p>
          <p className="leading-relaxed text-ink-2">
            App and Goose versions, OS, logs, config.yaml, settings.json, MCP servers with every
            value replaced by [redacted], restart counts, the egress log.
          </p>
        </div>
        <div className="rounded-xl border border-line bg-surface p-3.5">
          <p className="label-caps mb-1.5 text-bad">Never included</p>
          <p className="leading-relaxed text-ink-2">
            Chats, prompts, replies, file contents, the API key, model tokens, or any keychain
            value. Keys and tokens in logs are redacted.
          </p>
        </div>
      </div>
      <Row
        label="Export diagnostics"
        hint="You choose where to save it, then it opens in your file manager."
      >
        <Button
          primary
          disabled={busy}
          onClick={() => {
            if (busy) return;
            setBusy(true);
            setProblem(null);
            void client
              .exportDiagnostics()
              .then((path) => path && setSaved(path))
              .catch((err: unknown) => setProblem(errorText(err)))
              .finally(() => setBusy(false));
          }}
        >
          {busy ? <Spinner size={11} /> : <Download size={13} />}
          Export diagnostics
        </Button>
      </Row>
      {saved && (
        <p className="mb-2 text-[12.5px] text-ok">
          Saved to <code className="font-mono text-[11.5px]">{saved}</code>
        </p>
      )}
      <Row
        label="Log level for this session"
        hint="Debug logs more. Logs never hold keys or chat text."
      >
        <select
          aria-label="Log level"
          value={level}
          disabled={savingLevel}
          onChange={(e) => {
            if (savingLevel) return;
            const prev = level;
            const next = e.target.value as "warn" | "info" | "debug";
            setSavingLevel(true);
            setProblem(null);
            setLevel(next);
            void client
              .setLogLevel(next)
              .catch((err: unknown) => {
                setLevel(prev);
                setProblem(errorText(err));
              })
              .finally(() => setSavingLevel(false));
          }}
          className="rounded-md border border-line-strong bg-surface px-2 py-1.5 text-[12.5px] disabled:opacity-50"
        >
          <option value="warn">Warnings</option>
          <option value="info">Info</option>
          <option value="debug">Debug</option>
        </select>
      </Row>
      <Problem text={problem} />
    </>
  );
}

function updateText(u: UpdateCheck): string {
  switch (u.status) {
    case "not_configured":
      return "Updates not configured";
    case "available":
      return `Update available: ${u.version}`;
    case "latest":
      return "You have the latest version";
    case "failed":
      return `Could not check for updates: ${u.reason}`;
  }
}

function AboutSection({ client, info }: { client: CoreClient; info: AppInfo | null }) {
  const [update, setUpdate] = useState<UpdateCheck | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [noticesOpen, setNoticesOpen] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const allNotices = [...UI_NOTICES, ...CORE_NOTICES];
  return (
    <>
      <div className="mb-6 flex items-center gap-4">
        <BrandMark size={52} />
        <div>
          <h2 className="text-[19px] font-semibold tracking-[-0.02em]">Texas Inference</h2>
          <p className="text-[12.5px] text-ink-2 tabular-nums">
            Version {info?.version ?? ""}
            <span className="mx-1.5 text-line-strong">|</span>
            Agent: Goose{" "}
            <code className="font-mono text-[11.5px]">
              {info?.gooseCommit.slice(0, 7) ?? ""}
            </code>{" "}
            with {info?.patches ?? 0} patches
          </p>
        </div>
      </div>
      <Row
        label="Updates"
        hint={
          update
            ? updateText(update)
            : info && !info.updatesConfigured
              ? "Updates not configured"
              : "Signed updates from Texas Inference."
        }
      >
        <div className="flex flex-wrap items-center gap-2">
          {update?.status === "available" && (
            <Button
              primary
              disabled={installing}
              onClick={() => {
                if (installing) return;
                setInstalling(true);
                setProblem(null);
                void client
                  .installUpdate()
                  .catch((err: unknown) => {
                    if (!(err instanceof CoreError && err.code === "cancelled")) {
                      setProblem(errorText(err));
                    }
                  })
                  .finally(() => setInstalling(false));
              }}
            >
              {installing ? <Spinner size={11} /> : <Download size={12} />}
              {installing ? "Downloading..." : "Download & Restart"}
            </Button>
          )}
          <Button
            disabled={checking || installing}
            onClick={() => {
              if (checking || installing) return;
              setChecking(true);
              setProblem(null);
              void client
                .checkUpdates()
                .then(setUpdate)
                .catch((err: unknown) => setProblem(errorText(err)))
                .finally(() => setChecking(false));
            }}
          >
            {checking && <Spinner size={11} />}
            Check for updates
          </Button>
        </div>
      </Row>
      <Problem text={problem} />
      <Row
        label="License"
        hint="Texas Inference desktop app. Licensed under the Apache License, Version 2.0."
      >
        <span />
      </Row>
      <section aria-label="Third-party notices" className="mt-5 border-t border-line pt-4">
        <button
          type="button"
          aria-expanded={noticesOpen}
          onClick={() => setNoticesOpen((open) => !open)}
          className="inline-flex items-center gap-1.5 text-[12px] font-medium text-ink-2 transition hover:text-ink"
        >
          {noticesOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          <span>Third-party notices ({allNotices.length})</span>
        </button>
        {noticesOpen && (
          <div className="mt-3">
            <ul className="max-h-[260px] divide-y divide-line overflow-y-auto rounded-xl border border-line text-[12px]">
              {allNotices.map((n) => (
                <li key={n.name} className="flex gap-3 px-3.5 py-2">
                  <code className="w-[210px] shrink-0 font-mono text-[11.5px] text-ink">
                    {n.name}
                  </code>
                  <span className="w-[120px] shrink-0 text-ink-3">{n.license}</span>
                  <span className="min-w-0 text-ink-2">{n.credit}</span>
                </li>
              ))}
            </ul>
            <p className="mt-2 text-[11.5px] text-ink-3">
              The full license texts ship with the app in THIRD_PARTY_NOTICES files.
            </p>
          </div>
        )}
      </section>
    </>
  );
}

/* ---------- the modal ---------- */

/**
 * Settings (spec 10.3): Account, Agent, Skills, MCP servers, Network,
 * Notifications, Diagnostics, and About. Every write goes through the core,
 * and the ones that widen what the agent may do raise a native confirm there.
 */
export function SettingsModal({
  client,
  initial = "agent",
  onClose,
  onRunBatchTask,
  onAccountChanged,
}: {
  client: CoreClient;
  initial?: SettingsSection;
  onClose(): void;
  onRunBatchTask?(task: BatchTaskSuggestion): void | Promise<void>;
  onAccountChanged?(): void;
}) {
  const [section, setSection] = useState<SettingsSection>(initial);
  const projects = useProjects((s) => s.projects);
  const [picked, setProjectId] = useState("");
  const projectId = projects.some((p) => p.id === picked) ? picked : (projects[0]?.id ?? "");
  const activeProject = projects.find((p) => p.id === projectId);
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    let live = true;
    void client
      .appInfo()
      .then((next) => live && setInfo(next))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [client]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  const picker =
    projects.length > 1 ? <ProjectPicker value={projectId} onChange={setProjectId} /> : null;
  const os = info?.os ?? "macos";
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
      className="fixed inset-0 z-50 flex items-center justify-center bg-ink/30 p-6 backdrop-blur-[2px]"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        data-testid="settings-modal-panel"
        className="anim-rise relative flex h-[84vh] max-h-[920px] w-[82vw] max-w-5xl overflow-hidden rounded-2xl border border-line bg-canvas shadow-[var(--shadow)]"
      >
        <button
          type="button"
          aria-label="Close settings"
          onClick={onClose}
          className="absolute top-4 right-4 z-10 rounded-md p-1.5 text-ink-3 hover:bg-raised hover:text-ink"
        >
          <X size={15} />
        </button>
        <nav
          aria-label="Settings sections"
          className="flex w-[210px] shrink-0 flex-col border-r border-line bg-sunken/70 p-3"
        >
          <p className="px-2.5 pt-1 pb-3 text-[13px] font-semibold tracking-[-0.01em]">Settings</p>
          {SECTIONS.map(({ id, label, Icon }) => (
            <button
              key={id}
              type="button"
              aria-current={section === id ? "page" : undefined}
              onClick={() => setSection(id)}
              className={`mb-0.5 flex items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] transition ${
                section === id
                  ? "bg-surface font-medium text-ink shadow-[0_0_0_1px_var(--line)]"
                  : "text-ink-2 hover:bg-raised hover:text-ink"
              }`}
            >
              <Icon size={14} className={section === id ? "text-accent" : ""} />
              {label}
            </button>
          ))}
          <span className="flex-1" />
          <p className="px-2.5 text-[11px] text-ink-3 tabular-nums">
            Version {info?.version ?? ""}
          </p>
        </nav>
        <div className="min-w-0 flex-1 overflow-y-auto px-8 py-7">
          {section === "account" && (
            <AccountSection client={client} onAccountChanged={onAccountChanged} />
          )}
          {section === "plan" && (
            <CodingPlanPanel client={client} onRunBatchTask={onRunBatchTask} />
          )}
          {section === "ide" && <IdeBootstrapPanel />}
          {section === "ci-runner" && (
            <CiRunnerPanel
              projectId={projectId}
              projectName={activeProject?.name}
              projectRoot={activeProject?.root}
              picker={picker}
            />
          )}
          {section === "integrations" && (
            <ChromeMcpSection client={client} projectId={projectId} os={os} picker={picker} />
          )}
          {section === "agent" && <AgentSection client={client} os={os} projectId={projectId} />}
          {section === "marketing" && <MarketingCoordinatorPanel />}
          {section === "skills" && (
            <SkillsSection client={client} projectId={projectId} picker={picker} />
          )}
          {section === "mcp" && (
            <McpSection client={client} projectId={projectId} picker={picker} />
          )}
          {section === "network" && (
            <NetworkSection client={client} projectId={projectId} picker={picker} />
          )}
          {section === "notifications" && <NotificationsSection client={client} />}
          {section === "diagnostics" && <DiagnosticsSection client={client} />}
          {section === "about" && <AboutSection client={client} info={info} />}
        </div>
      </div>
    </div>
  );
}
