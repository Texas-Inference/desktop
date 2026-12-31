import { create } from "zustand";
import type { ProjectMeta } from "../core/types.gen";
import {
  approveDraft,
  coordinateCrossProjectBrief,
  DEFAULT_PROJECT_FOLDERS,
  DEFAULT_TREND_SIGNALS,
  rejectDraft,
  reviseDraft,
  type MarketingChannel,
  type MarketingDraft,
  type ProjectFolder,
  type TrendSignal,
} from "../lib/marketingCoordinator";

/** Stable preservation key so toggling or adding folders never drops edits/approvals when indices shift. */
export function marketingDraftKey(projectId: string, channel: MarketingChannel): string {
  return `${projectId}:${channel}`;
}

/** Converts a real desktop `ProjectMeta` into a marketing coordinator folder entry. */
export function projectMetaToFolder(project: ProjectMeta): ProjectFolder {
  return {
    id: project.id,
    name: project.name,
    path: project.root,
    brandVoice: "Direct, technical, grounded in concrete shipped work.",
    recentShippedItems: [`Shipped latest verified changes in ${project.name}`],
    enabled: !project.missing,
  };
}

/** Merges freshly synthesized drafts with any user-edited, approved, or rejected drafts. */
function mergePreservedDrafts(
  fresh: MarketingDraft[],
  preserved: Record<string, MarketingDraft>,
): MarketingDraft[] {
  return fresh.map((draft) => {
    const kept = preserved[marketingDraftKey(draft.projectId, draft.channel)];
    return kept ? { ...kept } : draft;
  });
}

export interface AddFolderInput {
  name: string;
  path: string;
  brandVoice?: string;
  recentShipped?: string;
}

interface MarketingState {
  initialized: boolean;
  seededFromDefaults: boolean;
  syncedFromReal: boolean;
  customFolderIds: Record<string, boolean>;
  projects: ProjectFolder[];
  signals: TrendSignal[];
  drafts: MarketingDraft[];
  /** Preserved user-modified/approved/rejected drafts keyed by `${projectId}:${channel}`. */
  preserved: Record<string, MarketingDraft>;
  ensureInitialized(
    realProjects: ProjectMeta[],
    explicitProjects?: ProjectFolder[],
    explicitSignals?: TrendSignal[],
  ): void;
  toggleProject(id: string): void;
  addProjectFolder(input: AddFolderInput): void;
  synthesize(): void;
  approve(id: string): void;
  reject(id: string, reason?: string): void;
  revise(id: string, patch: { hook: string; body: string; isThread?: boolean }): void;
  pruneProjects(keepIds: Iterable<string>): void;
}

function dedupeRealProjects(realProjects: ProjectMeta[]): ProjectMeta[] {
  const byId = new Map<string, ProjectMeta>();
  for (const p of realProjects) byId.set(p.id, p);
  return [...byId.values()];
}

export function resolveSeedProjects(
  realProjects: ProjectMeta[],
  explicitProjects?: ProjectFolder[],
): { projects: ProjectFolder[]; fromDefaults: boolean } {
  if (explicitProjects) return { projects: explicitProjects, fromDefaults: false };
  const uniqueReal = dedupeRealProjects(realProjects);
  if (uniqueReal.length > 0) {
    return { projects: uniqueReal.map(projectMetaToFolder), fromDefaults: false };
  }
  return { projects: DEFAULT_PROJECT_FOLDERS, fromDefaults: true };
}

function sameFolders(a: ProjectFolder[], b: ProjectFolder[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (!x || !y) return false;
    if (x.id !== y.id || x.name !== y.name || x.path !== y.path || x.enabled !== y.enabled) {
      return false;
    }
  }
  return true;
}

