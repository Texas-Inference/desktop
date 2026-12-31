import { create } from "zustand";
import {
  DEFAULT_CI_PROJECT_CONFIG,
  isCiVcpuTier,
  normalizeRunDurationMs,
  type CiPlanTier,
  type CiProjectConfig,
  type CiVcpuTier,
  type LocalRunSample,
} from "../lib/ciRunner";

export const CI_RUNNER_STORAGE_KEY = "ti.ciRunner.v1";

const MAX_HISTORY_SAMPLES = 50;

const RESERVED_WORKSPACE_KEYS = new Set(["__proto__", "constructor", "prototype"]);

function isSafeWorkspaceKey(key: string): boolean {
  return key.length > 0 && !RESERVED_WORKSPACE_KEYS.has(key);
}

export interface CiWorkspaceState {
  config: CiProjectConfig;
  history: LocalRunSample[];
  workflowUpdated?: boolean;
  runnerSynced?: boolean;
  planTier?: CiPlanTier;
  usedVcpuMin?: number;
}

const EMPTY_WORKSPACE: CiWorkspaceState = {
  config: { ...DEFAULT_CI_PROJECT_CONFIG },
  history: [],
};

function sanitizeConfig(raw: unknown): CiProjectConfig {
  if (!raw || typeof raw !== "object") return { ...DEFAULT_CI_PROJECT_CONFIG };
  const obj = raw as Record<string, unknown>;
  return {
    enabled: typeof obj.enabled === "boolean" ? obj.enabled : DEFAULT_CI_PROJECT_CONFIG.enabled,
    vcpuTier: isCiVcpuTier(obj.vcpuTier) ? obj.vcpuTier : DEFAULT_CI_PROJECT_CONFIG.vcpuTier,
    warmCacheEnabled:
      typeof obj.warmCacheEnabled === "boolean"
        ? obj.warmCacheEnabled
        : DEFAULT_CI_PROJECT_CONFIG.warmCacheEnabled,
  };
}

function sanitizeHistory(raw: unknown): LocalRunSample[] {
  if (!Array.isArray(raw)) return [];
  const valid: LocalRunSample[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    const rawDuration = typeof obj.durationMs === "number" ? obj.durationMs : Number.NaN;
    const durationMs = normalizeRunDurationMs(rawDuration);
    if (durationMs === null) continue;
    const rawRecordedAt = typeof obj.recordedAt === "number" ? obj.recordedAt : 0;
    const sample: LocalRunSample = {
      durationMs,
      recordedAt: Number.isFinite(rawRecordedAt) && rawRecordedAt >= 0 ? rawRecordedAt : 0,
    };
    if (typeof obj.label === "string" && obj.label.trim()) {
      sample.label = obj.label.trim();
    }
    valid.push(sample);
  }
  return valid.slice(-MAX_HISTORY_SAMPLES);
}

function loadWorkspaces(): Record<string, CiWorkspaceState> {
  try {
    const raw = globalThis.localStorage?.getItem(CI_RUNNER_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: Record<string, CiWorkspaceState> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (!isSafeWorkspaceKey(key) || !value || typeof value !== "object") continue;
      const entry = value as Record<string, unknown>;
      out[key] = {
        config: sanitizeConfig(entry.config),
        history: sanitizeHistory(entry.history),
        ...(typeof entry.workflowUpdated === "boolean"
          ? { workflowUpdated: entry.workflowUpdated }
          : {}),
        ...(typeof entry.runnerSynced === "boolean" ? { runnerSynced: entry.runnerSynced } : {}),
        ...(entry.planTier === "starter" || entry.planTier === "pro" || entry.planTier === "max"
          ? { planTier: entry.planTier }
          : {}),
        ...(typeof entry.usedVcpuMin === "number" &&
        Number.isFinite(entry.usedVcpuMin) &&
        entry.usedVcpuMin >= 0
          ? { usedVcpuMin: Math.round(entry.usedVcpuMin) }
          : {}),
      };
    }
    return out;
  } catch {
    return {};
  }
}

