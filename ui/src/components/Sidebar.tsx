import {
  Code2,
  FlaskConical,
  FolderOpen,
  FolderPlus,
  Kanban,
  LampDesk,
  MessageSquareText,
  Settings,
  SquarePen,
} from "lucide-react";
import { useState } from "react";
import type { AttestationReport } from "../core/client";
import { useBoard } from "../stores/board";
import { useChats } from "../stores/chats";
import { modeOf, useUi, type AppMode } from "../stores/ui";
import { AttestationChecker } from "./AttestationChecker";
import { ConnectionChip } from "./ConnectionChip";
import { ProjectList } from "./ProjectList";
import { useWaitingItems } from "./ExecutiveDesk";
import { BrandGlyph, IconButton } from "./ui";

export interface SidebarProps {
  onSelectChat(chatId: string): void;
  /** Renames a chat from the sidebar context menu. */
  onRenameChat?(chatId: string, title: string): void | Promise<void>;
  /** Archives or unarchives a chat from the sidebar context menu. */
  onToggleArchiveChat?(chatId: string, archived: boolean): void | Promise<void>;
  /** Deletes a chat from the sidebar and selects the next chat or opens a fresh draft. */
  onDeleteChat?(chatId: string): void | Promise<void>;
  /** Called when a project folder is expanded so its file tree can be lazy-loaded. */
  onExpandProject?(projectId: string): void;
  onOpenDesk(): void;
  deskActive: boolean;
  onOpenBoard?(): void;
  boardActive?: boolean;
  onOpenEvalLab?(): void;
  evalLabActive?: boolean;
  onOpenSettings?(): void;
  /** A new chat in the selected project. */
  onNewChat?(): void;
  /** Open an existing folder as a project (native picker and confirm in the core). */
  onAddProject?(): void;
  /** Create a new project folder inside a chosen parent directory. */
  onCreateProject?(parentFolder: string, name: string): void | Promise<void>;
  /** Native folder picker for choosing a parent directory in New project. */
  onPickParentFolder?(): Promise<string | null>;
  /** Default parent directory for creating new project folders. */
  defaultProjectsFolder?: string;
  /** True while a folder picker / open_project flow is in flight. */
  addingProject?: boolean;
  /** Locate a moved project folder. */
  onLocateProject?(projectId: string): void | Promise<void>;
  /** Error from adding a project. */
  projectError?: string | null;
  /** Runs a live 4-step security attestation verification against the active endpoint. */
  onVerifyAttestation?(): Promise<AttestationReport>;
  /** Changes whenever the active endpoint, transport, or API key changes. */
  attestationEndpointKey?: string | number;
}

/** Live Markdown/Obsidian board, dependency graph, PIP scorecards, and bounded meetings. */
function BoardNavItem({ active, onOpen }: { active: boolean; onOpen(): void }) {
  const decisionCount = useBoard((s) => s.snapshot?.decisions.length ?? 0);
  return (
    <button
      type="button"
      onClick={onOpen}
      aria-current={active ? "page" : undefined}
      className={`flex w-full items-center gap-2 rounded-md px-2.5 py-[7px] text-left text-[12.5px] font-medium transition-colors ${
        active ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]" : "text-ink hover:bg-raised"
      }`}
    >
      <Kanban size={14} className={decisionCount > 0 ? "text-decide" : "text-ink-3"} />
      <span className="flex-1">Board &amp; Ops</span>
      {decisionCount > 0 && (
        <span
          aria-label={`${decisionCount} decisions waiting`}
          className="min-w-[20px] rounded-full bg-decide px-1.5 text-center text-[11px] font-semibold text-white tabular-nums dark:text-[#2a0f06]"
        >
          {decisionCount}
        </span>
      )}
    </button>
  );
}

/** Pinned above Projects: the Executive Desk, with the count of everything that needs the user. */
function DeskNavItem({ active, onOpen }: { active: boolean; onOpen(): void }) {
  const items = useWaitingItems();
  const count = items.length;
  const decide = items.some((i) => i.kind === "escalation");
  return (
    <button
      type="button"
      onClick={onOpen}
      aria-current={active ? "page" : undefined}
      className={`flex w-full items-center gap-2 rounded-md px-2.5 py-[7px] text-left text-[12.5px] font-medium transition-colors ${
        active ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]" : "text-ink hover:bg-raised"
      }`}
    >
      <LampDesk size={14} className={count > 0 ? "text-accent" : "text-ink-3"} />
      <span className="flex-1">Executive Desk</span>
      <span
        aria-label={`${count} need you`}
        data-count={count}
        className={`min-w-[20px] rounded-full px-1.5 text-center text-[11px] font-semibold tabular-nums ${
          decide
            ? "bg-decide text-white dark:text-[#2a0f06]"
            : count > 0
              ? "bg-amber-line text-[#2a1c05]"
              : "bg-raised text-ink-3"
        }`}
      >
        {count}
      </span>
    </button>
  );
}

