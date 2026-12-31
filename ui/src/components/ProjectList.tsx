import { Archive, ChevronRight, FolderClosed, FolderX, Search } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import type { ChatMeta } from "../core/types.gen";
import { useApprovals } from "../stores/approvals";
import { indexChatsByProject, isChatWorking, isEmptyDraftChat, useChats } from "../stores/chats";
import { useEvents } from "../stores/events";
import { useProjects } from "../stores/projects";
import { useUi } from "../stores/ui";
import { ChatListItem } from "./ChatListItem";

/** Above this many projects, inactive projects start collapsed so 100-project workspaces stay fast. */
export const AUTO_COLLAPSE_THRESHOLD = 10;

const NO_CHATS: ChatMeta[] = [];

export interface ProjectListProps {
  onSelectChat(chatId: string): void;
  onRenameChat?(chatId: string, title: string): void | Promise<void>;
  onToggleArchiveChat?(chatId: string, archived: boolean): void | Promise<void>;
  onDeleteChat?(chatId: string): void | Promise<void>;
  onExpandProject?(projectId: string): void;
  onLocateProject?(projectId: string): void | Promise<void>;
}

export function ProjectList({
  onSelectChat,
  onRenameChat,
  onToggleArchiveChat,
  onDeleteChat,
  onExpandProject,
  onLocateProject,
}: ProjectListProps) {
  const projects = useProjects((s) => s.projects);
  const collapsed = useProjects((s) => s.collapsed);
  const toggle = useProjects((s) => s.toggle);
  const chats = useChats((s) => s.chats);
  const running = useChats((s) => s.running);
  const harness = useChats((s) => s.harness);
  const selected = useChats((s) => s.selectedChatId);
  const logs = useEvents((s) => s.logs);
  const queues = useApprovals((s) => s.queues);
  const inChat = useUi((s) => s.view === "chat");
  const pinnedChats = useUi((s) => s.pinnedChats);
  const archivedChats = useUi((s) => s.archivedChats);
  const togglePinChat = useUi((s) => s.togglePinChat);
  const setChatArchived = useUi((s) => s.setChatArchived);
  const [showArchivedByProject, setShowArchivedByProject] = useState<Record<string, boolean>>({});
  const [locating, setLocating] = useState<string | null>(null);
  const locatingRef = useRef(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [query, setQuery] = useState("");

  const locate = (projectId: string) => {
    if (!onLocateProject || locatingRef.current) return;
    setErrors((prev) => {
      if (!(projectId in prev)) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([k]) => k !== projectId));
    });
    locatingRef.current = true;
    setLocating(projectId);
    void Promise.resolve(onLocateProject(projectId)).then(
      () => {
        locatingRef.current = false;
        setLocating(null);
      },
      (err: unknown) => {
        locatingRef.current = false;
        setLocating(null);
        const code =
          err && typeof err === "object" && "code" in err
            ? String((err as { code: unknown }).code)
            : null;
        if (code === "cancelled") return;
        setErrors((prev) => ({
          ...prev,
          [projectId]: err instanceof Error ? err.message : String(err),
        }));
      },
    );
  };

  // O(C) pre-index of chats by projectId instead of O(P * C) filtering per project.
  const chatsByProject = useMemo(() => indexChatsByProject(chats), [chats]);
  const activeProjectId = selected ? (chats[selected]?.projectId ?? null) : null;
  const highCount = projects.length > AUTO_COLLAPSE_THRESHOLD;
  const trimmed = query.trim().toLowerCase();

  const visibleProjects = useMemo(() => {
    if (!trimmed) return projects;
    return projects.filter((project) => {
      if (project.name.toLowerCase().includes(trimmed)) return true;
      const list = chatsByProject.get(project.id) ?? NO_CHATS;
      return list.some((chat) => chat.title.toLowerCase().includes(trimmed));
    });
  }, [projects, chatsByProject, trimmed]);

  if (projects.length === 0) {
    return <p className="px-4 py-3 text-[12.5px] text-ink-3">No projects yet.</p>;
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="px-2">
        <div className="relative">
          <Search
            size={12}
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-ink-3"
          />
          <input
            type="search"
            aria-label="Filter projects"
            placeholder="Filter projects..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            className="w-full rounded-md border border-line bg-surface py-1 pr-2 pl-7 text-[12px] text-ink outline-none placeholder:text-ink-3 focus:border-line-strong"
          />
        </div>
      </div>
      {visibleProjects.length === 0 ? (
        <p className="px-4 py-2 text-[12px] text-ink-3">No matching projects.</p>
      ) : (
        <ul className="flex flex-col gap-0.5 px-2" aria-label="Projects">
          {visibleProjects.map((project) => {
            const defaultOpen = !highCount || project.id === activeProjectId;
            const open = trimmed
              ? true
              : project.id in collapsed
                ? !collapsed[project.id]
                : defaultOpen;
            const list = chatsByProject.get(project.id) ?? NO_CHATS;
            return (
              <li key={project.id} className="flex flex-col gap-px">
                <button
                  type="button"
                  onClick={() => {
                    const willOpen = !open;
                    toggle(project.id, defaultOpen);
                    if (willOpen) onExpandProject?.(project.id);
                  }}
                  aria-expanded={open}
                  className="flex items-center gap-1.5 rounded-md px-1.5 py-[5px] text-left text-[12.5px] font-medium text-ink hover:bg-raised"
                >
                  <ChevronRight
                    size={13}
                    className={`shrink-0 text-ink-3 transition-transform ${open ? "rotate-90" : ""}`}
                  />
                  {project.missing ? (
                    <FolderX size={14} className="shrink-0 text-ink-3" />
                  ) : (
                    <FolderClosed size={14} className="shrink-0 text-ink-2" />
                  )}
                  <span className={`truncate ${project.missing ? "text-ink-3" : ""}`}>
                    {project.name}
                  </span>
                </button>
                {open && project.missing && (
                  <div className="ml-7 space-y-1">
                    <div className="flex items-center justify-between gap-2 rounded-md border border-dashed border-line-strong px-2 py-1.5 text-[11.5px] text-ink-3">
                      <span>Folder not found</span>
                      <button
                        type="button"
                        disabled={locating !== null}
                        onClick={() => locate(project.id)}
                        className="rounded px-1.5 py-0.5 font-medium text-accent hover:bg-accent-soft disabled:opacity-50"
                      >
                        Locate
                      </button>
                    </div>
                    {errors[project.id] && (
                      <p role="alert" className="px-1 text-[11px] text-bad">
                        {errors[project.id]}
                      </p>
                    )}
                  </div>
                )}
                {open &&
                  !project.missing &&
                  (() => {
                    const activeList = list
                      .filter((c) => !archivedChats[c.id])
                      .sort((a, b) => {
                        const pinDiff =
                          Number(Boolean(pinnedChats[b.id])) - Number(Boolean(pinnedChats[a.id]));
                        if (pinDiff !== 0) return pinDiff;
                        return b.updated.localeCompare(a.updated);
                      });
                    const archivedList = list.filter((c) => Boolean(archivedChats[c.id]));
                    const archivedOpen = Boolean(showArchivedByProject[project.id]);
                    const renderChatRow = (chat: ChatMeta, isArchived: boolean) => {
                      const chatRunning =
                        harness?.state === "failed"
                          ? false
                          : chat.id in running
                            ? isChatWorking({ running, harness }, chat.id)
                            : chat.running;
                      const isEmpty = isEmptyDraftChat(chat, logs[chat.id], chatRunning);
                      return (
                        <ChatListItem
                          key={chat.id}
                          chat={chat}
                          selected={inChat && chat.id === selected}
                          running={chatRunning}
                          waiting={(queues[chat.id]?.length ?? 0) > 0 || chat.pendingApprovals > 0}
                          empty={isEmpty}
                          pinned={Boolean(pinnedChats[chat.id])}
                          archived={isArchived}
                          onSelect={() => onSelectChat(chat.id)}
                          onRename={
                            onRenameChat ? (title) => onRenameChat(chat.id, title) : undefined
                          }
                          onTogglePin={() => togglePinChat(chat.id)}
                          onToggleArchive={() => {
                            if (onToggleArchiveChat) {
                              return onToggleArchiveChat(chat.id, !isArchived);
                            }
                            setChatArchived(chat.id, !isArchived);
                          }}
                          onDelete={onDeleteChat ? () => onDeleteChat(chat.id) : undefined}
                        />
                      );
                    };
                    return (
                      <>
                        {activeList.map((chat) => renderChatRow(chat, false))}
                        {archivedList.length > 0 && (
                          <div className="mt-0.5">
                            <button
                              type="button"
                              aria-expanded={archivedOpen}
                              onClick={() =>
                                setShowArchivedByProject((prev) => ({
                                  ...prev,
                                  [project.id]: !prev[project.id],
                                }))
                              }
                              className="flex w-full items-center gap-1.5 rounded-md py-1 pr-2 pl-7 text-left text-[11px] font-medium text-ink-3 hover:bg-raised hover:text-ink-2"
                            >
                              <Archive size={11} className="shrink-0" />
                              <span>Archived ({archivedList.length})</span>
                            </button>
                            {archivedOpen && archivedList.map((chat) => renderChatRow(chat, true))}
                          </div>
                        )}
                      </>
                    );
                  })()}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
