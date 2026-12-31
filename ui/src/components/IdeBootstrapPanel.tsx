import { Check, Copy, Download, ShieldCheck, Terminal, Wrench } from "lucide-react";
import { useMemo, useState } from "react";
import {
  generateBootstrapScript,
  generateToolConfig,
  IDE_TOOL_IDS,
  IDE_TOOL_LIST,
  IDE_TOOL_SPECS,
  TI_API_KEY_ENV,
  TI_DEFAULT_BASE_URL,
  TI_DEFAULT_MODEL,
  type IdeToolId,
} from "../lib/ideBootstrap";

export interface IdeBootstrapPanelProps {
  baseUrl?: string;
  model?: string;
  initialTools?: readonly IdeToolId[];
}

/**
 * One-click 7-tool IDE & Agent CLI bootstrapper:
 * lets users pick any combination of Claude Code, Cursor, Continue, Cline,
 * Aider, OpenCode, and Goose, inspect the exact non-destructive config merge,
 * and copy or download an env-only (`TI_API_KEY`) bash bootstrap script.
 */
export function IdeBootstrapPanel({
  baseUrl = TI_DEFAULT_BASE_URL,
  model = TI_DEFAULT_MODEL,
  initialTools = IDE_TOOL_IDS,
}: IdeBootstrapPanelProps) {
  const [selected, setSelected] = useState<IdeToolId[]>(() =>
    initialTools.length > 0 ? Array.from(new Set(initialTools)) : [...IDE_TOOL_IDS],
  );
  const [activeTool, setActiveTool] = useState<IdeToolId>(initialTools[0] ?? "claude-code");
  const [copiedScript, setCopiedScript] = useState(false);
  const [copiedConfig, setCopiedConfig] = useState(false);

  const options = useMemo(() => ({ baseUrl, model }), [baseUrl, model]);

  const activeConfig = useMemo(
    () => generateToolConfig(activeTool, options),
    [activeTool, options],
  );

  const script = useMemo(
    () => (selected.length > 0 ? generateBootstrapScript(selected, options) : ""),
    [selected, options],
  );

  const toggleTool = (id: IdeToolId) => {
    setSelected((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
    setActiveTool(id);
  };

  const selectAll = () => {
    setSelected([...IDE_TOOL_IDS]);
  };

  const copyScript = async () => {
    if (!script) return;
    try {
      await navigator.clipboard?.writeText(script);
      setCopiedScript(true);
      setTimeout(() => setCopiedScript(false), 2000);
    } catch {
      setCopiedScript(false);
    }
  };

  const copyConfig = async () => {
    try {
      await navigator.clipboard?.writeText(activeConfig.preview);
      setCopiedConfig(true);
      setTimeout(() => setCopiedConfig(false), 2000);
    } catch {
      setCopiedConfig(false);
    }
  };

  const downloadScript = () => {
    if (!script) return;
    const blob = new Blob([script], { type: "text/x-shellscript;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "texas-inference-bootstrap.sh";
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div className="space-y-5" data-testid="ide-bootstrap-panel">
      <header>
        <div className="flex items-center gap-2">
          <Wrench size={16} className="text-accent" />
          <h2 className="text-[17px] font-semibold tracking-[-0.015em]">
            IDE &amp; Agent CLI bootstrap
          </h2>
        </div>
        <p className="mt-1 max-w-[580px] text-[12.5px] leading-relaxed text-ink-2">
          Configure all 7 coding tools in one idempotent step. Reads{" "}
          <code className="rounded bg-raised px-1 font-mono text-[11.5px]">{TI_API_KEY_ENV}</code>{" "}
          from your environment only, creates timestamped{" "}
          <code className="rounded bg-raised px-1 font-mono text-[11.5px]">.bak</code> backups, and
          merges JSON/YAML without clobbering unrelated settings.
        </p>
      </header>

      <div className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-sunken/70 px-3.5 py-2.5 text-[11.5px] text-ink-2">
        <ShieldCheck size={14} className="shrink-0 text-ok" />
        <span>Env-only secret ({TI_API_KEY_ENV})</span>
        <span className="text-line-strong">|</span>
        <span>Timestamped .bak backups</span>
        <span className="text-line-strong">|</span>
        <span>Non-destructive JSON/YAML merge</span>
      </div>

      <section aria-label="Supported tools">
        <div className="mb-2 flex items-center justify-between gap-2">
          <h3 className="label-caps">
            Tools ({selected.length} of {IDE_TOOL_LIST.length} selected)
          </h3>
          <button
            type="button"
            onClick={selectAll}
            disabled={selected.length === IDE_TOOL_LIST.length}
            className="text-[12px] font-medium text-accent hover:underline disabled:opacity-40"
          >
            Select all 7
          </button>
        </div>

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          {IDE_TOOL_LIST.map((tool) => {
            const isChecked = selected.includes(tool.id);
            const isActive = activeTool === tool.id;
            return (
              <div
                key={tool.id}
                className={`flex items-start gap-2.5 rounded-xl border px-3 py-2.5 transition ${
                  isActive
                    ? "border-accent bg-surface shadow-[0_0_0_1px_var(--accent)]"
                    : "border-line bg-surface hover:border-line-strong"
                }`}
              >
                <input
                  type="checkbox"
                  aria-label={`Include ${tool.name}`}
                  checked={isChecked}
                  onChange={() => toggleTool(tool.id)}
                  className="mt-0.5 h-3.5 w-3.5 accent-[var(--accent)]"
                />
                <button
                  type="button"
                  onClick={() => setActiveTool(tool.id)}
                  className="min-w-0 flex-1 text-left"
                >
                  <div className="flex items-center gap-1.5">
                    <span className="text-[12.5px] font-semibold text-ink">{tool.name}</span>
                    <span className="rounded bg-raised px-1.5 py-0.5 font-mono text-[10px] uppercase text-ink-3">
                      {tool.format}
                    </span>
                  </div>
                  <p className="mt-0.5 truncate font-mono text-[11px] text-ink-3">
                    {tool.configPath}
                  </p>
                </button>
              </div>
            );
          })}
        </div>
      </section>

      <section
        aria-label={`${IDE_TOOL_SPECS[activeTool].name} config preview`}
        className="rounded-xl border border-line bg-surface p-3.5"
      >
        <div className="mb-2 flex items-center justify-between gap-2">
          <div>
            <p className="text-[12.5px] font-semibold text-ink">
              {activeConfig.tool.name} config patch
            </p>
            <p className="text-[11.5px] text-ink-3">{activeConfig.tool.summary}</p>
          </div>
          <button
            type="button"
            onClick={() => void copyConfig()}
            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-line-strong bg-surface px-2.5 py-1 text-[11.5px] font-medium text-ink hover:border-ink-3"
          >
            {copiedConfig ? <Check size={12} className="text-ok" /> : <Copy size={12} />}
            {copiedConfig ? "Copied" : "Copy config"}
          </button>
        </div>
        <pre className="max-h-[180px] overflow-auto rounded-lg border border-line bg-sunken p-3 font-mono text-[11.5px] leading-relaxed text-ink">
          <code>{activeConfig.preview}</code>
        </pre>
      </section>

      <section
        aria-label="Bootstrap script"
        className="rounded-xl border border-line bg-surface p-3.5"
      >
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-1.5">
            <Terminal size={14} className="text-accent" />
            <span className="text-[12.5px] font-semibold text-ink">
              One-click bash bootstrap script
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={selected.length === 0}
              onClick={() => void copyScript()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90 disabled:opacity-40"
            >
              {copiedScript ? <Check size={12} /> : <Copy size={12} />}
              {copiedScript ? "Copied script" : "Copy bootstrap script"}
            </button>
            <button
              type="button"
              disabled={selected.length === 0}
              onClick={downloadScript}
              className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium text-ink hover:border-ink-3 disabled:opacity-40"
            >
              <Download size={12} />
              Download .sh
            </button>
          </div>
        </div>
        {selected.length === 0 ? (
          <p className="rounded-lg border border-dashed border-line-strong px-3 py-4 text-center text-[12px] text-ink-3">
            Select at least one tool above to generate the bootstrap script.
          </p>
        ) : (
          <pre
            data-testid="bootstrap-script-preview"
            className="max-h-[220px] overflow-auto rounded-lg border border-line bg-term p-3 font-mono text-[11px] leading-relaxed text-term-ink"
          >
            <code>{script}</code>
          </pre>
        )}
      </section>
    </div>
  );
}
