import { Check, Copy, ExternalLink, FolderOpen, FolderPlus, KeyRound, Server } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { CoreError, type CoreClient } from "../core/client";
import type { ConnectLocalServerResult, OAuthStartResult, ProjectMeta } from "../core/types.gen";
import { BrandMark, Spinner } from "./ui";

/** The privacy line of spec 10.1, word for word. */
export const PRIVACY_TEXT =
  "Chats and files stay on this computer, or wherever you sync your project folders. Texas Inference never stores your chats on its servers. Prompts go to the Texas Inference API over HTTPS.";

export type PlatformOs = "macos" | "windows" | "other";

export function detectPlatformOs(appOs?: string | null): PlatformOs {
  const raw = (appOs ?? "").trim().toLowerCase();
  if (raw === "macos" || raw === "darwin") return "macos";
  if (raw === "windows" || raw === "win32") return "windows";
  if (raw.length > 0) return "other";
  if (typeof navigator !== "undefined") {
    const nav = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`.toLowerCase();
    if (nav.includes("win")) return "windows";
    if (nav.includes("mac")) return "macos";
  }
  return "other";
}

export function unsignedBuildNotice(os: PlatformOs): string {
  if (os === "macos") {
    return "This is an unsigned test build. macOS may ask for keychain access after each update.";
  }
  if (os === "windows") {
    return "This is an unsigned test build. Windows may prompt for credential access after each update.";
  }
  return "This is an unsigned test build. Your OS may ask for credential access after each update.";
}

/** Spec 10.1's key errors, by the core's message. */
export function keyErrorText(err: unknown, os: PlatformOs = detectPlatformOs()): string {
  const text = err instanceof CoreError || err instanceof Error ? err.message : String(err);
  const lower = text.toLowerCase();
  if (lower.includes("reject") || lower.includes("401") || lower.includes("invalid")) {
    return "The API rejected this key. Check it and paste it again.";
  }
  if (lower.includes("reach") || lower.includes("network") || lower.includes("connect")) {
    return "Cannot reach the Texas Inference API. Check your connection and try again.";
  }
  if (lower.includes("denied")) {
    if (os === "macos") {
      return "Keychain access was denied. This can happen after an update: allow access when macOS asks, then try again.";
    }
    if (os === "windows") {
      return "Credential access was denied. This can happen after an update: allow access when Windows asks, then try again.";
    }
    return "Credential access was denied. This can happen after an update: allow access when your OS asks, then try again.";
  }
  if (lower.includes("keychain") || lower.includes("unavailable")) {
    return "The system keychain is not available, so the key cannot be stored safely.";
  }
  return text;
}

function Step({
  n,
  title,
  done,
  active,
  icon,
  children,
}: {
  n: number;
  title: string;
  done: boolean;
  active: boolean;
  icon: ReactNode;
  children: ReactNode;
}) {
  return (
    <li
      aria-label={title}
      aria-disabled={!active && !done}
      className={`rounded-xl border p-4 transition ${
        active
          ? "border-line bg-surface shadow-card"
          : done
            ? "border-line bg-surface/70"
            : "border-line bg-surface/50 opacity-60"
      }`}
    >
      <div className="mb-2.5 flex items-center gap-2">
        <span
          className={`flex h-5 w-5 items-center justify-center rounded-full text-[11px] font-bold ${
            done
              ? "bg-ok text-white"
              : active
                ? "bg-accent text-accent-ink"
                : "bg-raised text-ink-2"
          }`}
        >
          {done ? <Check size={12} strokeWidth={3} /> : n}
        </span>
        <span className="text-[13px] font-semibold">{title}</span>
        <span className="ml-auto text-ink-3">{icon}</span>
      </div>
      {children}
    </li>
  );
}

/**
 * First run (spec 10.1): the welcome, the API key (validated against the
 * API, then stored in the keychain by the core), and the first project
 * (created in a folder the user picks with a native picker, or an existing
 * folder opened after a native confirm). The project step opens only after
 * the key is saved.
 */
export function FirstRun({
  client,
  onDone,
}: {
  client: CoreClient | null;
  onDone?(project: ProjectMeta): void;
}) {
  const [keySaved, setKeySaved] = useState(false);
  const [authMode, setAuthMode] = useState<"cloud" | "local">("cloud");
  const [key, setKey] = useState("");
  const [localUrl, setLocalUrl] = useState("http://127.0.0.1:8001/v1");
  const [localKey, setLocalKey] = useState("");
  const [connectedLocal, setConnectedLocal] = useState<ConnectLocalServerResult | null>(null);
  const [oauthPending, setOauthPending] = useState<OAuthStartResult | null>(null);
  const [oauthCopied, setOauthCopied] = useState(false);
  const [keyBusy, setKeyBusy] = useState(false);
  const [keyError, setKeyError] = useState<string | null>(null);
  const [platformOs, setPlatformOs] = useState<PlatformOs>(() => detectPlatformOs());
  const [folder, setFolder] = useState<string>("");
  const [name, setName] = useState("My first project");
  const [projectBusy, setProjectBusy] = useState(false);
  const [projectError, setProjectError] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const pendingSessionRef = useRef<string | null>(null);
  const authModeRef = useRef<"cloud" | "local">("cloud");

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const sid = pendingSessionRef.current;
      pendingSessionRef.current = null;
      if (sid && client) {
        void client.oauthCancel(sid).catch(() => {});
      }
    };
  }, [client]);

  useEffect(() => {
    if (!client) return;
    void client
      .appStatus()
      .then((s) => {
        setKeySaved(s.apiKeySet);
        if (s.localEndpoint) {
          setConnectedLocal({
            baseUrl: s.localEndpoint,
            models: s.model ? [s.model] : [],
            activeModel: s.model,
          });
        }
        setFolder((f) => f || s.projectsFolder);
      })
      .catch(() => {});
    void client
      .appInfo()
      .then((info) => {
        if (mountedRef.current) setPlatformOs(detectPlatformOs(info.os));
      })
      .catch(() => {});
  }, [client]);

  const saveKey = async () => {
    if (!client || !key.trim()) return;
    setKeyBusy(true);
    setKeyError(null);
    try {
      await client.setApiKey(key.trim());
      setKey("");
      setConnectedLocal(null);
      setKeySaved(true);
    } catch (err) {
      setKeyError(keyErrorText(err, platformOs));
    } finally {
      setKeyBusy(false);
    }
  };

  const connectLocal = async () => {
    if (!client || !localUrl.trim()) return;
    setKeyBusy(true);
    setKeyError(null);
    try {
      const result = await client.connectLocalServer(
        localUrl.trim(),
        localKey.trim() ? localKey.trim() : null,
      );
      setLocalKey("");
      setConnectedLocal(result);
      setKeySaved(true);
    } catch (err) {
      setKeyError(err instanceof Error ? err.message : String(err));
    } finally {
      setKeyBusy(false);
    }
  };

  const signInWithCloud = async () => {
    if (!client || keyBusy || pendingSessionRef.current) return;
    setKeyBusy(true);
    setKeyError(null);
    setOauthCopied(false);
    try {
      const started = await client.oauthStart();
      if (!mountedRef.current || authModeRef.current !== "cloud") {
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
      setConnectedLocal(null);
      setKeySaved(true);
    } catch (err) {
      pendingSessionRef.current = null;
      if (!mountedRef.current) return;
      setOauthPending(null);
      if (!(err instanceof CoreError && err.code === "cancelled")) {
        setKeyError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) {
        setKeyBusy(false);
      }
    }
  };

  const cancelOAuth = async () => {
    const sid = pendingSessionRef.current ?? oauthPending?.sessionId ?? null;
    pendingSessionRef.current = null;
    setOauthPending(null);
    if (client && sid) {
      await client.oauthCancel(sid).catch(() => {});
    }
  };

  const copyOAuthUrl = async () => {
    if (!oauthPending) return;
    try {
      await navigator.clipboard.writeText(oauthPending.authorizeUrl);
      setOauthCopied(true);
    } catch {
      // Clipboard may be unavailable in restricted contexts; URL remains selectable.
    }
  };

  const finish = async (make: () => Promise<ProjectMeta>) => {
    setProjectBusy(true);
    setProjectError(null);
    try {
      onDone?.(await make());
    } catch (err) {
      if (!(err instanceof CoreError && err.code === "cancelled")) {
        setProjectError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setProjectBusy(false);
    }
  };

  const chooseLocation = async () => {
    const picked = await client?.pickFolder();
    if (picked) setFolder(picked);
  };

  const openFolder = () =>
    void finish(async () => {
      const picked = await client?.pickFolder();
      if (!picked || !client) throw new CoreError("cancelled", "Cancelled.");
      return client.openProject(picked);
    });

  return (
    <div
      data-testid="first-run-container"
      className="flex h-screen w-screen flex-col overflow-y-auto bg-canvas px-8 pt-10 pb-8 text-ink"
    >
      <div className="m-auto w-full max-w-[480px]">
        <div className="mb-8 flex flex-col items-center text-center">
          <div className="mb-5">
            <BrandMark size={56} />
          </div>
          <h1 className="text-[22px] font-semibold tracking-[-0.02em]">
            Welcome to Texas Inference
          </h1>
          <p className="mt-3 text-[13px] leading-relaxed text-ink-2">{PRIVACY_TEXT}</p>
          <p className="mt-3 rounded-md border border-amber-line/60 bg-amber-soft px-3 py-1.5 text-[12px] text-amber">
            {unsignedBuildNotice(platformOs)}
          </p>
        </div>

        <ol className="space-y-3">
          <Step
            n={1}
            title="API key"
            done={keySaved}
            active={!keySaved}
            icon={authMode === "local" ? <Server size={14} /> : <KeyRound size={14} />}
          >
            {keySaved ? (
              <p className="text-[12.5px] text-ok">
                {connectedLocal
                  ? `Connected to ${connectedLocal.baseUrl}${connectedLocal.activeModel ? ` (${connectedLocal.activeModel})` : ""}.`
                  : "Key validated and saved in the keychain."}
              </p>
            ) : (
              <>
                <div
                  role="tablist"
                  aria-label="Connection mode"
                  className="mb-3 grid grid-cols-2 gap-1 rounded-lg border border-line bg-raised/70 p-0.5"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={authMode === "cloud"}
                    onClick={() => {
                      authModeRef.current = "cloud";
                      setAuthMode("cloud");
                      setKeyError(null);
                    }}
                    className={`rounded-md px-2 py-1 text-[11.5px] font-medium transition ${
                      authMode === "cloud"
                        ? "bg-surface text-ink shadow-[0_1px_2px_rgb(40_30_10/10%),0_0_0_1px_var(--line)]"
                        : "text-ink-3 hover:text-ink"
                    }`}
                  >
                    Texas Inference API
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={authMode === "local"}
                    onClick={() => {
                      authModeRef.current = "local";
                      setAuthMode("local");
                      setKeyError(null);
                      void cancelOAuth();
                    }}
                    className={`rounded-md px-2 py-1 text-[11.5px] font-medium transition ${
                      authMode === "local"
                        ? "bg-surface text-ink shadow-[0_1px_2px_rgb(40_30_10/10%),0_0_0_1px_var(--line)]"
                        : "text-ink-3 hover:text-ink"
                    }`}
                  >
                    Connect to Local / GPU Server (127.0.0.1)
                  </button>
                </div>

                {authMode === "cloud" ? (
                  <>
                    <div className="mb-3">
                      <button
                        type="button"
                        disabled={keyBusy || !client}
                        onClick={() => void signInWithCloud()}
                        className="inline-flex w-full items-center justify-center gap-2 rounded-lg bg-accent px-3.5 py-2 text-[12.5px] font-medium text-accent-ink transition hover:opacity-90 disabled:opacity-50"
                      >
                        {oauthPending ? <Spinner size={12} /> : <ExternalLink size={13} />}
                        {oauthPending
                          ? "Waiting for browser sign-in..."
                          : "Sign in with Texas Inference"}
                      </button>
                      {oauthPending && (
                        <div className="mt-2 rounded-lg border border-line bg-canvas p-2.5 text-[11.5px]">
                          <p className="text-ink-2">
                            {oauthPending.browserOpened
                              ? "Finish signing in with your browser, or copy the link below:"
                              : "Could not open your browser automatically. Copy this link to sign in:"}
                          </p>
                          <div className="mt-1.5 flex items-center gap-1.5">
                            <code
                              data-testid="oauth-authorize-url"
                              className="min-w-0 flex-1 truncate rounded bg-sunken px-2 py-1 font-mono text-[11px] text-ink-2 select-all"
                              title={oauthPending.authorizeUrl}
                            >
                              {oauthPending.authorizeUrl}
                            </code>
                            <button
                              type="button"
                              onClick={() => void copyOAuthUrl()}
                              className="inline-flex shrink-0 items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11px] font-medium text-ink"
                            >
                              <Copy size={11} />
                              {oauthCopied ? "Copied" : "Copy link"}
                            </button>
                            <button
                              type="button"
                              onClick={() => void cancelOAuth()}
                              className="shrink-0 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11px] text-ink-2 hover:text-ink"
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                    <div className="mb-2.5 flex items-center gap-2 text-[11px] text-ink-3">
                      <span className="h-px flex-1 bg-line" />
                      <span>or paste an API key</span>
                      <span className="h-px flex-1 bg-line" />
                    </div>
                    <label className="sr-only" htmlFor="api-key">
                      Paste your Texas Inference API key
                    </label>
                    <input
                      id="api-key"
                      type="password"
                      autoComplete="off"
                      value={key}
                      onChange={(e) => setKey(e.target.value)}
                      onKeyDown={(e) => e.key === "Enter" && void saveKey()}
                      placeholder="Paste your Texas Inference API key"
                      className="w-full rounded-lg border border-line-strong bg-canvas px-3 py-2 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
                    />
                    {keyError && (
                      <p role="alert" className="mt-2 text-[12px] leading-relaxed text-bad">
                        {keyError}
                      </p>
                    )}
                    <div className="mt-2.5 flex items-center justify-between">
                      <span className="text-[11.5px] text-ink-3">
                        Stored in the system keychain.
                      </span>
                      <button
                        type="button"
                        disabled={keyBusy || !key.trim()}
                        onClick={() => void saveKey()}
                        className="inline-flex items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12.5px] font-medium text-canvas disabled:opacity-50"
                      >
                        {keyBusy && <Spinner size={11} />}
                        {keyBusy ? "Checking the key" : "Validate and save"}
                      </button>
                    </div>
                  </>
                ) : (
                  <div className="space-y-2.5">
                    <div>
                      <label className="mb-1 block text-[11.5px] text-ink-3" htmlFor="local-url">
                        Loopback Base URL
                      </label>
                      <input
                        id="local-url"
                        type="text"
                        autoComplete="off"
                        value={localUrl}
                        onChange={(e) => setLocalUrl(e.target.value)}
                        onKeyDown={(e) => e.key === "Enter" && void connectLocal()}
                        placeholder="http://127.0.0.1:8001/v1"
                        className="w-full rounded-lg border border-line-strong bg-canvas px-3 py-2 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11.5px] text-ink-3" htmlFor="local-key">
                        Bearer API Key (optional)
                      </label>
                      <input
                        id="local-key"
                        type="password"
                        autoComplete="off"
                        value={localKey}
                        onChange={(e) => setLocalKey(e.target.value)}
                        onKeyDown={(e) => e.key === "Enter" && void connectLocal()}
                        placeholder="Optional Bearer API key (stored in keychain)"
                        className="w-full rounded-lg border border-line-strong bg-canvas px-3 py-2 font-mono text-[12.5px] outline-none placeholder:font-sans placeholder:text-ink-3 focus:border-accent"
                      />
                    </div>
                    {keyError && (
                      <p role="alert" className="text-[12px] leading-relaxed text-bad">
                        {keyError}
                      </p>
                    )}
                    <div className="flex items-center justify-between pt-0.5">
                      <span className="text-[11.5px] text-ink-3">
                        Literal 127.0.0.1 or [::1] only.
                      </span>
                      <button
                        type="button"
                        disabled={keyBusy || !localUrl.trim()}
                        onClick={() => void connectLocal()}
                        className="inline-flex items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12.5px] font-medium text-canvas disabled:opacity-50"
                      >
                        {keyBusy && <Spinner size={11} />}
                        {keyBusy ? "Connecting..." : "Connect and verify"}
                      </button>
                    </div>
                  </div>
                )}
              </>
            )}
          </Step>

          <Step
            n={2}
            title="Project"
            done={false}
            active={keySaved}
            icon={<FolderPlus size={14} />}
          >
            <fieldset disabled={!keySaved || projectBusy} className="space-y-3">
              <div className="rounded-lg border border-line p-3">
                <p className="mb-2 flex items-center gap-1.5 text-[12.5px] font-medium">
                  <FolderPlus size={14} className="text-accent" />
                  Create a new project
                </p>
                <label className="mb-1 block text-[11.5px] text-ink-3" htmlFor="project-name">
                  Name
                </label>
                <input
                  id="project-name"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  className="w-full rounded-lg border border-line-strong bg-canvas px-3 py-1.5 text-[12.5px] outline-none focus:border-accent"
                />
                <p className="mt-2 mb-1 text-[11.5px] text-ink-3">Location</p>
                <div className="flex items-center gap-2">
                  <code
                    data-testid="project-location"
                    className="min-w-0 flex-1 truncate rounded-md bg-sunken px-2 py-1.5 font-mono text-[11.5px] text-ink-2"
                    title={folder}
                  >
                    {folder || "Choose a folder"}
                  </code>
                  <button
                    type="button"
                    onClick={() => void chooseLocation()}
                    className="shrink-0 rounded-lg border border-line-strong bg-surface px-2.5 py-1.5 text-[12px] font-medium"
                  >
                    Choose
                  </button>
                </div>
                <button
                  type="button"
                  disabled={!name.trim() || !folder}
                  onClick={() =>
                    void finish(async () => {
                      if (!client) throw new CoreError("no_core", "The app is still starting.");
                      return client.createProject(folder, name.trim());
                    })
                  }
                  className="mt-3 inline-flex items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12.5px] font-medium text-canvas disabled:opacity-50"
                >
                  {projectBusy && <Spinner size={11} />}
                  Create project
                </button>
              </div>
              <button
                type="button"
                onClick={openFolder}
                className="flex w-full items-center gap-2.5 rounded-lg border border-line px-3 py-2.5 text-left hover:border-ink-3"
              >
                <FolderOpen size={15} className="shrink-0 text-ink-2" />
                <span className="text-[12.5px] font-medium">Open a folder</span>
                <span className="ml-auto text-[11px] text-ink-3">
                  We recommend an Obsidian vault.
                </span>
              </button>
            </fieldset>
            {projectError && (
              <p role="alert" className="mt-2 text-[12px] leading-relaxed text-bad">
                {projectError}
              </p>
            )}
          </Step>
        </ol>
      </div>
    </div>
  );
}
