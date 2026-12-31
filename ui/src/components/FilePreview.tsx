import { Copy, FolderOpen, Gem, RotateCcw, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { CoreClient, FileDiff } from "../core/client";
import type { ChangeKind } from "../core/types.gen";
import { baseName } from "../lib/tree";
import { CodeDiff, CodeView } from "./CodeView";
import { MarkdownView } from "./MarkdownView";
import { IconButton } from "./ui";

const IMAGE = /\.(png|jpe?g|gif|webp|svg)$/i;
const TEXT = /\.(md|txt|json|jsonc|ya?ml|toml|js|mjs|cjs|ts|tsx|jsx|css|html|astro|py|rs|sh|csv)$/i;

export function revealLabel(): string {
  const p = typeof navigator === "undefined" ? "" : navigator.userAgent;
  return /Windows/i.test(p) ? "Reveal in Explorer" : "Reveal in Finder";
}

export interface FilePreviewProps {
  client: CoreClient | null;
  projectId: string;
  path: string;
  /** How this chat changed the file, if it did. */
  change?: ChangeKind;
  showDiff: boolean;
  onShowDiff(show: boolean): void;
  onClose(): void;
  onWikilink?(target: string): void;
}

interface Loaded {
  key: string;
  content: string | null;
  diff: FileDiff | null;
}

export function FilePreview({
  client,
  projectId,
  path,
  change,
  showDiff,
  onShowDiff,
  onClose,
  onWikilink,
}: FilePreviewProps) {
  const key = `${projectId}:${path}`;
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [actionError, setActionError] = useState<{ key: string; message: string } | null>(null);
  const [busyAction, setBusyAction] = useState(false);
  const busyRef = useRef(false);

  useEffect(() => {
    if (!client) return;
    let live = true;
    Promise.all([client.readFile(projectId, path), client.fileDiff(projectId, path)]).then(
      ([content, diff]) => {
        if (live) setLoaded({ key, content, diff });
      },
    );
    return () => {
      live = false;
    };
  }, [client, projectId, path, key]);

  const ready = loaded?.key === key ? loaded : null;
  const hasSnapshot = ready?.diff?.before != null;
  const createdHere = change === "added" && !hasSnapshot;
  const error = actionError?.key === key ? actionError.message : null;

  const runAction = (action: (() => Promise<void>) | undefined) => {
    if (!action || busyRef.current) return;
    busyRef.current = true;
    setBusyAction(true);
    setActionError(null);
    void action()
      .catch((err: unknown) => {
        const code =
          err && typeof err === "object" && "code" in err
            ? String((err as { code: unknown }).code)
            : null;
        if (code === "cancelled") return;
        setActionError({ key, message: err instanceof Error ? err.message : String(err) });
      })
      .finally(() => {
        busyRef.current = false;
        setBusyAction(false);
      });
  };
  const openDefault = () =>
    runAction(client ? () => client.openWithDefaultApp(projectId, path) : undefined);
  const openObsidian = () =>
    runAction(client ? () => client.openInObsidian(projectId, path) : undefined);
  const revealInOs = () => runAction(client ? () => client.revealInOs(projectId, path) : undefined);

  const restore = (message: string) => {
    if (window.confirm(message)) void client?.restoreFile(projectId, path);
  };

  let body;
  if (!ready) {
    body = <p className="text-[12px] text-ink-3">Loading</p>;
  } else if (showDiff && hasSnapshot) {
    body = (
      <CodeDiff path={path} before={ready.diff?.before ?? ""} after={ready.diff?.after ?? ""} />
    );
  } else if (IMAGE.test(path)) {
    body = (
      <div className="rounded-md border border-dashed border-line-strong p-6 text-center text-[12px] text-ink-3">
        Images preview once the core serves file bytes.
        <button
          type="button"
          disabled={busyAction}
          onClick={openDefault}
          className="mt-2 block w-full font-medium text-accent hover:underline disabled:opacity-50"
        >
          Open with default app
        </button>
      </div>
    );
  } else if (!TEXT.test(path)) {
    body = (
      <button
        type="button"
        disabled={busyAction}
        onClick={openDefault}
        className="text-[12px] font-medium text-accent hover:underline disabled:opacity-50"
      >
        Open with default app
      </button>
    );
  } else if (ready.content === null) {
    body = <p className="text-[12px] text-ink-3">This file is not in the preview data.</p>;
  } else if (/\.md$/i.test(path)) {
    body = (
      <MarkdownView text={ready.content} document onWikilink={onWikilink} className="text-[13px]" />
    );
  } else {
    body = <CodeView path={path} text={ready.content.replace(/\n$/, "")} />;
  }

  return (
    <section
      aria-label="Preview"
      className="flex min-h-0 flex-1 flex-col border-t border-line bg-surface"
    >
      <div className="flex h-10 shrink-0 items-center gap-1 border-b border-line pr-1.5 pl-3">
        <span className="min-w-0 flex-1 truncate font-mono text-[12px] text-ink" title={path}>
          {baseName(path)}
        </span>
        <IconButton label="Open in Obsidian" disabled={busyAction} onClick={openObsidian}>
          <Gem size={14} />
        </IconButton>
        <IconButton label={revealLabel()} disabled={busyAction} onClick={revealInOs}>
          <FolderOpen size={14} />
        </IconButton>
        <IconButton label="Copy path" onClick={() => void navigator.clipboard?.writeText(path)}>
          <Copy size={14} />
        </IconButton>
        <IconButton label="Close preview" onClick={onClose}>
          <X size={14} />
        </IconButton>
      </div>
      {error && (
        <div
          role="alert"
          className="shrink-0 border-b border-bad/30 bg-bad-soft px-3 py-1.5 text-[12px] text-bad"
        >
          {error}
        </div>
      )}
      {(hasSnapshot || createdHere) && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-line bg-sunken/60 px-3 py-1.5">
          {hasSnapshot && (
            <label className="mr-auto inline-flex cursor-pointer items-center gap-2 text-[12px] text-ink-2">
              <input
                type="checkbox"
                role="switch"
                checked={showDiff}
                onChange={(e) => onShowDiff(e.target.checked)}
                className="accent-[var(--accent)]"
              />
              Show changes
            </label>
          )}
          {createdHere && (
            <span className="mr-auto text-[11.5px] text-ink-3">Created in this chat</span>
          )}
          {hasSnapshot && (
            <button
              type="button"
              onClick={() =>
                restore(`Restore the version of ${path} from before the agent changed it?`)
              }
              className="inline-flex items-center gap-1.5 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11.5px] font-medium text-ink hover:border-ink-3"
            >
              <RotateCcw size={12} />
              Restore previous version
            </button>
          )}
          {createdHere && (
            <button
              type="button"
              onClick={() =>
                restore(`Move ${path} to the trash? The agent created it in this chat.`)
              }
              className="inline-flex items-center gap-1.5 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11.5px] font-medium text-ink hover:border-bad hover:text-bad"
            >
              <Trash2 size={12} />
              Move to trash
            </button>
          )}
        </div>
      )}
      <div className="min-h-0 flex-1 overflow-auto px-4 py-3">{body}</div>
    </section>
  );
}
