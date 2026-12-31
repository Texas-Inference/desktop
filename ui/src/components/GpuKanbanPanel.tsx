import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  FlaskConical,
  GripVertical,
  Save,
} from "lucide-react";
import { useState } from "react";
import {
  GPU_NODE_CAPACITY,
  GPU_QUEUE_LANES,
  serializeGpuQueueJson,
  validateGpuCapacity,
  type GpuJob,
  type GpuQueueLane,
} from "../lib/gpuQueue";
import { useCiRunner } from "../stores/ciRunner";
import { useEvalLab } from "../stores/evalLab";
import { useGpuQueue } from "../stores/gpuQueue";

const LANE_ORDER: readonly GpuQueueLane[] = ["now", "up_next", "overnight"];

/**
 * Embedded Interactive 8-GPU Stacking Kanban inside Company Brain -> GPU Queue.
 * Supports drag-and-drop and keyboard lane moves across Now P1 / Up Next P2 / Overnight P3,
 * enforces 8-GPU capacity validation, saves `gpu-queue.json`, and displays live TI CI
 * and Model Eval summary cards.
 */
export function GpuKanbanPanel() {
  const jobs = useGpuQueue((s) => s.jobs);
  const dirty = useGpuQueue((s) => s.dirty);
  const lastSavedAt = useGpuQueue((s) => s.lastSavedAt);
  const moveJob = useGpuQueue((s) => s.moveJob);
  const saveQueue = useGpuQueue((s) => s.saveQueue);

  const ciWorkspaces = useCiRunner((s) => s.workspaces);
  const evalReports = useEvalLab((s) => s.reports);

  const [draggedId, setDraggedId] = useState<string | null>(null);
  const [dropLane, setDropLane] = useState<GpuQueueLane | null>(null);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [copiedJson, setCopiedJson] = useState(false);

  const capacity = validateGpuCapacity(jobs, GPU_NODE_CAPACITY);

  const enabledCiCount = Object.values(ciWorkspaces).filter((w) => w.config.enabled).length;
  const totalCiRuns = Object.values(ciWorkspaces).reduce((sum, w) => sum + w.history.length, 0);
  const latestEval = evalReports[0] ?? null;

  const handleSave = () => {
    setSaveMessage(null);
    setSaveError(null);
    const res = saveQueue();
    if (!res.ok) {
      setSaveError(res.error ?? "Cannot save queue while over 8-GPU capacity.");
      return;
    }
    setSaveMessage("Queue saved locally. Use Copy JSON to export gpu-queue.json.");
  };

  const handleCopyJson = async () => {
    const json = serializeGpuQueueJson(jobs);
    try {
      await navigator.clipboard?.writeText(json);
    } catch {
      // Clipboard may be unavailable in headless contexts.
    }
    setCopiedJson(true);
    setTimeout(() => setCopiedJson(false), 1500);
  };

  const handleDropOnLane = (targetLane: GpuQueueLane, transferJobId?: string) => {
    const id = transferJobId || draggedId;
    setDraggedId(null);
    setDropLane(null);
    if (!id) return;
    setSaveMessage(null);
    setSaveError(null);
    moveJob(id, targetLane);
  };

  const shiftLane = (job: GpuJob, delta: -1 | 1) => {
    const idx = LANE_ORDER.indexOf(job.lane);
    const nextLane = LANE_ORDER[idx + delta];
    if (!nextLane) return;
    setSaveMessage(null);
    setSaveError(null);
    moveJob(job.id, nextLane);
  };

  return (
    <div className="space-y-4" data-testid="gpu-kanban-panel">
      {/* Live TI CI & Model Eval summary cards */}
      <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
        <div
          data-testid="gpu-summary-ti-ci"
          className="rounded-xl border border-line bg-surface p-3.5"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Cpu size={14} className="text-accent" />
              <span className="text-[12.5px] font-semibold text-ink">TI CI Runners</span>
            </div>
            <span className="rounded-full bg-raised px-2 py-0.5 text-[10.5px] font-medium text-ink-2 tabular-nums">
              {enabledCiCount} {enabledCiCount === 1 ? "workspace" : "workspaces"} active
            </span>
          </div>
          <p className="mt-1.5 text-[12px] text-ink-2 tabular-nums">
            {totalCiRuns > 0
              ? `${totalCiRuns} recorded local baseline runs tracked for Amdahl wall-time projections.`
              : "Dedicated Linux runners ready for runs-on: ti-ci workflows."}
          </p>
        </div>

        <div
          data-testid="gpu-summary-model-eval"
          className="rounded-xl border border-line bg-surface p-3.5"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <FlaskConical size={14} className="text-accent" />
              <span className="text-[12.5px] font-semibold text-ink">Model Eval Summary</span>
            </div>
            <span className="rounded-full bg-raised px-2 py-0.5 text-[10.5px] font-medium text-ink-2 tabular-nums">
              {latestEval ? `Pass@1 ${latestEval.passAt1Pct.toFixed(0)}%` : "Ready for eval run"}
            </span>
          </div>
          <p className="mt-1.5 text-[12px] text-ink-2 tabular-nums">
            {latestEval
              ? `${latestEval.modelName} · p95 ${latestEval.p95LatencyMs}ms · hallucination ${latestEval.hallucinationRatePct.toFixed(1)}%`
              : "Run a NeMo Gym benchmark in Eval Lab to populate live accuracy and p95 latency telemetry."}
          </p>
        </div>
      </div>

      {/* 8-GPU capacity meter + Save Queue bar */}
      <div className="rounded-xl border border-line bg-surface p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[13.5px] font-semibold text-ink">8-GPU Stacking Queue</h2>
              <span
                data-testid="gpu-capacity-badge"
                className={`rounded-full px-2 py-0.5 font-mono text-[11px] font-semibold tabular-nums ${
                  capacity.overCapacity
                    ? "bg-bad-soft text-bad"
                    : capacity.activeGpus === capacity.totalGpus
                      ? "bg-ok-soft text-ok"
                      : "bg-raised text-ink-2"
                }`}
              >
                {capacity.activeGpus} / {capacity.totalGpus} GPUs in Now P1
              </span>
              {dirty && (
                <span className="rounded-full bg-amber-soft px-2 py-0.5 text-[10.5px] font-medium text-amber">
                  Unsaved changes
                </span>
              )}
            </div>
            <div
              role="meter"
              aria-label="8-GPU stacking capacity"
              aria-valuemin={0}
              aria-valuemax={capacity.totalGpus}
              aria-valuenow={Math.min(capacity.activeGpus, capacity.totalGpus)}
              className="mt-2 h-2 w-full max-w-[420px] overflow-hidden rounded-full bg-raised"
            >
              <div
                className={`h-full rounded-full transition-all ${
                  capacity.overCapacity ? "bg-bad" : "bg-accent"
                }`}
                style={{ width: `${capacity.utilizationPct}%` }}
              />
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => void handleCopyJson()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-canvas px-3 py-2 text-[12px] font-medium text-ink transition hover:border-ink-3"
            >
              {copiedJson ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
              {copiedJson ? "Copied JSON" : "Copy JSON"}
            </button>
            <button
              type="button"
              disabled={capacity.overCapacity}
              onClick={handleSave}
              className="inline-flex items-center gap-1.5 rounded-lg bg-ink px-3.5 py-2 text-[12px] font-medium text-canvas transition hover:opacity-90 disabled:opacity-40"
            >
              <Save size={13} />
              Save Queue
            </button>
          </div>
        </div>

        {capacity.overCapacity && (
          <p
            role="alert"
            className="mt-2.5 flex items-center gap-1.5 rounded-lg border border-bad/30 bg-bad-soft px-3 py-1.5 text-[12px] text-bad"
          >
            <AlertTriangle size={13} className="shrink-0" />
            Now P1 exceeds 8-GPU capacity by {capacity.overflowGpus}{" "}
            {capacity.overflowGpus === 1 ? "GPU" : "GPUs"}. Move a job to Up Next P2 or Overnight P3
            before saving.
          </p>
        )}

        {saveError && !capacity.overCapacity && (
          <p role="alert" className="mt-2 text-[12px] text-bad">
            {saveError}
          </p>
        )}

        {saveMessage && (
          <p role="status" className="mt-2 flex items-center gap-1.5 text-[12px] text-ok">
            <CheckCircle2 size={13} />
            {saveMessage}
            {lastSavedAt ? ` (${lastSavedAt.slice(11, 19)} UTC)` : ""}
          </p>
        )}
      </div>

      {/* 3-lane interactive Kanban */}
      <div className="grid grid-cols-1 gap-3 lg:grid-cols-3">
        {GPU_QUEUE_LANES.map((lane) => {
          const laneJobs = jobs.filter((j) => j.lane === lane.id);
          const laneGpus = laneJobs.reduce((sum, j) => sum + j.gpus, 0);
          const isDropTarget = dropLane === lane.id;
          return (
            <section
              key={lane.id}
              aria-label={lane.title}
              data-testid={`gpu-lane-${lane.id}`}
              onDragOver={(e) => {
                e.preventDefault();
                if (dropLane !== lane.id) setDropLane(lane.id);
              }}
              onDragLeave={() => {
                if (dropLane === lane.id) setDropLane(null);
              }}
              onDrop={(e) => {
                e.preventDefault();
                const transferId = e.dataTransfer?.getData("text/plain") || undefined;
                handleDropOnLane(lane.id, transferId);
              }}
              className={`flex min-h-[260px] flex-col rounded-xl border p-3 transition ${
                isDropTarget ? "border-accent bg-accent-soft/30" : "border-line bg-sunken/40"
              }`}
            >
              <header className="mb-2.5 flex items-baseline justify-between gap-2">
                <div>
                  <h3 className="text-[12.5px] font-semibold text-ink">{lane.title}</h3>
                  <p className="text-[11px] text-ink-3">{lane.subtitle}</p>
                </div>
                <span className="rounded-full bg-surface px-2 py-0.5 font-mono text-[10.5px] font-medium text-ink-2 tabular-nums">
                  {laneGpus} GPU{laneGpus === 1 ? "" : "s"}
                </span>
              </header>

              <div className="flex flex-1 flex-col gap-2">
                {laneJobs.length === 0 ? (
                  <p className="rounded-lg border border-dashed border-line-strong px-3 py-6 text-center text-[11.5px] text-ink-3">
                    Drop a GPU job here
                  </p>
                ) : (
                  laneJobs.map((job) => {
                    const laneIdx = LANE_ORDER.indexOf(job.lane);
                    return (
                      <article
                        key={job.id}
                        draggable
                        data-testid={`gpu-job-${job.id}`}
                        onDragStart={(e) => {
                          setDraggedId(job.id);
                          e.dataTransfer?.setData("text/plain", job.id);
                        }}
                        onDragEnd={() => {
                          setDraggedId(null);
                          setDropLane(null);
                        }}
                        className="cursor-grab rounded-lg border border-line bg-surface p-2.5 shadow-[0_1px_2px_rgb(40_30_10/4%)] active:cursor-grabbing"
                      >
                        <div className="flex items-start gap-2">
                          <GripVertical
                            size={13}
                            aria-hidden="true"
                            className="mt-0.5 shrink-0 text-ink-3"
                          />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center justify-between gap-2">
                              <p className="truncate text-[12.5px] font-medium text-ink">
                                {job.title}
                              </p>
                              <span className="shrink-0 rounded bg-accent-soft px-1.5 py-0.5 font-mono text-[10.5px] font-semibold text-accent tabular-nums">
                                {job.gpus} GPU{job.gpus === 1 ? "" : "s"}
                              </span>
                            </div>
                            <p className="mt-0.5 font-mono text-[10.5px] text-ink-3">
                              {job.modelOrSuite}
                            </p>
                            {job.notes && (
                              <p className="mt-1 text-[11.5px] leading-snug text-ink-2">
                                {job.notes}
                              </p>
                            )}
                          </div>
                        </div>

                        <div className="mt-2 flex items-center justify-end gap-1 border-t border-line pt-1.5">
                          <button
                            type="button"
                            aria-label={`Move ${job.title} earlier`}
                            disabled={laneIdx <= 0}
                            onClick={() => shiftLane(job, -1)}
                            className="inline-flex h-6 items-center gap-1 rounded border border-line px-1.5 text-[10.5px] text-ink-2 hover:bg-raised hover:text-ink disabled:opacity-30"
                          >
                            <ArrowLeft size={10} />
                            Earlier
                          </button>
                          <button
                            type="button"
                            aria-label={`Move ${job.title} later`}
                            disabled={laneIdx >= LANE_ORDER.length - 1}
                            onClick={() => shiftLane(job, 1)}
                            className="inline-flex h-6 items-center gap-1 rounded border border-line px-1.5 text-[10.5px] text-ink-2 hover:bg-raised hover:text-ink disabled:opacity-30"
                          >
                            Later
                            <ArrowRight size={10} />
                          </button>
                        </div>
                      </article>
                    );
                  })
                )}
              </div>
            </section>
          );
        })}
      </div>
    </div>
  );
}
