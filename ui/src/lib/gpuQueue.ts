/**
 * Pure domain types, 8-GPU capacity validation, drag-and-drop lane transitions,
 * and `gpu-queue.json` serialization for the Company Brain -> GPU Queue Kanban.
 */

export const GPU_NODE_CAPACITY = 8;

export type GpuQueueLane = "now" | "up_next" | "overnight";

export const GPU_QUEUE_LANES: readonly {
  id: GpuQueueLane;
  title: string;
  subtitle: string;
}[] = [
  { id: "now", title: "Now P1", subtitle: "Active on 8-GPU node" },
  { id: "up_next", title: "Up Next P2", subtitle: "Queued when slots free" },
  { id: "overnight", title: "Overnight P3", subtitle: "Off-peak batch runs" },
] as const;

export type GpuJobStatus = "running" | "queued" | "completed";

export interface GpuJob {
  id: string;
  title: string;
  gpus: number;
  lane: GpuQueueLane;
  status: GpuJobStatus;
  modelOrSuite: string;
  notes?: string;
}

export interface GpuQueueDocument {
  version: 1;
  totalGpus: number;
  updatedAt: string;
  jobs: GpuJob[];
}

export interface GpuCapacityCheck {
  activeGpus: number;
  totalGpus: number;
  remainingGpus: number;
  overCapacity: boolean;
  overflowGpus: number;
  utilizationPct: number;
}

export const DEFAULT_GPU_JOBS: readonly GpuJob[] = [
  {
    id: "job-qwen-eval",
    title: "Qwen3.5-27B A/B Eval Sweep",
    gpus: 4,
    lane: "now",
    status: "running",
    modelOrSuite: "Qwen3.5-27B-FP8",
    notes: "Live accuracy + token-efficiency benchmark",
  },
  {
    id: "job-ti-ci-rust",
    title: "TI CI Desktop Rust + Web Suite",
    gpus: 2,
    lane: "now",
    status: "running",
    modelOrSuite: "ti-ci / GPU node",
    notes: "PR verification and build artifacts",
  },
  {
    id: "job-nemo-legal",
    title: "NeMo Gym Legal Contract Benchmark",
    gpus: 2,
    lane: "up_next",
    status: "queued",
    modelOrSuite: "NeMo Gym v2",
    notes: "Gate-1 calibration batch",
  },
  {
    id: "job-overnight-sft",
    title: "Overnight Context-Compaction SFT",
    gpus: 8,
    lane: "overnight",
    status: "queued",
    modelOrSuite: "Qwen3.5-35B-A3B",
    notes: "Full 8-GPU off-peak training run",
  },
] as const;

/** Validates that active `Now P1` jobs stay within the 8-GPU node capacity. */
export function validateGpuCapacity(
  jobs: readonly GpuJob[],
  totalGpus = GPU_NODE_CAPACITY,
): GpuCapacityCheck {
  const safeTotal = Math.max(1, Math.round(totalGpus));
  let activeGpus = 0;
  for (const job of jobs) {
    if (job.lane === "now") {
      const g = Number.isFinite(job.gpus) && job.gpus > 0 ? Math.round(job.gpus) : 0;
      activeGpus += g;
    }
  }
  const overCapacity = activeGpus > safeTotal;
  const remainingGpus = Math.max(0, safeTotal - activeGpus);
  const overflowGpus = Math.max(0, activeGpus - safeTotal);
  const utilizationPct = Math.min(100, Math.round((activeGpus / safeTotal) * 100));
  return {
    activeGpus,
    totalGpus: safeTotal,
    remainingGpus,
    overCapacity,
    overflowGpus,
    utilizationPct,
  };
}

/** Moves a job cleanly to a target lane (and optional position within that lane). */
export function moveJobToLane(
  jobs: readonly GpuJob[],
  jobId: string,
  targetLane: GpuQueueLane,
  targetIndex?: number,
): GpuJob[] {
  const source = jobs.find((j) => j.id === jobId);
  if (!source) return [...jobs];
  const updated: GpuJob = {
    ...source,
    lane: targetLane,
    status: targetLane === "now" ? "running" : "queued",
  };
  const without = jobs.filter((j) => j.id !== jobId);
  if (targetIndex === undefined) {
    return [...without, updated];
  }
  const laneJobs = without.filter((j) => j.lane === targetLane);
  const otherJobs = without.filter((j) => j.lane !== targetLane);
  const clamped = Math.max(0, Math.min(targetIndex, laneJobs.length));
  laneJobs.splice(clamped, 0, updated);
  return [...otherJobs, ...laneJobs];
}

export function serializeGpuQueueJson(
  jobs: readonly GpuJob[],
  nowIso = new Date().toISOString(),
): string {
  const doc: GpuQueueDocument = {
    version: 1,
    totalGpus: GPU_NODE_CAPACITY,
    updatedAt: nowIso,
    jobs: [...jobs],
  };
  return `${JSON.stringify(doc, null, 2)}\n`;
}

export function isGpuQueueLane(value: unknown): value is GpuQueueLane {
  return value === "now" || value === "up_next" || value === "overnight";
}

export function parseGpuQueueJson(raw: string): GpuJob[] | null {
  try {
    const parsed = JSON.parse(raw) as Partial<GpuQueueDocument>;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.jobs)) return null;
    const valid: GpuJob[] = [];
    for (const item of parsed.jobs) {
      if (!item || typeof item !== "object") continue;
      const obj = item as Partial<GpuJob>;
      if (
        typeof obj.id !== "string" ||
        !obj.id.trim() ||
        typeof obj.title !== "string" ||
        !obj.title.trim() ||
        typeof obj.gpus !== "number" ||
        !Number.isFinite(obj.gpus) ||
        obj.gpus < 1 ||
        !isGpuQueueLane(obj.lane)
      ) {
        continue;
      }
      valid.push({
        id: obj.id.trim(),
        title: obj.title.trim(),
        gpus: Math.min(GPU_NODE_CAPACITY, Math.max(1, Math.round(obj.gpus))),
        lane: obj.lane,
        status:
          obj.status === "running" || obj.status === "completed" || obj.status === "queued"
            ? obj.status
            : obj.lane === "now"
              ? "running"
              : "queued",
        modelOrSuite:
          typeof obj.modelOrSuite === "string" && obj.modelOrSuite.trim()
            ? obj.modelOrSuite.trim()
            : "TI Node",
        ...(typeof obj.notes === "string" && obj.notes.trim() ? { notes: obj.notes.trim() } : {}),
      });
    }
    return valid;
  } catch {
    return null;
  }
}
