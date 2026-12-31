import { Archive, Pencil, Pin, Trash2 } from "lucide-react";
import { useEffect, useRef, useState, type MouseEvent } from "react";
import type { ChatMeta } from "../core/types.gen";
import { Spinner } from "./ui";

export interface ChatListItemProps {
  chat: ChatMeta;
  selected: boolean;
  running: boolean;
  waiting: boolean;
  /** True when the chat has no messages and is not running (allows immediate delete). */
  empty?: boolean;
  pinned?: boolean;
  archived?: boolean;
  onSelect(): void;
  onRename?(title: string): void | Promise<void>;
  onTogglePin?(): void;
  onToggleArchive?(): void | Promise<void>;
  onDelete?(): void | Promise<void>;
}

export function ChatListItem({
  chat,
  selected,
  running,
  waiting,
  empty = false,
  pinned = false,
  archived = false,
  onSelect,
  onRename,
  onTogglePin,
  onToggleArchive,
  onDelete,
}: ChatListItemProps) {
  const [confirming, setConfirming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [draftTitle, setDraftTitle] = useState(chat.title);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!menu) return;
    const closeIfOutside = (e: Event) => {
      if (menuRef.current && e.target instanceof Node && menuRef.current.contains(e.target)) {
        return;
      }
      setMenu(null);
    };
    const onScroll = () => setMenu(null);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenu(null);
    };
    document.addEventListener("pointerdown", closeIfOutside);
    document.addEventListener("contextmenu", closeIfOutside, true);
    document.addEventListener("scroll", onScroll, true);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", closeIfOutside);
      document.removeEventListener("contextmenu", closeIfOutside, true);
      document.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menu]);

  useEffect(() => {
    if (!renaming) return;
    renameInputRef.current?.focus();
    renameInputRef.current?.select();
  }, [renaming]);

  const runDelete = () => {
    if (!onDelete || deleting) return;
    setDeleting(true);
    setConfirming(false);
    setMenu(null);
    void Promise.resolve(onDelete()).finally(() => setDeleting(false));
  };

  const requestDelete = () => {
    if (!onDelete || deleting) return;
    setMenu(null);
    if (empty) {
      runDelete();
    } else {
      setConfirming(true);
    }
  };

  const startRename = () => {
    setMenu(null);
    setConfirming(false);
    setDraftTitle(chat.title);
    setRenaming(true);
  };

  const commitRename = () => {
    const trimmed = draftTitle.trim();
    setRenaming(false);
    if (trimmed && trimmed !== chat.title) {
      void onRename?.(trimmed);
    }
  };

  const hasMenuActions = Boolean(onRename || onTogglePin || onToggleArchive || onDelete);

  const onContextMenu = (e: MouseEvent<HTMLDivElement>) => {
    if (!hasMenuActions) return;
    e.preventDefault();
    e.stopPropagation();
    const x = Math.max(8, Math.min(e.clientX, Math.max(8, window.innerWidth - 170)));
    const y = Math.max(8, Math.min(e.clientY, Math.max(8, window.innerHeight - 170)));
    setMenu({ x, y });
  };

  return (
    <div
      onContextMenu={onContextMenu}
      className={`group relative flex w-full items-center gap-1 rounded-md pr-1.5 transition-colors ${
        selected
          ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
          : "text-ink-2 hover:bg-raised hover:text-ink"
      }`}
    >
      {selected && (
        <span className="pointer-events-none absolute top-1.5 bottom-1.5 left-[14px] w-[2px] rounded-full bg-accent" />
      )}
      {renaming ? (
        <input
          ref={renameInputRef}
          type="text"
          aria-label="Rename chat"
          value={draftTitle}
          onChange={(e) => setDraftTitle(e.target.value)}
          onBlur={commitRename}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              commitRename();
            } else if (e.key === "Escape") {
              e.preventDefault();
              setRenaming(false);
              setDraftTitle(chat.title);
            }
          }}
          className="my-[3px] mr-1 ml-7 min-w-0 flex-1 rounded border border-accent bg-canvas px-1.5 py-[2px] text-[12.5px] text-ink outline-none"
        />
      ) : (
        <button
          type="button"
          onClick={onSelect}
          aria-current={selected ? "page" : undefined}
          className="flex min-w-0 flex-1 items-center gap-2 py-[5px] pr-1 pl-7 text-left text-[12.5px]"
        >
          <span className="min-w-0 flex-1 truncate">{chat.title}</span>
          {pinned && (
            <span title="Pinned" className="inline-flex shrink-0 text-accent" aria-hidden="true">
              <Pin size={11} />
            </span>
          )}
          {chat.imported && (
            <span className="shrink-0 rounded border border-line px-1 text-[10px] text-ink-3">
              Imported
            </span>
          )}
          {waiting && (
            <span
              role="img"
              aria-label="Approval waiting"
              title="Approval waiting"
              className="amber-dot h-2 w-2 shrink-0 rounded-full bg-amber-line"
            />
          )}
          {running && <Spinner size={11} className="text-accent" />}
        </button>
      )}
      {!renaming &&
        onDelete &&
        (confirming ? (
          <span className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              aria-label="Confirm delete"
              disabled={deleting}
              onClick={(e) => {
                e.stopPropagation();
                runDelete();
              }}
              className="rounded bg-bad px-1.5 py-0.5 text-[10.5px] font-medium text-white hover:opacity-90 disabled:opacity-50"
            >
              Delete
            </button>
            <button
              type="button"
              aria-label="Cancel delete"
              disabled={deleting}
              onClick={(e) => {
                e.stopPropagation();
                setConfirming(false);
              }}
              className="rounded border border-line px-1.5 py-0.5 text-[10.5px] text-ink-2 hover:text-ink disabled:opacity-50"
            >
              Cancel
            </button>
          </span>
        ) : (
          <button
            type="button"
            aria-label="Delete chat"
            data-testid={`delete-chat-${chat.id}`}
            title="Delete chat"
            disabled={deleting}
            onClick={(e) => {
              e.stopPropagation();
              requestDelete();
            }}
            className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-ink-3 opacity-0 transition group-focus-within:opacity-100 group-hover:opacity-100 hover:bg-bad-soft hover:text-bad focus:opacity-100 disabled:opacity-30"
          >
            <Trash2 size={12} />
          </button>
        ))}
      {menu && hasMenuActions && (
        <div
          ref={menuRef}
          role="menu"
          aria-label={`Actions for ${chat.title}`}
          style={{ left: menu.x, top: menu.y }}
          className="fixed z-50 min-w-[152px] rounded-lg border border-line-strong bg-surface p-1 shadow-card"
        >
          {onRename && (
            <button
              type="button"
              role="menuitem"
              onClick={(e) => {
                e.stopPropagation();
                startRename();
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12px] font-medium text-ink transition hover:bg-raised"
            >
              <Pencil size={12} className="text-ink-2" />
              Rename
            </button>
          )}
          {onTogglePin && !archived && (
            <button
              type="button"
              role="menuitem"
              onClick={(e) => {
                e.stopPropagation();
                setMenu(null);
                onTogglePin();
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12px] font-medium text-ink transition hover:bg-raised"
            >
              <Pin size={12} className="text-ink-2" />
              {pinned ? "Unpin" : "Pin"}
            </button>
          )}
          {onToggleArchive && (
            <button
              type="button"
              role="menuitem"
              onClick={(e) => {
                e.stopPropagation();
                setMenu(null);
                void onToggleArchive();
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12px] font-medium text-ink transition hover:bg-raised"
            >
              <Archive size={12} className="text-ink-2" />
              {archived ? "Unarchive" : "Archive"}
            </button>
          )}
          {onDelete && (
            <button
              type="button"
              role="menuitem"
              onClick={(e) => {
                e.stopPropagation();
                requestDelete();
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12px] font-medium text-bad transition hover:bg-bad-soft"
            >
              <Trash2 size={12} />
              Delete chat
            </button>
          )}
        </div>
      )}
    </div>
  );
}