/**
 * Two interfaces in one app (spec 10.6), like the Claude app's chat and Code.
 * The mode belongs to the open project and is saved per project.
 */
export function ModeSwitch() {
  const projectId = useChats((s) =>
    s.selectedChatId ? (s.chats[s.selectedChatId]?.projectId ?? null) : null,
  );
  const mode = useUi((s) => modeOf(s.modes, projectId));
  const setMode = useUi((s) => s.setMode);
  const setView = useUi((s) => s.setView);
  const items: Array<{ id: AppMode; label: string; Icon: typeof Code2 }> = [
    { id: "work", label: "Work", Icon: MessageSquareText },
    { id: "code", label: "Code", Icon: Code2 },
  ];
  return (
    <div
      role="radiogroup"
      aria-label="Interface"
      className="grid grid-cols-2 gap-0.5 rounded-lg border border-line bg-raised/70 p-0.5"
    >
      {items.map(({ id, label, Icon }) => {
        const on = mode === id;
        return (
          <button
            key={id}
            role="radio"
            type="button"
            aria-checked={on}
            disabled={!projectId}
            title={
              id === "work"
                ? "Chat first, with files, changes, tasks, and agents beside it"
                : "Graph, agents, diffs, and the terminal up front, for coding and agent workflows"
            }
            onClick={() => {
              if (!projectId) return;
              setMode(projectId, id);
              setView("chat");
            }}
            className={`inline-flex items-center justify-center gap-1.5 rounded-md py-[5px] text-[12px] font-medium transition disabled:opacity-50 ${
              on
                ? "bg-surface text-ink shadow-[0_1px_2px_rgb(40_30_10/10%),0_0_0_1px_var(--line)]"
                : "text-ink-3 hover:text-ink"
            }`}
          >
            <Icon size={13} className={on ? "text-accent" : ""} />
            {label}
          </button>
        );
      })}
    </div>
  );
}

