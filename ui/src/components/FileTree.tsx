import { ChevronRight, FileText, Folder } from "lucide-react";
import { useMemo, useState } from "react";
import type { ChangeKind } from "../core/types.gen";
import { buildTree, type TreeNode } from "../lib/tree";
import { ChangeBadge } from "./ui";

export interface FileTreeProps {
  paths: string[];
  changes: Record<string, ChangeKind>;
  selected: string | null;
  onSelect(path: string): void;
}

function folderChanged(node: TreeNode, changes: Record<string, ChangeKind>): boolean {
  return Object.keys(changes).some((p) => p.startsWith(node.path));
}

function Node({
  node,
  depth,
  changes,
  selected,
  onSelect,
}: {
  node: TreeNode;
  depth: number;
  changes: Record<string, ChangeKind>;
  selected: string | null;
  onSelect(path: string): void;
}) {
  const [open, setOpen] = useState(depth < 1 || folderChanged(node, changes));
  const pad = { paddingLeft: `${depth * 14 + 8}px` };
  if (node.dir) {
    const changed = folderChanged(node, changes);
    return (
      <li>
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          style={pad}
          className="flex w-full items-center gap-1.5 rounded py-[3px] pr-2 text-left text-[12.5px] text-ink-2 hover:bg-raised"
        >
          <ChevronRight
            size={12}
            className={`shrink-0 text-ink-3 transition-transform ${open ? "rotate-90" : ""}`}
          />
          <Folder size={13} className="shrink-0 text-ink-3" />
          <span className="truncate">{node.name}</span>
          {changed && <span className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-amber-line" />}
        </button>
        {open && node.children.length > 0 && (
          <ul>
            {node.children.map((c) => (
              <Node
                key={c.path}
                node={c}
                depth={depth + 1}
                changes={changes}
                selected={selected}
                onSelect={onSelect}
              />
            ))}
          </ul>
        )}
      </li>
    );
  }
  const change = changes[node.path];
  const isSel = selected === node.path;
  return (
    <li>
      <button
        type="button"
        onClick={() => onSelect(node.path)}
        aria-current={isSel ? "true" : undefined}
        style={{ paddingLeft: `${depth * 14 + 26}px` }}
        className={`flex w-full items-center gap-1.5 rounded py-[3px] pr-2 text-left text-[12.5px] ${
          isSel ? "bg-accent-soft text-ink" : "text-ink-2 hover:bg-raised"
        }`}
      >
        <FileText size={13} className="shrink-0 text-ink-3" />
        <span className="min-w-0 flex-1 truncate">{node.name}</span>
        {change && <ChangeBadge kind={change} />}
      </button>
    </li>
  );
}

/** Project tree with change markers (virtualized in step 7). */
export function FileTree({ paths, changes, selected, onSelect }: FileTreeProps) {
  const tree = useMemo(() => buildTree(paths), [paths]);
  if (tree.length === 0) {
    return <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">No files.</p>;
  }
  return (
    <ul aria-label="Files" className="px-1.5 py-2">
      {tree.map((n) => (
        <Node
          key={n.path}
          node={n}
          depth={0}
          changes={changes}
          selected={selected}
          onSelect={onSelect}
        />
      ))}
    </ul>
  );
}
