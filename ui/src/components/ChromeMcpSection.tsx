import { Check, Copy, Globe, RefreshCw, Terminal } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { CoreError, type CoreClient } from "../core/client";
import {
  CHROME_MCP_DEFAULT_PORT,
  CHROME_MCP_SERVER_NAME,
  chromeLaunchCommand,
  chromeMcpServerSpec,
  probeChromeDebugPort,
  type ChromeProbeFn,
  type ChromeProbeResult,
} from "../lib/chromeMcp";
import { useUi } from "../stores/ui";
import { Spinner, Toggle } from "./ui";

export interface ChromeMcpSectionProps {
  client: CoreClient;
  projectId: string;
  os: string;
  picker?: ReactNode;
  /** Optional probe override for deterministic tests. */
  probeFn?: ChromeProbeFn;
}

export function ChromeMcpSection({
  client,
  projectId,
  os,
  picker,
  probeFn,
}: ChromeMcpSectionProps) {
  const persistedEnabled = useUi((s) => s.chromeMcpEnabled);
  const setChromeMcpEnabled = useUi((s) => s.setChromeMcpEnabled);
  const [syncedState, setSyncedState] = useState<{ projectId: string; enabled: boolean } | null>(
    null,
  );
  const [busy, setBusy] = useState(false);
  const [testing, setTesting] = useState(false);
  const [probe, setProbe] = useState<ChromeProbeResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const port = CHROME_MCP_DEFAULT_PORT;
  const launchCmd = chromeLaunchCommand(os, port);
  const spec = chromeMcpServerSpec(port);

  useEffect(() => {
    if (!projectId) return;
    let live = true;
    void client
      .mcpList(projectId)
      .then((servers) => {
        if (!live) return;
        const active = servers.some((s) => s.name === CHROME_MCP_SERVER_NAME && s.enabled);
        setSyncedState({ projectId, enabled: active });
        setChromeMcpEnabled(active);
      })
      .catch((err: unknown) => {
        if (live) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      live = false;
    };
  }, [client, projectId, setChromeMcpEnabled]);

  const hasProject = Boolean(projectId);
  const syncing = hasProject && syncedState?.projectId !== projectId;
  const enabled = hasProject
    ? syncedState?.projectId === projectId
      ? syncedState.enabled
      : persistedEnabled
    : false;

  const handleToggle = async (next: boolean) => {
    if (!projectId || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (next) {
        await client.mcpAdd(projectId, spec.name, spec.command, spec.args, {});
      } else {
        await client.mcpRemove(projectId, CHROME_MCP_SERVER_NAME);
      }
      setSyncedState({ projectId, enabled: next });
      setChromeMcpEnabled(next);
      if (!next) {
        setProbe(null);
      }
    } catch (err: unknown) {
      if (!(err instanceof CoreError && err.code === "cancelled")) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setBusy(false);
    }
  };

  const handleTest = async () => {
    if (testing) return;
    setTesting(true);
    setError(null);
    try {
      const result = probeFn ? await probeFn(port) : await probeChromeDebugPort(client, port);
      setProbe(result);
    } catch (err: unknown) {
      setProbe({
        connected: false,
        detail: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setTesting(false);
    }
  };

  const copyCommand = async () => {
    try {
      await navigator.clipboard?.writeText(launchCmd);
    } catch {
      // Clipboard may be unavailable in headless contexts.
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  const statusTone = probe?.connected
    ? "bg-ok"
    : probe && !probe.connected
      ? "bg-amber-line"
      : enabled
        ? "bg-accent"
        : "bg-line-strong";
  const statusLabel = testing
    ? "Testing connection..."
    : probe?.connected
      ? "Connected"
      : probe && !probe.connected
        ? "Remote debugging not enabled"
        : enabled
          ? "Configured (not tested)"
          : "Disconnected";

  return (
    <div className="space-y-5" data-testid="chrome-mcp-section">
      <header className="space-y-1">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Globe size={16} className="text-accent" />
            <h2 className="text-[17px] font-semibold tracking-[-0.015em]">
              Integrations &amp; Browser
            </h2>
          </div>
          {picker}
        </div>
        <p className="max-w-[600px] text-[12.5px] leading-relaxed text-ink-2">
          Attach your live Chrome session over the local Chrome DevTools MCP bridge (
          <code className="font-mono text-[11.5px]">chrome-devtools-mcp</code>) so agents can
          inspect console logs, network requests, and DOM state in real time.
        </p>
      </header>

      <section
        aria-label="Chrome DevTools MCP bridge"
        className="rounded-xl border border-line bg-surface p-4"
      >
        <div className="flex items-start justify-between gap-6">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <p className="text-[13.5px] font-semibold text-ink">Connect my Chrome</p>
              <span
                data-testid="chrome-mcp-status"
                className="inline-flex items-center gap-1.5 rounded-full border border-line bg-canvas px-2 py-0.5 text-[11px] font-medium text-ink-2"
              >
                <span className={`h-1.5 w-1.5 rounded-full ${statusTone}`} />
                {statusLabel}
              </span>
            </div>
            <p className="mt-1 text-[12px] leading-relaxed text-ink-3">
              {hasProject ? (
                <>
                  Registers <code className="font-mono text-[11px]">{spec.name}</code> pointing to{" "}
                  <code className="font-mono text-[11px]">http://127.0.0.1:{port}</code>. No browser
                  cookies or passwords are sent to Texas Inference servers.
                </>
              ) : (
                "Select a project first to attach Chrome DevTools MCP."
              )}
            </p>
          </div>
          <div className="shrink-0 pt-0.5">
            <Toggle
              label="Connect my Chrome"
              on={enabled}
              disabled={!hasProject || busy || syncing}
              onChange={(next) => void handleToggle(next)}
            />
          </div>
        </div>

        <div className="mt-3.5 flex flex-wrap items-center gap-2 border-t border-line pt-3">
          <button
            type="button"
            disabled={testing}
            onClick={() => void handleTest()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-canvas px-3 py-1.5 text-[12px] font-medium text-ink transition hover:border-ink-3 disabled:opacity-50"
          >
            {testing ? <Spinner size={11} /> : <RefreshCw size={12} />}
            Test connection
          </button>
          {probe && (
            <span
              role={probe.connected ? "status" : "alert"}
              className={`text-[12px] ${probe.connected ? "text-ok" : "text-amber"}`}
            >
              {probe.detail}
            </span>
          )}
        </div>

        {error && (
          <p role="alert" className="mt-2 text-[12px] text-bad">
            {error}
          </p>
        )}

        {(!probe || !probe.connected) && (
          <div
            data-testid="chrome-setup-helper"
            className="mt-3.5 rounded-lg border border-line bg-sunken/70 p-3 text-[12px]"
          >
            <div className="flex items-center justify-between gap-2">
              <p className="flex items-center gap-1.5 font-medium text-ink">
                <Terminal size={13} className="text-ink-2" />
                Enable Chrome remote debugging on port {port}
              </p>
              <button
                type="button"
                onClick={() => void copyCommand()}
                className="inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11px] font-medium text-ink hover:border-ink-3"
              >
                {copied ? <Check size={11} className="text-ok" /> : <Copy size={11} />}
                {copied ? "Copied" : "Copy command"}
              </button>
            </div>
            <p className="mt-1 text-[11.5px] leading-relaxed text-ink-3">
              If Chrome remote debugging is not active yet, quit Chrome and launch it with:
            </p>
            <code className="mt-1.5 block overflow-x-auto rounded bg-canvas px-2.5 py-1.5 font-mono text-[11px] text-ink">
              {launchCmd}
            </code>
          </div>
        )}
      </section>
    </div>
  );
}