function saveWorkspaces(workspaces: Record<string, CiWorkspaceState>): void {
  try {
    globalThis.localStorage?.setItem(CI_RUNNER_STORAGE_KEY, JSON.stringify(workspaces));
  } catch {
    // Storage unavailable or full; keep state in memory for this session.
  }
}

interface CiRunnerStore {
  workspaces: Record<string, CiWorkspaceState>;
  getWorkspace(workspaceKey: string): CiWorkspaceState;
  setEnabled(workspaceKey: string, enabled: boolean): void;
  setVcpuTier(workspaceKey: string, tier: CiVcpuTier): void;
  setWarmCacheEnabled(workspaceKey: string, enabled: boolean): void;
  setWorkflowUpdated(workspaceKey: string, updated: boolean): void;
  setRunnerSynced(workspaceKey: string, synced: boolean): void;
  setPlanTier(workspaceKey: string, tier: CiPlanTier): void;
  setUsedVcpuMin(workspaceKey: string, usedVcpuMin: number): void;
  recordLocalRun(
    workspaceKey: string,
    durationMs: number,
    label?: string,
    recordedAt?: number,
  ): void;
  clearHistory(workspaceKey: string): void;
  hydrate(): void;
}

export const useCiRunner = create<CiRunnerStore>()((set, get) => ({
  workspaces: loadWorkspaces(),

  getWorkspace: (workspaceKey) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return EMPTY_WORKSPACE;
    const map = get().workspaces;
    return Object.prototype.hasOwnProperty.call(map, workspaceKey)
      ? (map[workspaceKey] ?? EMPTY_WORKSPACE)
      : EMPTY_WORKSPACE;
  },

  setEnabled: (workspaceKey, enabled) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: {
          ...current,
          config: { ...current.config, enabled },
        },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setVcpuTier: (workspaceKey, tier) => {
    if (!isSafeWorkspaceKey(workspaceKey) || !isCiVcpuTier(tier)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: {
          ...current,
          config: { ...current.config, vcpuTier: tier },
        },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setWarmCacheEnabled: (workspaceKey, warmCacheEnabled) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: {
          ...current,
          config: { ...current.config, warmCacheEnabled },
        },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setWorkflowUpdated: (workspaceKey, workflowUpdated) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: { ...current, workflowUpdated },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setRunnerSynced: (workspaceKey, runnerSynced) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: { ...current, runnerSynced },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setPlanTier: (workspaceKey, planTier) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: { ...current, planTier },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  setUsedVcpuMin: (workspaceKey, usedVcpuMin) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    const safeUsed = Number.isFinite(usedVcpuMin) && usedVcpuMin >= 0 ? Math.round(usedVcpuMin) : 0;
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: { ...current, usedVcpuMin: safeUsed },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  recordLocalRun: (workspaceKey, durationMs, label, recordedAt = Date.now()) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    const normalizedDuration = normalizeRunDurationMs(durationMs);
    if (normalizedDuration === null) return;
    const safeRecordedAt =
      typeof recordedAt === "number" && Number.isFinite(recordedAt) && recordedAt >= 0
        ? recordedAt
        : Date.now();
    set((s) => {
      const current = Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)
        ? (s.workspaces[workspaceKey] ?? EMPTY_WORKSPACE)
        : EMPTY_WORKSPACE;
      const sample: LocalRunSample = {
        durationMs: normalizedDuration,
        recordedAt: safeRecordedAt,
        ...(label && label.trim() ? { label: label.trim() } : {}),
      };
      const history = [...current.history, sample].slice(-MAX_HISTORY_SAMPLES);
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: {
          ...current,
          history,
        },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  clearHistory: (workspaceKey) => {
    if (!isSafeWorkspaceKey(workspaceKey)) return;
    set((s) => {
      if (!Object.prototype.hasOwnProperty.call(s.workspaces, workspaceKey)) return s;
      const current = s.workspaces[workspaceKey];
      if (!current) return s;
      const next: Record<string, CiWorkspaceState> = {
        ...s.workspaces,
        [workspaceKey]: {
          ...current,
          history: [],
        },
      };
      saveWorkspaces(next);
      return { workspaces: next };
    });
  },

  hydrate: () => set({ workspaces: loadWorkspaces() }),
}));
