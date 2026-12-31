import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  FolderGit2,
  Pencil,
  Plus,
  RefreshCw,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { CoreClient } from "../core/client";
import {
  buildPipelineStatus,
  canApproveDraft,
  coordinateCrossProjectBrief,
  DEFAULT_TREND_SIGNALS,
  formatDraftText,
  runNoSlopQualityGate,
  sanitizeFeedbackText,
  stageShipReceiptDraft,
  X_SINGLE_POST_LIMIT,
  type MarketingChannel,
  type MarketingDraft,
  type PipelineStepStatus,
  type ProjectFolder,
  type TrendSignal,
  type VerifiedShipReceiptInput,
} from "../lib/marketingCoordinator";
import { marketingDraftKey, resolveSeedProjects, useMarketing } from "../stores/marketing";
import { useProjects } from "../stores/projects";

export interface MarketingCoordinatorPanelProps {
  client?: CoreClient | null;
  initialProjects?: ProjectFolder[];
  initialSignals?: TrendSignal[];
  verifiedShips?: VerifiedShipReceiptInput[];
}

function channelLabel(channel: MarketingChannel): string {
  if (channel === "x") return "X";
  if (channel === "linkedin") return "LinkedIn";
  return "Reply";
}

function statusBadge(status: MarketingDraft["status"]): { label: string; className: string } {
  switch (status) {
    case "approved":
      return { label: "Approved", className: "bg-ok-soft text-ok" };
    case "rejected":
      return { label: "Rejected", className: "bg-bad-soft text-bad" };
    case "pending_review":
      return { label: "Pending review", className: "bg-amber-soft text-amber" };
    case "draft":
    default:
      return { label: "Needs revision", className: "bg-bad-soft text-bad" };
  }
}

function pipelineBadgeStyle(state: PipelineStepStatus["state"]): string {
  switch (state) {
    case "done":
      return "border-ok/30 bg-ok-soft/60 text-ok";
    case "waiting_human":
      return "border-amber-line bg-amber-soft text-amber";
    case "blocked":
      return "border-bad/35 bg-bad-soft text-bad";
    case "idle":
    default:
      return "border-line bg-sunken text-ink-3";
  }
}

