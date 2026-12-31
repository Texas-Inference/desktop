import { FileDiff, FolderTree, Users, Workflow, X } from "lucide-react";
import type { ReactNode } from "react";
import type { CoreClient } from "../core/client";
import type { ChangeKind } from "../core/types.gen";
import { useAgents } from "../hooks/useAgents";
import { baseName } from "../lib/tree";
import { useChats } from "../stores/chats";
import { useProjects } from "../stores/projects";
import { useUi, type DockTab } from "../stores/ui";
import { AgentRoster } from "./AgentsPanel";
import { SIDEBAR_WIDTH } from "./AppShell";
import { ChangesList } from "./ChangesList";
import { FilePreview } from "./FilePreview";
import { FileTree } from "./FileTree";
import { GraphView } from "./GraphView";

/** Width of the right column in Code mode. */
export const CODE_SIDE_WIDTH = 452;

export interface CodeLayoutProps {
  client: CoreClient | null;
  sidebar: ReactNode;
  /** The chat at full height, with the composer and the terminal panel. */
  chat: ReactNode;
  chatId: string | null;
  projectId: string | null;
}

const EMPTY_TREE: string[] = [];

const SIDE_TABS: Array<{ id: DockTab; label: string; Icon: typeof FileDiff }> = [
  { id: "changes", label: "Changes", Icon: FileDiff },
  { id: "files", label: "Files", Icon: FolderTree },
  { id: "agents", label: "Agents", Icon: Users },
  { id: "graph", label: "Graph", Icon: Workflow },
];

