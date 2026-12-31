import { AlertTriangle, Check, Copy, Sparkles } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { CoreClient } from "../core/client";
import {
  analyzeContextFile,
  compactContextFile,
  CONTEXT_ROT_BENCHMARK_NOTE,
  type ContextCompactionProposal,
} from "../lib/contextOptimizer";
import { Spinner } from "./ui";

export interface ContextOptimizerCardProps {
  client: CoreClient | null;
  projectId: string;
}

interface LoadedContextState {
  projectId: string;
  file: { filename: string; content: string } | null;
}

const CANDIDATE_FILES = ["CLAUDE.md", "AGENTS.md"] as const;

/**
 * Analyzes the active workspace's `CLAUDE.md` / `AGENTS.md` for context rot
 * and provides a 1-click "Optimize Me" compaction preview (< 80 lines).
 */
export function ContextOptimizerCard({ client, projectId }: ContextOptimizerCardProps) {
  const [loaded, setLoaded] = useState<LoadedContextState | null>(null);
  const [proposalState, setProposalState] = useState<{
    projectId: string;
    data: ContextCompactionProposal;
  } | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!client || !projectId) return;
    let live = true;
    void (async () => {
      for (const filename of CANDIDATE_FILES) {
        try {
          const content = await client.readFile(projectId, filename);
          if (!live) return;
          if (content !== null) {
            setLoaded({ projectId, file: { filename, content } });
            return;
          }
        } catch {
          // Try next candidate file.
        }
      }
      if (live) {
        setLoaded({ projectId, file: null });
      }
    })();
    return () => {
      live = false;
    };
  }, [client, projectId]);

  const loading = Boolean(client && projectId && loaded?.projectId !== projectId);
  const activeFile = loaded && loaded.projectId === projectId ? loaded.file : null;
  const proposal =
    proposalState && proposalState.projectId === projectId ? proposalState.data : null;
  const analysis = useMemo(
    () => (activeFile ? analyzeContextFile(activeFile.content, activeFile.filename) : null),
    [activeFile],
  );

  const handleOptimize = () => {
    if (!activeFile) return;
    setProposalState({ projectId, data: compactContextFile(activeFile.content) });
    setCopied(false);
  };

  const handleCopy = async () => {
    if (!proposal) return;
    try {
      await navigator.clipboard?.writeText(proposal.compacted);
    } catch {
      // Clipboard may be unavailable in headless contexts.
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  const badgeTone =
    analysis?.severity === "critical"
      ? "bg-bad-soft text-bad"
      : analysis?.severity === "warning"
        ? "bg-amber-soft text-amber"
        : "bg-ok-soft text-ok";

  return (
    <section
      aria-label="Context optimization"
      data-testid="context-optimizer-card"
      className="mt-6 rounded-xl border border-line bg-surface p-4"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Sparkles size={14} className="text-accent" />
            <h3 className="text-[13px] font-semibold text-ink">
              Instruction Context Optimizer (CLAUDE.md / AGENTS.md)
            </h3>
            {analysis && (
              <span
                data-testid="context-rot-badge"
                className={`rounded-full px-2 py-0.5 text-[10.5px] font-semibold tabular-nums ${badgeTone}`}
              >
                {analysis.headline}
              </span>
            )}
          </div>
          <p className="mt-1 text-[12px] leading-relaxed text-ink-3">
            {CONTEXT_ROT_BENCHMARK_NOTE}
          </p>
        </div>

        <button
          type="button"
          disabled={!activeFile || loading}
          onClick={handleOptimize}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas transition hover:opacity-90 disabled:opacity-40"
        >
          {loading ? <Spinner size={11} /> : <Sparkles size={12} />}
          Optimize Me
        </button>
      </div>

      {!loading && !activeFile && (
        <p className="mt-3 rounded-lg border border-dashed border-line-strong px-3 py-2.5 text-[12px] text-ink-3">
          No <code className="font-mono text-[11px]">CLAUDE.md</code> or{" "}
          <code className="font-mono text-[11px]">AGENTS.md</code> found in the active project root.
        </p>
      )}

      {analysis && analysis.severity !== "healthy" && (
        <p className="mt-2.5 flex items-center gap-1.5 text-[12px] text-amber">
          <AlertTriangle size={13} className="shrink-0" />
          <code className="font-mono text-[11px]">{analysis.filename}</code> is {analysis.lineCount}{" "}
          lines (~{analysis.estimatedTokens.toLocaleString()} tokens). Click{" "}
          <strong>Optimize Me</strong> to preview a strict &lt; 80-line imperative compaction.
        </p>
      )}

      {proposal && activeFile && (
        <div
          data-testid="context-compaction-preview"
          className="mt-3.5 space-y-2.5 rounded-lg border border-line bg-sunken/70 p-3"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-[12px] font-semibold text-ink tabular-nums">
              Compaction proposal for{" "}
              <code className="font-mono text-[11.5px]">{activeFile.filename}</code>:{" "}
              {proposal.originalLines} → {proposal.compactedLines} lines (
              {proposal.tokenReductionPct}% token reduction)
            </p>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => void handleCopy()}
                className="inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11px] font-medium text-ink hover:border-ink-3"
              >
                {copied ? <Check size={11} className="text-ok" /> : <Copy size={11} />}
                {copied ? "Copied" : "Copy compacted"}
              </button>
              <button
                type="button"
                onClick={() => setProposalState(null)}
                className="rounded-md border border-line-strong bg-surface px-2 py-1 text-[11px] text-ink-2 hover:text-ink"
              >
                Dismiss
              </button>
            </div>
          </div>
          <pre
            data-testid="context-compacted-text"
            className="max-h-[220px] overflow-auto rounded-md border border-line bg-canvas p-2.5 font-mono text-[11px] leading-relaxed whitespace-pre-wrap text-ink"
          >
            {proposal.compacted}
          </pre>
        </div>
      )}
    </section>
  );
}
