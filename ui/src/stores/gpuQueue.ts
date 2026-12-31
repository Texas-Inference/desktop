import { create } from "zustand";
import {
  DEFAULT_GPU_JOBS,
  moveJobToLane,
  parseGpuQueueJson,
  serializeGpuQueueJson,
  validateGpuCapacity,
  type GpuJob,
  type GpuQueueLane,
} from "../lib/gpuQueue";

export const GPU_QUEUE_STORAGE_KEY = "ti.gpuQueue.v1";

function loadSavedQueue(): { jobs: GpuJob[]; savedJson: string | null } {
  try {
    const raw = globalThis.localStorage?.getItem(GPU_QUEUE_STORAGE_KEY);
    if (!raw) return { jobs: [...DEFAULT_GPU_JOBS], savedJson: null };
    const parsed = parseGpuQueueJson(raw);
    if (!parsed) return { jobs: [...DEFAULT_GPU_JOBS], savedJson: null };
    return { jobs: parsed, savedJson: raw };
  } catch {
    return { jobs: [...DEFAULT_GPU_JOBS], savedJson: null };
  }
}

interface GpuQueueState {
  jobs: GpuJob[];
  dirty: boolean;
  savedJson: string | null;
  lastSavedAt: string | null;
  moveJob(jobId: string, targetLane: GpuQueueLane, targetIndex?: number): void;
  saveQueue(): { ok: boolean; json?: string; error?: string };
  resetQueue(): void;
}

const initial = loadSavedQueue();

export const useGpuQueue = create<GpuQueueState>()((set, get) => ({
  jobs: initial.jobs,
  dirty: false,
  savedJson: initial.savedJson,
  lastSavedAt: null,
  moveJob: (jobId, targetLane, targetIndex) =>
    set((s) => ({
      jobs: moveJobToLane(s.jobs, jobId, targetLane, targetIndex),
      dirty: true,
    })),
  saveQueue: () => {
    const jobs = get().jobs;
    const capacity = validateGpuCapacity(jobs);
    if (capacity.overCapacity) {
      return {
        ok: false,
        error: `Now P1 requests ${capacity.activeGpus} GPUs, exceeding the ${capacity.totalGpus}-GPU node limit by ${capacity.overflowGpus}.`,
      };
    }
    const nowIso = new Date().toISOString();
    const json = serializeGpuQueueJson(jobs, nowIso);
    try {
      globalThis.localStorage?.setItem(GPU_QUEUE_STORAGE_KEY, json);
    } catch {
      // Storage unavailable; keep savedJson snapshot in memory.
    }
    set({ dirty: false, savedJson: json, lastSavedAt: nowIso });
    return { ok: true, json };
  },
  resetQueue: () => {
    try {
      globalThis.localStorage?.removeItem(GPU_QUEUE_STORAGE_KEY);
    } catch {
      // Ignore storage errors.
    }
    set({ jobs: [...DEFAULT_GPU_JOBS], dirty: false, savedJson: null, lastSavedAt: null });
  },
}));
