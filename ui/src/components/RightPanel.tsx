import { Brain, Plus, Users, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { CoreClient } from "../core/client";
import type { ChangeKind } from "../core/types.gen";
import { baseName } from "../lib/tree";
import { useBoard } from "../stores/board";
import { EMPTY_LOG, useEvents } from "../stores/events";
import { useProjects } from "../stores/projects";
import {
  CORE_PANEL_TABS,
  EXTRA_PANEL_TABS,
  useUi,
  visiblePanelTabs,
  type PanelTab,
} from "../stores/ui";
import { ChatAgents } from "./AgentsPanel";
import { ChangesList } from "./ChangesList";
import { FilePreview } from "./FilePreview";
import { FileTree } from "./FileTree";
import { TaskList } from "./TaskList";
import { IconButton } from "./ui";

const EMPTY_TREE: string[] = [];

const TAB_LABELS: Record<PanelTab, string> = {
  files: "Files",
  changes: "Changes",
  tasks: "Tasks",
  agents: "Agents",
  brain: "Company Brain",
  team: "Team",
};

export interface RightPanelProps {
  client: CoreClient | null;
  projectId: string | null;
  chatId: string | null;
}

export function RightPanel({ client, projectId, chatId }: RightPanelProps) {
  const tab = useUi((s) => s.tab);
  const setTab = useUi((s) => s.setTab);
  const setView = useUi((s) => s.setView);
  const hiddenTabs = useUi((s) => s.hiddenTabs);
  const enabledExtraTabs = useUi((s) => s.enabledExtraTabs);
  const hideTab = useUi((s) => s.hideTab);
  const restoreTab = useUi((s) => s.restoreTab);
  const selectedPath = useUi((s) => s.selectedPath);
  const selectPath = useUi((s) => s.selectPath);
  const showDiff = useUi((s) => s.showDiff);
  const setShowDiff = useUi((s) => s.setShowDiff);
  const closePanel = useUi((s) => s.closePanel);
  const log = useEvents((s) => (chatId ? s.logs[chatId] : undefined)) ?? EMPTY_LOG;
  const tree = useProjects((s) => (projectId ? s.trees[projectId] : undefined)) ?? EMPTY_TREE;

  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (menuRef.current && e.target instanceof Node && menuRef.current.contains(e.target)) {
        return;
      }
      setMenuOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  const visibleTabs = visiblePanelTabs(hiddenTabs, enabledExtraTabs);
  const activeTab: PanelTab = visibleTabs.includes(tab) ? tab : (visibleTabs[0] ?? "files");
  const hiddenCoreTabs = CORE_PANEL_TABS.filter((id) => Boolean(hiddenTabs[id]));
  const availableExtraTabs = EXTRA_PANEL_TABS.filter(
    (id) => !enabledExtraTabs[id] || Boolean(hiddenTabs[id]),
  );
  const hasRestorableTabs = hiddenCoreTabs.length > 0 || availableExtraTabs.length > 0;

  const changeMap: Record<string, ChangeKind> = Object.fromEntries(
    log.changes.map((c) => [c.path, c.kind]),
  );
  const pending = log.tasks.filter((t) => t.state !== "note" && t.state !== "done").length;
  const subagents = Object.values(log.tools).filter((t) => t.call.category === "subagent").length;
  const counts: Record<PanelTab, number | null> = {
    files: null,
    changes: log.changes.length || null,
    tasks: pending || null,
    agents: subagents > 0 ? subagents + 1 : null,
    brain: null,
    team: null,
  };

  const previewTab = activeTab === "files" || activeTab === "changes";

  const onWikilink = (target: string) => {
    const want = target.toLowerCase().replace(/\.md$/, "");
    const hit = tree.find((p) => baseName(p).toLowerCase().replace(/\.md$/, "") === want);
    if (hit) selectPath(hit);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex h-12 shrink-0 items-center gap-1 border-b border-line pr-2 pl-3">
        <div
          role="tablist"
          aria-label="Right panel"
          className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto"
        >
          {visibleTabs.map((id) => {
            const label = TAB_LABELS[id];
            const on = activeTab === id;
            const canHide = visibleTabs.length > 1;
            return (
              <div key={id} className="group/tab relative inline-flex shrink-0 items-center">
                <button
                  role="tab"
                  type="button"
                  aria-selected={on}
                  onClick={() => setTab(id)}
                  className={`relative inline-flex items-center gap-1.5 rounded-md py-1 pl-2.5 text-[12.5px] font-medium transition-colors ${
                    canHide ? "pr-5" : "pr-2.5"
                  } ${
                    on
                      ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
                      : "text-ink-3 hover:text-ink"
                  }`}
                >
                  {label}
                  {counts[id] !== null && (
                    <span
                      className={`rounded-full px-1.5 text-[10.5px] tabular-nums ${
                        on ? "bg-accent text-accent-ink" : "bg-raised text-ink-2"
                      }`}
                    >
                      {counts[id]}
                    </span>
                  )}
                </button>
                {canHide && (
                  <button
                    type="button"
                    aria-label={`Hide ${label} tab`}
                    title={`Hide ${label}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      hideTab(id);
                    }}
                    className="absolute right-1 inline-flex h-4 w-4 items-center justify-center rounded text-ink-3 opacity-0 transition group-focus-within/tab:opacity-100 group-hover/tab:opacity-100 hover:bg-raised hover:text-ink focus:opacity-100"
                  >
                    <X size={10} />
                  </button>
                )}
              </div>
            );
          })}
        </div>

        <div ref={menuRef} className="relative shrink-0">
          <IconButton
            label="Customize tabs"
            aria-expanded={menuOpen}
            disabled={!hasRestorableTabs}
            className="disabled:opacity-40"
            onClick={() => setMenuOpen((open) => !open)}
          >
            <Plus size={14} />
          </IconButton>
          {menuOpen && hasRestorableTabs && (
            <div
              role="menu"
              aria-label="Add or restore tabs"
              className="absolute top-full right-0 z-40 mt-1 min-w-[176px] rounded-lg border border-line-strong bg-surface p-1 shadow-card"
            >
              {hiddenCoreTabs.length > 0 && (
                <>
                  <p className="px-2 py-1 text-[10px] font-semibold tracking-wider text-ink-3 uppercase">
                    Restore tab
                  </p>
                  {hiddenCoreTabs.map((id) => (
                    <button
                      key={id}
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        restoreTab(id);
                        setMenuOpen(false);
                      }}
                      className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[12px] font-medium text-ink transition hover:bg-raised"
                    >
                      <Plus size={12} className="text-ink-3" />
                      {TAB_LABELS[id]}
                    </button>
                  ))}
                </>
              )}
              {availableExtraTabs.length > 0 && (
                <>
                  <p className="px-2 py-1 text-[10px] font-semibold tracking-wider text-ink-3 uppercase">
                    Add workspace tab
                  </p>
                  {availableExtraTabs.map((id) => (
                    <button
                      key={id}
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        restoreTab(id);
                        setMenuOpen(false);
                      }}
                      className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[12px] font-medium text-ink transition hover:bg-raised"
                    >
                      {id === "brain" ? (
                        <Brain size={12} className="text-accent" />
                      ) : (
                        <Users size={12} className="text-accent" />
                      )}
                      {TAB_LABELS[id]}
                    </button>
                  ))}
                </>
              )}
            </div>
          )}
        </div>

        <IconButton label="Close right panel" onClick={() => closePanel(chatId)}>
          <X size={14} />
        </IconButton>
      </div>
      <div
        role="tabpanel"
        aria-label={TAB_LABELS[activeTab]}
        className={`min-h-0 overflow-y-auto ${selectedPath && previewTab ? "max-h-[40%] shrink-0" : "flex-1"}`}
      >
        {!projectId && activeTab !== "brain" && activeTab !== "team" && (
          <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">No project selected.</p>
        )}
        {projectId && activeTab === "files" && (
          <FileTree
            paths={tree}
            changes={changeMap}
            selected={selectedPath}
            onSelect={selectPath}
          />
        )}
        {projectId && activeTab === "changes" && (
          <ChangesList
            changes={log.changes}
            selected={selectedPath}
            onSelect={(p) => {
              selectPath(p);
              setShowDiff(true);
            }}
          />
        )}
        {projectId && activeTab === "tasks" && <TaskList tasks={log.tasks} />}
        {projectId && activeTab === "agents" && <ChatAgents chatId={chatId} />}
        {activeTab === "brain" && (
          <div className="space-y-3 p-4">
            <div className="flex items-center gap-2">
              <Brain size={15} className="text-accent" />
              <h3 className="text-[13px] font-semibold text-ink">Company Brain</h3>
            </div>
            <p className="text-[12px] leading-relaxed text-ink-2">
              Open the full Board &amp; Ops workspace for the 8-GPU Stacking Queue, dependency
              graph, and live Obsidian board.
            </p>
            <div className="flex flex-wrap gap-2">
              <button
                type="button"
                onClick={() => {
                  useBoard.getState().setActiveTab("gpu-queue");
                  setView("board");
                }}
                className="rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90"
              >
                Open GPU Queue
              </button>
              <button
                type="button"
                onClick={() => {
                  useBoard.getState().setActiveTab("kanban");
                  setView("board");
                }}
                className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium text-ink hover:border-ink-3"
              >
                Open Board &amp; Ops
              </button>
            </div>
          </div>
        )}
        {activeTab === "team" && (
          <div className="space-y-3 p-4">
            <div className="flex items-center gap-2">
              <Users size={15} className="text-accent" />
              <h3 className="text-[13px] font-semibold text-ink">Team</h3>
            </div>
            <p className="text-[12px] leading-relaxed text-ink-2">
              Review agent PIP scorecards, bounded meeting rooms, and Executive Desk escalations.
            </p>
            <div className="flex flex-wrap gap-2">
              <button
                type="button"
                onClick={() => {
                  useBoard.getState().setActiveTab("team");
                  setView("board");
                }}
                className="rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90"
              >
                Open Team Ops
              </button>
              <button
                type="button"
                onClick={() => setView("desk")}
                className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium text-ink hover:border-ink-3"
              >
                Executive Desk
              </button>
            </div>
          </div>
        )}
      </div>
      {projectId && selectedPath && previewTab && (
        <FilePreview
          client={client}
          projectId={projectId}
          path={selectedPath}
          change={changeMap[selectedPath]}
          showDiff={showDiff}
          onShowDiff={setShowDiff}
          onClose={() => selectPath(null)}
          onWikilink={onWikilink}
        />
      )}
    </div>
  );
}