function DraftStagingCard({
  draft,
  projectName,
  onApprove,
  onReject,
  onRevise,
  onEditingChange,
}: {
  draft: MarketingDraft;
  projectName: string;
  onApprove(id: string): void;
  onReject(id: string): void;
  onRevise(id: string, patch: { hook: string; body: string; isThread?: boolean }): void;
  onEditingChange?(editing: boolean): void;
}) {
  const [editing, setEditing] = useState(false);
  const [hookInput, setHookInput] = useState(draft.hook);
  const [bodyInput, setBodyInput] = useState(draft.body);
  const [threadInput, setThreadInput] = useState(Boolean(draft.isThread));
  const [copied, setCopied] = useState(false);

  const liveReport = useMemo(() => {
    if (!editing) return draft.qualityReport;
    return runNoSlopQualityGate(formatDraftText({ hook: hookInput, body: bodyInput }), {
      channel: draft.channel,
      isThread: threadInput,
    });
  }, [editing, draft.qualityReport, draft.channel, hookInput, bodyInput, threadInput]);

  const badge = statusBadge(draft.status);
  const approvable = !editing && canApproveDraft(draft) && draft.status !== "approved";

  const startEdit = () => {
    setHookInput(draft.hook);
    setBodyInput(draft.body);
    setThreadInput(Boolean(draft.isThread));
    setEditing(true);
    onEditingChange?.(true);
  };

  const cancelEdit = () => {
    setEditing(false);
    onEditingChange?.(false);
  };

  const saveEdit = () => {
    onRevise(draft.id, {
      hook: hookInput,
      body: bodyInput,
      isThread: draft.channel === "x" ? threadInput : undefined,
    });
    setEditing(false);
    onEditingChange?.(false);
  };

  const handleCopy = async () => {
    const text = formatDraftText(draft);
    try {
      await navigator.clipboard?.writeText(text);
    } catch {
      // Clipboard may be unavailable in headless environments.
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  return (
    <article
      aria-label={`${projectName} ${channelLabel(draft.channel)} draft`}
      className="flex flex-col rounded-xl border border-line bg-surface p-3.5 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <span className="rounded-md bg-raised px-2 py-0.5 text-[11px] font-semibold text-ink">
            {channelLabel(draft.channel)}
          </span>
          <span className="text-[12px] font-medium text-ink">{projectName}</span>
        </div>
        <span className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${badge.className}`}>
          {badge.label}
        </span>
      </div>

      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-canvas px-2.5 py-1.5 text-[11.5px]">
        <div className="flex items-center gap-1.5">
          {liveReport.passed ? (
            <>
              <CheckCircle2 size={13} className="shrink-0 text-ok" />
              <span className="font-medium text-ok">
                Quality Gate: Passed ({liveReport.score}/100)
              </span>
            </>
          ) : (
            <>
              <AlertTriangle size={13} className="shrink-0 text-bad" />
              <span className="font-medium text-bad">
                Quality Gate: Blocked ({liveReport.score}/100)
              </span>
            </>
          )}
        </div>
        <span className="font-mono text-[11px] text-ink-3 tabular-nums">
          {draft.channel === "x" && !(editing ? threadInput : draft.isThread)
            ? `${liveReport.charCount}/${X_SINGLE_POST_LIMIT} chars`
            : `${liveReport.charCount} chars`}
        </span>
      </div>

      {!liveReport.passed && (
        <ul
          aria-label="Quality gate issues"
          className="mt-2 space-y-1 rounded-lg bg-bad-soft px-2.5 py-2 text-[11.5px] text-bad"
        >
          {liveReport.issues.map((issue, idx) => (
            <li key={`${issue.code}-${idx}`}>- {issue.message}</li>
          ))}
        </ul>
      )}

      {editing ? (
        <div data-testid="staging-draft-composer" className="mt-3 w-full space-y-3">
          <label className="block">
            <span className="text-[11.5px] font-medium text-ink-2">Hook</span>
            <input
              type="text"
              aria-label="Draft hook"
              value={hookInput}
              onChange={(e) => setHookInput(e.target.value)}
              className="mt-1 w-full rounded-lg border border-line-strong bg-canvas px-3 py-2 text-[13px] text-ink outline-none focus:border-accent"
            />
          </label>
          <label className="block">
            <span className="text-[11.5px] font-medium text-ink-2">Body</span>
            <textarea
              aria-label="Draft body"
              rows={8}
              value={bodyInput}
              onChange={(e) => setBodyInput(e.target.value)}
              className="mt-1 min-h-[180px] w-full resize-y rounded-lg border border-line-strong bg-canvas px-3 py-2.5 text-[13px] leading-relaxed text-ink outline-none focus:border-accent"
            />
          </label>
          {draft.channel === "x" && (
            <label className="flex items-center gap-2 text-[11.5px] text-ink-2">
              <input
                type="checkbox"
                checked={threadInput}
                onChange={(e) => setThreadInput(e.target.checked)}
              />
              Mark as X thread (allows more than {X_SINGLE_POST_LIMIT} characters)
            </label>
          )}
          <div className="flex items-center gap-2 pt-1">
            <button
              type="button"
              onClick={saveEdit}
              className="inline-flex items-center gap-1 rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90"
            >
              <Check size={12} />
              Save revision
            </button>
            <button
              type="button"
              onClick={cancelEdit}
              className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium text-ink hover:border-ink-3"
            >
              Cancel
            </button>
          </div>
        </div>
      ) : (
        <div className="mt-3 flex-1 space-y-2 text-[12.5px] leading-relaxed text-ink">
          <p className="font-medium">{draft.hook}</p>
          {draft.body && <p className="whitespace-pre-line text-ink-2">{draft.body}</p>}
        </div>
      )}

      {draft.sourceRefs.length > 0 && (
        <p className="mt-3 truncate border-t border-line pt-2 font-mono text-[10.5px] text-ink-3">
          Source: {draft.sourceRefs[0]}
        </p>
      )}

      <div className="mt-3 flex flex-wrap items-center gap-1.5 border-t border-line pt-2.5">
        <button
          type="button"
          disabled={!approvable}
          onClick={() => onApprove(draft.id)}
          className="inline-flex items-center gap-1 rounded-lg bg-ink px-2.5 py-1 text-[12px] font-medium text-canvas transition hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
        >
          <Check size={12} />
          Approve
        </button>
        <button
          type="button"
          disabled={editing || draft.status === "rejected"}
          onClick={() => onReject(draft.id)}
          className="inline-flex items-center gap-1 rounded-lg border border-bad/35 px-2.5 py-1 text-[12px] font-medium text-bad transition hover:bg-bad-soft disabled:cursor-not-allowed disabled:opacity-40"
        >
          <XCircle size={12} />
          Reject
        </button>
        <button
          type="button"
          disabled={editing}
          onClick={startEdit}
          className="inline-flex items-center gap-1 rounded-lg border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium text-ink transition hover:border-ink-3 disabled:opacity-40"
        >
          <Pencil size={12} />
          Edit
        </button>
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="ml-auto inline-flex items-center gap-1 rounded-lg border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium text-ink transition hover:border-ink-3"
        >
          <Copy size={12} />
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
    </article>
  );
}

/**
 * Grokbot-inspired cross-project team and marketing coordinator panel.
 * Synthesizes shipped work across connected folders into X and LinkedIn staging cards
 * behind a deterministic No-Slop Quality Gate and explicit human approval.
 */
export function MarketingCoordinatorPanel({
  client = null,
  initialProjects,
  initialSignals,
  verifiedShips = [],
}: MarketingCoordinatorPanelProps) {
  const realProjects = useProjects((s) => s.projects);
  const initialized = useMarketing((s) => s.initialized);
  const storeProjects = useMarketing((s) => s.projects);
  const storeSignals = useMarketing((s) => s.signals);
  const storeDrafts = useMarketing((s) => s.drafts);
  const ensureInitialized = useMarketing((s) => s.ensureInitialized);
  const storeToggleProject = useMarketing((s) => s.toggleProject);
  const storeAddProjectFolder = useMarketing((s) => s.addProjectFolder);
  const storeSynthesize = useMarketing((s) => s.synthesize);
  const storeApprove = useMarketing((s) => s.approve);
  const storeReject = useMarketing((s) => s.reject);
  const storeRevise = useMarketing((s) => s.revise);

  const [showAddForm, setShowAddForm] = useState(false);
  const [editingDraftCount, setEditingDraftCount] = useState(0);
  const handleEditingChange = (isEditing: boolean) =>
    setEditingDraftCount((count) => Math.max(0, count + (isEditing ? 1 : -1)));
  const [newName, setNewName] = useState("");
  const [newPath, setNewPath] = useState("");
  const [newVoice, setNewVoice] = useState("");
  const [newShipped, setNewShipped] = useState("");

  useEffect(() => {
    ensureInitialized(realProjects, initialProjects, initialSignals);
  }, [ensureInitialized, realProjects, initialProjects, initialSignals]);

  // Synchronous initial snapshot for the very first render before useEffect commits the seed.
  const seed = useMemo(() => {
    if (initialized) return null;
    const { projects: seededProjects } = resolveSeedProjects(realProjects, initialProjects);
    const seededSignals = initialSignals ?? DEFAULT_TREND_SIGNALS;
    return {
      projects: seededProjects,
      signals: seededSignals,
      drafts: coordinateCrossProjectBrief(seededProjects, seededSignals).drafts,
    };
  }, [initialized, realProjects, initialProjects, initialSignals]);

  const projects = useMemo(
    () => (initialized ? storeProjects : (seed?.projects ?? [])),
    [initialized, storeProjects, seed],
  );
  const signals = useMemo(
    () => (initialized ? storeSignals : (seed?.signals ?? DEFAULT_TREND_SIGNALS)),
    [initialized, storeSignals, seed],
  );
  const drafts = useMemo(
    () => (initialized ? storeDrafts : (seed?.drafts ?? [])),
    [initialized, storeDrafts, seed],
  );

  const activeProjects = useMemo(() => projects.filter((p) => p.enabled !== false), [projects]);

  const pipeline = useMemo(
    () => buildPipelineStatus(activeProjects, signals, drafts),
    [activeProjects, signals, drafts],
  );

  const projectMap = useMemo(() => new Map(projects.map((p) => [p.id, p.name])), [projects]);

  const xDrafts = useMemo(() => drafts.filter((d) => d.channel === "x"), [drafts]);
  const linkedInDrafts = useMemo(() => drafts.filter((d) => d.channel === "linkedin"), [drafts]);
  const replyDrafts = useMemo(() => drafts.filter((d) => d.channel === "reply"), [drafts]);

  const withStoreReady = (fn: () => void) => {
    if (!useMarketing.getState().initialized) {
      ensureInitialized(realProjects, initialProjects, initialSignals);
    }
    fn();
  };

  const regenerateBrief = () => {
    withStoreReady(() => storeSynthesize());
  };

  const toggleProject = (id: string) => {
    withStoreReady(() => storeToggleProject(id));
  };

  const addProjectFolder = () => {
    const name = newName.trim();
    const path = newPath.trim();
    if (!name || !path) return;
    withStoreReady(() =>
      storeAddProjectFolder({
        name,
        path,
        brandVoice: newVoice,
        recentShipped: newShipped,
      }),
    );
    setNewName("");
    setNewPath("");
    setNewVoice("");
    setNewShipped("");
    setShowAddForm(false);
  };

  const handleApprove = (id: string) => {
    withStoreReady(() => storeApprove(id));
  };

  const handleReject = (id: string) => {
    withStoreReady(() => storeReject(id));
  };

  const handleRevise = (id: string, patch: { hook: string; body: string; isThread?: boolean }) => {
    withStoreReady(() => storeRevise(id, patch));
  };

  return (
    <div className="space-y-5">
      <header>
        <h2 className="text-[17px] font-semibold tracking-[-0.015em]">Marketing Coordinator</h2>
        <p className="mt-1 max-w-[600px] text-[12.5px] leading-relaxed text-ink-2">
          Coordinates shipped milestones across connected project folders into X and LinkedIn
          drafts. Every draft passes the No-Slop Quality Gate before entering human review.
        </p>
      </header>

      <div
        role="note"
        aria-label="Human-in-the-loop safety gate"
        className="flex items-center gap-2.5 rounded-xl border border-amber-line bg-amber-soft px-3.5 py-2.5 text-[12px] text-amber"
      >
        <ShieldCheck size={15} className="shrink-0" />
        <span>
          Human approval required. Drafts stay in pending review until you approve them and never
          auto-post or send unapproved LinkedIn DMs.
        </span>
      </div>

      {/* Connected project folders strip */}
      <section aria-label="Connected project folders" className="space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="label-caps text-ink-3">Connected project folders</h3>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setShowAddForm((open) => !open)}
              className="inline-flex items-center gap-1 rounded-lg border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium text-ink hover:border-ink-3"
            >
              <Plus size={12} />
              Add project folder
            </button>
            <button
              type="button"
              onClick={regenerateBrief}
              className="inline-flex items-center gap-1 rounded-lg bg-ink px-2.5 py-1 text-[12px] font-medium text-canvas hover:opacity-90"
            >
              <RefreshCw size={12} />
              Synthesize brief
            </button>
          </div>
        </div>

        <div className="flex flex-wrap gap-2">
          {projects.map((project) => {
            const enabled = project.enabled !== false;
            return (
              <button
                key={project.id}
                type="button"
                role="switch"
                aria-checked={enabled}
                aria-label={`Toggle ${project.name}`}
                onClick={() => toggleProject(project.id)}
                className={`flex items-center gap-2 rounded-lg border px-3 py-1.5 text-left text-[12px] transition ${
                  enabled
                    ? "border-accent/50 bg-accent-soft/60 text-ink"
                    : "border-line bg-sunken text-ink-3"
                }`}
              >
                <FolderGit2 size={13} className={enabled ? "text-accent" : "text-ink-3"} />
                <span className="font-medium">{project.name}</span>
                <span className="font-mono text-[10.5px] text-ink-3">{project.path}</span>
              </button>
            );
          })}
        </div>

        {showAddForm && (
          <div
            role="region"
            aria-label="Add project folder form"
            className="grid grid-cols-1 gap-2 rounded-xl border border-line bg-sunken p-3 sm:grid-cols-2"
          >
            <input
              type="text"
              aria-label="Project name"
              placeholder="Project name (e.g. Vault Ops)"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              className="rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 text-[12.5px] outline-none focus:border-accent"
            />
            <input
              type="text"
              aria-label="Project path"
              placeholder="Folder path (e.g. ~/Desktop/vault-ops)"
              value={newPath}
              onChange={(e) => setNewPath(e.target.value)}
              className="rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 font-mono text-[12px] outline-none focus:border-accent"
            />
            <input
              type="text"
              aria-label="Brand voice"
              placeholder="Brand voice (optional)"
              value={newVoice}
              onChange={(e) => setNewVoice(e.target.value)}
              className="rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 text-[12.5px] outline-none focus:border-accent"
            />
            <input
              type="text"
              aria-label="Recent shipped milestone"
              placeholder="Latest shipped milestone"
              value={newShipped}
              onChange={(e) => setNewShipped(e.target.value)}
              className="rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 text-[12.5px] outline-none focus:border-accent"
            />
            <div className="flex items-center gap-2 sm:col-span-2">
              <button
                type="button"
                disabled={!newName.trim() || !newPath.trim()}
                onClick={addProjectFolder}
                className="rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90 disabled:opacity-40"
              >
                Connect folder
              </button>
              <button
                type="button"
                onClick={() => setShowAddForm(false)}
                className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium text-ink"
              >
                Cancel
              </button>
            </div>
          </div>
        )}
      </section>

      {/* 6-role Grokbot-style pipeline status bar */}
      <section aria-label="Marketing pipeline status" className="space-y-2">
        <h3 className="label-caps text-ink-3">6-role pipeline</h3>
        <ol className="flex flex-wrap items-center gap-1.5">
          {pipeline.map((step, index) => (
            <li key={step.role} className="flex items-center gap-1.5">
              <div
                data-role={step.role}
                data-state={step.state}
                className={`rounded-lg border px-2.5 py-1.5 ${pipelineBadgeStyle(step.state)}`}
              >
                <p className="text-[11.5px] font-semibold leading-tight">{step.label}</p>
                <p className="mt-0.5 text-[10.5px] opacity-90">{step.summary}</p>
              </div>
              {index < pipeline.length - 1 && (
                <ArrowRight size={12} className="shrink-0 text-ink-3" aria-hidden="true" />
              )}
            </li>
          ))}
        </ol>
      </section>

      {/* Side-by-side X and LinkedIn staging cards (expands to full width while editing) */}
      <section aria-label="Staging queue" className="space-y-3">
        <div className="space-y-0.5">
          <div className="flex items-center justify-between">
            <h3 className="label-caps text-ink-3">Staging queue</h3>
            <span className="text-[11.5px] text-ink-3 tabular-nums">
              {drafts.length} {drafts.length === 1 ? "draft" : "drafts"}
            </span>
          </div>
          <p className="text-[12px] text-ink-2">
            Outbound drafts held for founder approval before sending.
          </p>
        </div>

        {drafts.length === 0 ? (
          <p className="rounded-xl border border-dashed border-line-strong px-4 py-6 text-center text-[12.5px] text-ink-3">
            Enable at least one project folder to synthesize X and LinkedIn drafts.
          </p>
        ) : (
          <div
            data-testid="staging-queue-grid"
            className={`grid grid-cols-1 gap-3 ${editingDraftCount > 0 ? "" : "md:grid-cols-2"}`}
          >
            <div className="space-y-3" aria-label="X drafts">
              <p className="text-[12px] font-semibold text-ink-2">X staging ({xDrafts.length})</p>
              {xDrafts.map((draft) => (
                <DraftStagingCard
                  key={marketingDraftKey(draft.projectId, draft.channel)}
                  draft={draft}
                  projectName={projectMap.get(draft.projectId) ?? draft.projectId}
                  onApprove={handleApprove}
                  onReject={handleReject}
                  onRevise={handleRevise}
                  onEditingChange={handleEditingChange}
                />
              ))}
            </div>
            <div className="space-y-3" aria-label="LinkedIn drafts">
              <p className="text-[12px] font-semibold text-ink-2">
                LinkedIn staging ({linkedInDrafts.length})
              </p>
              {linkedInDrafts.map((draft) => (
                <DraftStagingCard
                  key={marketingDraftKey(draft.projectId, draft.channel)}
                  draft={draft}
                  projectName={projectMap.get(draft.projectId) ?? draft.projectId}
                  onApprove={handleApprove}
                  onReject={handleReject}
                  onRevise={handleRevise}
                  onEditingChange={handleEditingChange}
                />
              ))}
            </div>
          </div>
        )}

        {replyDrafts.length > 0 && (
          <div className="space-y-2.5 pt-2" aria-label="Reply drafts">
            <p className="text-[12px] font-semibold text-ink-2">
              Reply staging ({replyDrafts.length})
            </p>
            <div
              className={`grid grid-cols-1 gap-3 ${editingDraftCount > 0 ? "" : "md:grid-cols-2"}`}
            >
              {replyDrafts.map((draft) => (
                <DraftStagingCard
                  key={marketingDraftKey(draft.projectId, draft.channel)}
                  draft={draft}
                  projectName={projectMap.get(draft.projectId) ?? draft.projectId}
                  onApprove={handleApprove}
                  onReject={handleReject}
                  onRevise={handleRevise}
                  onEditingChange={handleEditingChange}
                />
              ))}
            </div>
          </div>
        )}
      </section>

      <ShipReceiptsAndFeedbackBridge
        client={client}
        projects={projects}
        verifiedShips={verifiedShips}
      />
    </div>
  );
}

function ShipReceiptsAndFeedbackBridge({
  client,
  projects,
  verifiedShips,
}: {
  client: CoreClient | null;
  projects: ProjectFolder[];
  verifiedShips: VerifiedShipReceiptInput[];
}) {
  const [feedbackText, setFeedbackText] = useState("");
  const [selectedProjectId, setSelectedProjectId] = useState(() => projects[0]?.id ?? "");
  const [queueStatus, setQueueStatus] = useState<string | null>(null);
  const [queueError, setQueueError] = useState<string | null>(null);
  const [queueBusy, setQueueBusy] = useState(false);

  const shipDrafts = useMemo(
    () => verifiedShips.map((ship) => stageShipReceiptDraft(ship)),
    [verifiedShips],
  );

  const effectiveProjectId = selectedProjectId || projects[0]?.id || "";

  const enqueueFeedback = async () => {
    const clean = sanitizeFeedbackText(feedbackText);
    if (!clean) {
      setQueueError("Paste a non-empty community reply first.");
      return;
    }
    if (!effectiveProjectId) {
      setQueueError("Select a project to queue this Audit ticket.");
      return;
    }
    setQueueBusy(true);
    setQueueError(null);
    setQueueStatus(null);
    try {
      const title = `Community feedback: ${clean.slice(0, 64)}`;
      if (client) {
        const res = await client.loopEnqueue(
          effectiveProjectId,
          title,
          clean,
          "Audit",
          "community_reply",
          1,
        );
        setQueueStatus(`Queued ${res.itemId} as Audit ticket.`);
      } else {
        setQueueStatus(`Sanitized feedback ready for Audit queue (${clean.length} chars).`);
      }
      setFeedbackText("");
    } catch (err) {
      setQueueError(err instanceof Error ? err.message : String(err));
    } finally {
      setQueueBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      {shipDrafts.length > 0 && (
        <section
          aria-label="Verified ship-receipt drafts"
          className="space-y-2.5 rounded-xl border border-line bg-surface p-3.5"
        >
          <div className="flex items-center justify-between">
            <h3 className="label-caps text-ink-3">Verified ship-receipt drafts</h3>
            <span className="text-[11px] text-ink-3">
              Staged as pending_review only (never auto-posted)
            </span>
          </div>
          <ul className="space-y-2">
            {shipDrafts.map((draft) => (
              <li
                key={draft.id}
                data-ship-receipt={draft.id}
                className="rounded-lg border border-line bg-canvas p-2.5"
              >
                <div className="flex items-center justify-between gap-2 text-[11px]">
                  <span className="rounded-full bg-amber-soft px-2 py-0.5 font-semibold text-amber">
                    {draft.status}
                  </span>
                  <span className="font-mono text-ink-3">
                    Gate: {draft.qualityReport.passed ? "Passed" : "Blocked"} (
                    {draft.qualityReport.score}/100)
                  </span>
                </div>
                <p className="mt-1.5 text-[12.5px] font-medium text-ink">{draft.hook}</p>
                <p className="mt-0.5 text-[12px] text-ink-2">{draft.body}</p>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section
        aria-label="Queue from Feedback"
        className="space-y-2.5 rounded-xl border border-line bg-surface p-3.5"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="label-caps text-ink-3">Queue from Feedback</h3>
          <span className="text-[11px] text-ink-3">
            Sanitizes pasted X replies into scoped Audit tickets
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select
            aria-label="Feedback target project"
            value={effectiveProjectId}
            onChange={(e) => setSelectedProjectId(e.target.value)}
            className="rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 text-[12px] text-ink outline-none focus:border-accent"
          >
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
          <button
            type="button"
            disabled={queueBusy || !feedbackText.trim()}
            onClick={() => void enqueueFeedback()}
            className="rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90 disabled:opacity-40"
          >
            {queueBusy ? "Queueing..." : "Queue as Audit ticket"}
          </button>
        </div>
        <textarea
          aria-label="Paste community X reply"
          rows={3}
          placeholder="Paste a community X reply or bug report to enqueue as an Audit ticket..."
          value={feedbackText}
          onChange={(e) => setFeedbackText(e.target.value)}
          className="w-full rounded-lg border border-line-strong bg-canvas px-2.5 py-1.5 text-[12.5px] text-ink outline-none focus:border-accent"
        />
        {queueStatus && <p className="text-[12px] text-ok">{queueStatus}</p>}
        {queueError && (
          <p role="alert" className="text-[12px] text-bad">
            {queueError}
          </p>
        )}
      </section>
    </div>
  );
}