export const useMarketing = create<MarketingState>()((set) => ({
  initialized: false,
  seededFromDefaults: false,
  syncedFromReal: false,
  customFolderIds: {},
  projects: [],
  signals: DEFAULT_TREND_SIGNALS,
  drafts: [],
  preserved: {},

  ensureInitialized: (realProjects, explicitProjects, explicitSignals) =>
    set((s) => {
      if (!s.initialized) {
        const { projects, fromDefaults } = resolveSeedProjects(realProjects, explicitProjects);
        const signals = explicitSignals ?? DEFAULT_TREND_SIGNALS;
        const drafts = mergePreservedDrafts(
          coordinateCrossProjectBrief(projects, signals).drafts,
          s.preserved,
        );
        return {
          initialized: true,
          seededFromDefaults: fromDefaults,
          syncedFromReal: !explicitProjects,
          projects,
          signals,
          drafts,
        };
      }

      if (explicitProjects || !s.syncedFromReal) return s;

      const uniqueReal = dedupeRealProjects(realProjects);

      // Upgrade away from hardcoded fallback defaults as soon as real projects arrive,
      // keeping any custom folders the user added and any preserved drafts for matching IDs.
      if (s.seededFromDefaults && uniqueReal.length > 0) {
        const custom = s.projects.filter((p) => s.customFolderIds[p.id]);
        const realIds = new Set(uniqueReal.map((p) => p.id));
        const nextProjects = [
          ...uniqueReal.map(projectMetaToFolder),
          ...custom.filter((p) => !realIds.has(p.id)),
        ];
        const keepIds = new Set(nextProjects.map((p) => p.id));
        const nextPreserved: Record<string, MarketingDraft> = {};
        for (const [k, d] of Object.entries(s.preserved)) {
          if (keepIds.has(d.projectId)) nextPreserved[k] = d;
        }
        const drafts = mergePreservedDrafts(
          coordinateCrossProjectBrief(nextProjects, s.signals).drafts,
          nextPreserved,
        );
        return {
          seededFromDefaults: false,
          projects: nextProjects,
          preserved: nextPreserved,
          drafts,
        };
      }

      if (s.seededFromDefaults) return s;

      // Sync real project additions and removals while keeping toggle states, custom folders, and preserved drafts.
      const existingById = new Map(s.projects.map((p) => [p.id, p]));
      const realIds = new Set(uniqueReal.map((p) => p.id));
      const syncedReal: ProjectFolder[] = uniqueReal.map((rp) => {
        const prev = existingById.get(rp.id);
        return prev ? { ...prev, name: rp.name, path: rp.root } : projectMetaToFolder(rp);
      });
      const custom = s.projects.filter((p) => s.customFolderIds[p.id] && !realIds.has(p.id));
      const nextProjects = [...syncedReal, ...custom];
      if (sameFolders(s.projects, nextProjects)) return s;

      const keepIds = new Set(nextProjects.map((p) => p.id));
      const nextPreserved: Record<string, MarketingDraft> = {};
      for (const [k, d] of Object.entries(s.preserved)) {
        if (keepIds.has(d.projectId)) nextPreserved[k] = d;
      }
      const drafts = mergePreservedDrafts(
        coordinateCrossProjectBrief(nextProjects, s.signals).drafts,
        nextPreserved,
      );
      return {
        projects: nextProjects,
        preserved: nextPreserved,
        drafts,
      };
    }),

  toggleProject: (id) =>
    set((s) => {
      const projects = s.projects.map((p) =>
        p.id === id ? { ...p, enabled: p.enabled === false ? true : false } : p,
      );
      const drafts = mergePreservedDrafts(
        coordinateCrossProjectBrief(projects, s.signals).drafts,
        s.preserved,
      );
      return { projects, drafts };
    }),

  addProjectFolder: ({ name, path, brandVoice, recentShipped }) =>
    set((s) => {
      const cleanName = name.trim();
      const cleanPath = path.trim();
      if (!cleanName || !cleanPath) return s;
      const slug = cleanName
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "");
      const existingIds = new Set(s.projects.map((p) => p.id));
      let n = s.projects.length + 1;
      let id = `${slug || "project"}-${n}`;
      while (existingIds.has(id)) {
        n += 1;
        id = `${slug || "project"}-${n}`;
      }
      const folder: ProjectFolder = {
        id,
        name: cleanName,
        path: cleanPath,
        brandVoice: brandVoice?.trim() || "Direct, clear, concrete shipping updates.",
        recentShippedItems: [recentShipped?.trim() || `Shipped latest milestone in ${cleanName}`],
        enabled: true,
      };
      const projects = [...s.projects, folder];
      const drafts = mergePreservedDrafts(
        coordinateCrossProjectBrief(projects, s.signals).drafts,
        s.preserved,
      );
      return {
        projects,
        drafts,
        customFolderIds: { ...s.customFolderIds, [id]: true },
      };
    }),

  synthesize: () =>
    set((s) => ({
      drafts: mergePreservedDrafts(
        coordinateCrossProjectBrief(s.projects, s.signals).drafts,
        s.preserved,
      ),
    })),

  approve: (id) =>
    set((s) => {
      let nextPreserved = s.preserved;
      const drafts = s.drafts.map((d) => {
        if (d.id !== id) return d;
        const updated = approveDraft(d);
        nextPreserved = {
          ...nextPreserved,
          [marketingDraftKey(updated.projectId, updated.channel)]: updated,
        };
        return updated;
      });
      return { drafts, preserved: nextPreserved };
    }),

  reject: (id, reason) =>
    set((s) => {
      let nextPreserved = s.preserved;
      const drafts = s.drafts.map((d) => {
        if (d.id !== id) return d;
        const updated = rejectDraft(d, reason);
        nextPreserved = {
          ...nextPreserved,
          [marketingDraftKey(updated.projectId, updated.channel)]: updated,
        };
        return updated;
      });
      return { drafts, preserved: nextPreserved };
    }),

  revise: (id, patch) =>
    set((s) => {
      let nextPreserved = s.preserved;
      const drafts = s.drafts.map((d) => {
        if (d.id !== id) return d;
        const updated = reviseDraft(d, patch);
        nextPreserved = {
          ...nextPreserved,
          [marketingDraftKey(updated.projectId, updated.channel)]: updated,
        };
        return updated;
      });
      return { drafts, preserved: nextPreserved };
    }),

  pruneProjects: (keepIds) =>
    set((s) => {
      if (!s.initialized) return s;
      const keep = new Set(keepIds);
      const projects = s.projects.filter((p) => keep.has(p.id) || s.customFolderIds[p.id]);
      const keptProjectIds = new Set(projects.map((p) => p.id));
      const preserved: Record<string, MarketingDraft> = {};
      for (const [k, d] of Object.entries(s.preserved)) {
        if (keptProjectIds.has(d.projectId)) preserved[k] = d;
      }
      const drafts = s.drafts.filter((d) => keptProjectIds.has(d.projectId));
      return { projects, preserved, drafts };
    }),
}));