export function Sidebar({
  onSelectChat,
  onRenameChat,
  onToggleArchiveChat,
  onDeleteChat,
  onExpandProject,
  onOpenDesk,
  deskActive,
  onOpenBoard,
  boardActive = false,
  onOpenEvalLab,
  evalLabActive = false,
  onOpenSettings,
  onNewChat,
  onAddProject,
  onCreateProject,
  onPickParentFolder,
  defaultProjectsFolder = "",
  addingProject = false,
  onLocateProject,
  projectError,
  onVerifyAttestation,
  attestationEndpointKey,
}: SidebarProps) {
  const [creatingOpen, setCreatingOpen] = useState(false);
  const [newProjectName, setNewProjectName] = useState("");
  const [pickedParent, setPickedParent] = useState("");
  const [creatingBusy, setCreatingBusy] = useState(false);
  const parentFolder = pickedParent || defaultProjectsFolder;

  const submitNewProject = async () => {
    const trimmed = newProjectName.trim();
    if (!onCreateProject || !trimmed || !parentFolder || creatingBusy) return;
    setCreatingBusy(true);
    try {
      await onCreateProject(parentFolder, trimmed);
      setNewProjectName("");
      setCreatingOpen(false);
    } catch {
      // projectError banner is already set by onCreateProject.
    } finally {
      setCreatingBusy(false);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex h-12 shrink-0 items-center gap-1.5 px-3">
        <BrandGlyph size={26} />
        <span className="text-[13px] font-semibold tracking-[-0.01em]">Texas Inference</span>
      </div>
      <AttestationChecker onVerify={onVerifyAttestation} endpointKey={attestationEndpointKey} />
      <div className="px-3 pb-2.5">
        <ModeSwitch />
      </div>
      <div className="px-3 pb-3">
        <button
          type="button"
          onClick={onNewChat}
          className="flex w-full items-center gap-2 rounded-lg border border-line bg-surface px-3 py-[7px] text-[12.5px] font-medium text-ink shadow-[0_1px_0_var(--line)] transition-colors hover:border-line-strong"
        >
          <SquarePen size={14} className="text-accent" />
          New chat
        </button>
      </div>
      <div className="space-y-0.5 px-2 pb-2">
        <DeskNavItem active={deskActive} onOpen={onOpenDesk} />
        {onOpenBoard && <BoardNavItem active={boardActive} onOpen={onOpenBoard} />}
        {onOpenEvalLab && (
          <button
            type="button"
            onClick={onOpenEvalLab}
            aria-current={evalLabActive ? "page" : undefined}
            className={`flex w-full items-center gap-2 rounded-md px-2.5 py-[7px] text-left text-[12.5px] font-medium transition-colors ${
              evalLabActive
                ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
                : "text-ink hover:bg-raised"
            }`}
          >
            <FlaskConical size={14} className={evalLabActive ? "text-accent" : "text-ink-3"} />
            <span className="flex-1">Eval Lab</span>
          </button>
        )}
      </div>
      <div className="flex items-center justify-between px-4 pt-1 pb-1.5">
        <span className="label-caps">Projects</span>
        <div className="flex items-center gap-0.5">
          {onCreateProject && (
            <IconButton
              label="New project"
              disabled={addingProject || creatingBusy}
              className="h-6 w-6 disabled:opacity-50"
              onClick={() => setCreatingOpen((open) => !open)}
            >
              <FolderPlus size={14} />
            </IconButton>
          )}
          <IconButton
            label="Add project"
            disabled={addingProject || creatingBusy}
            className="-mr-1.5 h-6 w-6 disabled:opacity-50"
            onClick={onAddProject}
          >
            {onCreateProject ? <FolderOpen size={14} /> : <FolderPlus size={14} />}
          </IconButton>
        </div>
      </div>
      {creatingOpen && onCreateProject && (
        <div
          role="region"
          aria-label="New project folder"
          className="mx-3 mb-2 space-y-2 rounded-lg border border-line bg-surface p-2.5 shadow-card"
        >
          <p className="text-[11.5px] font-medium text-ink">Create project folder</p>
          <input
            type="text"
            aria-label="New project name"
            placeholder="Folder name (e.g. acme-app)"
            value={newProjectName}
            disabled={creatingBusy}
            onChange={(e) => setNewProjectName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void submitNewProject();
              } else if (e.key === "Escape") {
                setCreatingOpen(false);
              }
            }}
            className="w-full rounded-md border border-line-strong bg-canvas px-2 py-1 text-[12px] text-ink outline-none placeholder:text-ink-3 focus:border-accent"
          />
          <div className="flex items-center gap-1.5">
            <code
              data-testid="new-project-parent"
              title={parentFolder}
              className="min-w-0 flex-1 truncate rounded bg-sunken px-1.5 py-1 font-mono text-[10.5px] text-ink-3"
            >
              {parentFolder || "Choose parent folder"}
            </code>
            {onPickParentFolder && (
              <button
                type="button"
                disabled={creatingBusy}
                onClick={() =>
                  void onPickParentFolder()
                    .then((picked) => {
                      if (picked) setPickedParent(picked);
                    })
                    .catch(() => {})
                }
                className="shrink-0 rounded border border-line-strong bg-canvas px-2 py-1 text-[11px] font-medium text-ink hover:border-ink-3 disabled:opacity-50"
              >
                Choose
              </button>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={creatingBusy || !newProjectName.trim() || !parentFolder}
              onClick={() => void submitNewProject()}
              className="rounded-md bg-ink px-2.5 py-1 text-[11.5px] font-medium text-canvas hover:opacity-90 disabled:opacity-40"
            >
              Create folder
            </button>
            <button
              type="button"
              disabled={creatingBusy}
              onClick={() => setCreatingOpen(false)}
              className="rounded-md border border-line-strong bg-surface px-2 py-1 text-[11.5px] text-ink-2 hover:text-ink"
            >
              Cancel
            </button>
          </div>
        </div>
      )}
      {projectError && (
        <p
          role="alert"
          className="mx-3 mb-2 rounded-md border border-bad/30 bg-bad-soft px-2.5 py-1.5 text-[11.5px] text-bad"
        >
          {projectError}
        </p>
      )}
      <nav className="min-h-0 flex-1 overflow-y-auto pb-3">
        <ProjectList
          onSelectChat={onSelectChat}
          onRenameChat={onRenameChat}
          onToggleArchiveChat={onToggleArchiveChat}
          onDeleteChat={onDeleteChat}
          onExpandProject={onExpandProject}
          onLocateProject={onLocateProject}
        />
      </nav>
      <div className="flex h-11 shrink-0 items-center justify-between border-t border-line px-3">
        <IconButton label="Settings" onClick={onOpenSettings}>
          <Settings size={15} />
        </IconButton>
        <ConnectionChip />
      </div>
    </div>
  );
}
