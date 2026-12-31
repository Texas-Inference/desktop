import { create } from "zustand";
import type { ChangedPath, ProjectMeta } from "../core/types.gen";

interface ProjectsState {
  projects: ProjectMeta[];
  /** Project id to project-relative paths. Folders end with `/`. */
  trees: Record<string, string[]>;
  collapsed: Record<string, boolean>;
  setProjects(projects: ProjectMeta[]): void;
  setTree(projectId: string, paths: string[]): void;
  applyChanges(projectId: string, paths: ChangedPath[]): void;
  toggle(projectId: string, defaultOpen?: boolean): void;
  /** The project's auto mode default for new chats (spec 6.8.1): the user's last choice. */
  setAutoModeDefault(projectId: string, on: boolean): void;
  pruneProjects(keepIds: Iterable<string>): void;
}

export const useProjects = create<ProjectsState>()((set) => ({
  projects: [],
  trees: {},
  collapsed: {},
  setProjects: (projects) =>
    set((s) => {
      const byId = new Map<string, ProjectMeta>();
      for (const p of projects) byId.set(p.id, p);
      const unique = [...byId.values()];
      const keep = new Set(byId.keys());
      const trees: Record<string, string[]> = {};
      for (const [id, paths] of Object.entries(s.trees)) {
        if (keep.has(id)) trees[id] = paths;
      }
      const collapsed: Record<string, boolean> = {};
      for (const [id, val] of Object.entries(s.collapsed)) {
        if (keep.has(id)) collapsed[id] = val;
      }
      return { projects: unique, trees, collapsed };
    }),
  setTree: (projectId, paths) => set((s) => ({ trees: { ...s.trees, [projectId]: paths } })),
  applyChanges: (projectId, changes) =>
    set((s) => {
      const tree = new Set(s.trees[projectId] ?? []);
      for (const c of changes) {
        if (c.kind === "deleted") tree.delete(c.path);
        else tree.add(c.path);
      }
      return { trees: { ...s.trees, [projectId]: [...tree] } };
    }),
  setAutoModeDefault: (projectId, on) =>
    set((s) => ({
      projects: s.projects.map((p) => (p.id === projectId ? { ...p, autoModeDefault: on } : p)),
    })),
  toggle: (projectId, defaultOpen = true) =>
    set((s) => {
      const currentlyOpen = projectId in s.collapsed ? !s.collapsed[projectId] : defaultOpen;
      return { collapsed: { ...s.collapsed, [projectId]: currentlyOpen } };
    }),
  pruneProjects: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      const projects = s.projects.filter((p) => keep.has(p.id));
      let changed = projects.length !== s.projects.length;
      const trees: Record<string, string[]> = {};
      for (const [id, paths] of Object.entries(s.trees)) {
        if (keep.has(id)) trees[id] = paths;
        else changed = true;
      }
      const collapsed: Record<string, boolean> = {};
      for (const [id, val] of Object.entries(s.collapsed)) {
        if (keep.has(id)) collapsed[id] = val;
        else changed = true;
      }
      return changed ? { projects, trees, collapsed } : s;
    }),
}));
