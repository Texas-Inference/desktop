export interface TreeNode {
  name: string;
  /** Project-relative path. Folders end with `/`. */
  path: string;
  dir: boolean;
  children: TreeNode[];
}

/** Builds a sorted tree (folders first) from flat project-relative paths. */
export function buildTree(paths: string[]): TreeNode[] {
  const root: TreeNode = { name: "", path: "", dir: true, children: [] };
  for (const raw of paths) {
    const isDir = raw.endsWith("/");
    const parts = raw.split("/").filter(Boolean);
    let node = root;
    parts.forEach((part, idx) => {
      const last = idx === parts.length - 1;
      const dir = !last || isDir;
      const path = parts.slice(0, idx + 1).join("/") + (dir ? "/" : "");
      let child = node.children.find((c) => c.name === part && c.dir === dir);
      if (!child) {
        child = { name: part, path, dir, children: [] };
        node.children.push(child);
      }
      node = child;
    });
  }
  const sort = (n: TreeNode) => {
    n.children.sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name) : a.dir ? -1 : 1));
    n.children.forEach(sort);
  };
  sort(root);
  return root.children;
}

export function baseName(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}