/** The right column: Changes with the diff by default, then Files, Agents, and the Graph. */
function SideColumn({ client, chatId, projectId }: Omit<CodeLayoutProps, "sidebar" | "chat">) {
  const tab = useUi((s) => s.dockTab);
  const setTab = useUi((s) => s.setDockTab);
  const setPopout = useUi((s) => s.setGraphPopout);
  const selectedPath = useUi((s) => s.selectedPath);
  const selectPath = useUi((s) => s.selectPath);
  const showDiff = useUi((s) => s.showDiff);
  const setShowDiff = useUi((s) => s.setShowDiff);
  const tree = useProjects((s) => (projectId ? s.trees[projectId] : undefined)) ?? EMPTY_TREE;
  const { log, agents, summary, escalations } = useAgents(chatId);
  const changeMap: Record<string, ChangeKind> = Object.fromEntries(
    log.changes.map((c) => [c.path, c.kind]),
  );
  // Diffs up front: with nothing picked, Changes shows the newest modified file with its diff.
  const modified = [...log.changes].reverse().find((c) => c.kind === "modified");
  const newest = (modified ?? log.changes[log.changes.length - 1])?.path ?? null;
  const path = selectedPath ?? (tab === "changes" ? newest : null);
  const diff = selectedPath ? showDiff : true;
  const counts: Record<DockTab, number | null> = {
    changes: log.changes.length || null,
    files: null,
    agents: agents.length || null,
    graph: null,
  };
  const onWikilink = (target: string) => {
    const want = target.toLowerCase().replace(/\.md$/, "");
    const hit = tree.find((p) => baseName(p).toLowerCase().replace(/\.md$/, "") === want);
    if (hit) selectPath(hit);
  };

  return (
    <section
      data-region="side"
      aria-label="Side panel"
      style={{ width: `${CODE_SIDE_WIDTH}px` }}
      className="flex min-h-0 shrink-0 flex-col overflow-hidden border-l border-line bg-sunken"
    >
      <div
        role="tablist"
        aria-label="Side panel"
        className="flex h-12 shrink-0 items-center gap-0.5 border-b border-line px-2"
      >
        {SIDE_TABS.map(({ id, label, Icon }) => {
          const on = tab === id;
          return (
            <button
              key={id}
              role="tab"
              type="button"
              aria-selected={on}
              onClick={() => setTab(id)}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12px] font-medium transition-colors ${
                on
                  ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
                  : "text-ink-3 hover:text-ink"
              }`}
            >
              <Icon size={12.5} />
              {label}
              {counts[id] !== null && (
                <span
                  className={`rounded-full px-1.5 text-[10.5px] tabular-nums ${on ? "bg-accent text-accent-ink" : "bg-raised text-ink-2"}`}
                >
                  {counts[id]}
                </span>
              )}
            </button>
          );
        })}
      </div>
      <div
        role="tabpanel"
        aria-label={SIDE_TABS.find((t) => t.id === tab)?.label}
        className="flex min-h-0 flex-1 flex-col"
      >
        {tab === "agents" && (
          <div className="min-h-0 flex-1 overflow-y-auto">
            <AgentRoster agents={agents} summary={summary} escalations={escalations} />
          </div>
        )}
        {tab === "graph" && (
          <GraphView
            key={chatId ?? "none"}
            chatId={chatId}
            compact
            onPopOut={() => setPopout(true)}
          />
        )}
        {(tab === "changes" || tab === "files") && projectId && (
          <>
            <div className="max-h-[38%] shrink-0 overflow-y-auto border-b border-line">
              {tab === "changes" ? (
                <ChangesList
                  changes={log.changes}
                  selected={path}
                  onSelect={(p) => {
                    selectPath(p);
                    setShowDiff(true);
                  }}
                />
              ) : (
                <FileTree
                  paths={tree}
                  changes={changeMap}
                  selected={selectedPath}
                  onSelect={selectPath}
                />
              )}
            </div>
            {path ? (
              <div className="flex min-h-0 flex-1 flex-col [&>section]:border-t-0">
                <FilePreview
                  client={client}
                  projectId={projectId}
                  path={path}
                  change={changeMap[path]}
                  showDiff={diff}
                  onShowDiff={setShowDiff}
                  onClose={() => selectPath(null)}
                  onWikilink={onWikilink}
                />
              </div>
            ) : (
              <p className="flex flex-1 items-center justify-center text-[12.5px] text-ink-3">
                {tab === "changes" ? "No changes in this chat yet." : "Pick a file to preview it."}
              </p>
            )}
          </>
        )}
      </div>
    </section>
  );
}

/** The graph popped out to the whole window. */
function GraphPopout({ chatId }: { chatId: string | null }) {
  const title = useChats((s) => (chatId ? s.chats[chatId]?.title : undefined));
  const close = useUi((s) => s.setGraphPopout);
  return (
    <div
      role="dialog"
      aria-label="Workflow graph, full window"
      onKeyDown={(e) => e.key === "Escape" && close(false)}
      className="fixed inset-0 z-40 flex flex-col bg-canvas"
    >
      <header className="flex h-12 shrink-0 items-center gap-2.5 border-b border-line px-4">
        <Workflow size={14} className="text-accent" />
        <span className="text-[13px] font-semibold">Workflow</span>
        {title && <span className="min-w-0 truncate text-[12px] text-ink-3">{title}</span>}
        <button
          type="button"
          autoFocus
          onClick={() => close(false)}
          className="ml-auto inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium hover:border-ink-3"
        >
          <X size={12} />
          Close
        </button>
      </header>
      <GraphView key={chatId ?? "none"} chatId={chatId} />
    </div>
  );
}

/**
 * Code mode (founder, round 3: "the middle space is wasted on a graph. the
 * terminal is small and not a real terminal"). Like Cursor, Claude Code
 * desktop, and VS Code with an agent panel: the chat at full height in the
 * center with a large composer, the user's own terminal docked below it, and
 * a right column with Changes and diffs first, then Files, Agents, and the
 * Graph, which can pop out to the whole window. Same stores as Work mode.
 */
export function CodeLayout({ client, sidebar, chat, chatId, projectId }: CodeLayoutProps) {
  const popout = useUi((s) => s.graphPopout);
  return (
    <div data-mode="code" className="flex h-screen w-screen overflow-hidden bg-canvas text-ink">
      <aside
        data-region="sidebar"
        style={{ width: `${SIDEBAR_WIDTH}px` }}
        className="flex shrink-0 flex-col border-r border-line bg-sunken"
      >
        {sidebar}
      </aside>
      <section data-region="chat" className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        {chat}
      </section>
      <SideColumn client={client} chatId={chatId} projectId={projectId} />
      {popout && <GraphPopout chatId={chatId} />}
    </div>
  );
}
