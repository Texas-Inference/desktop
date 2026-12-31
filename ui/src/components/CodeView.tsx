import { javascript } from "@codemirror/lang-javascript";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";
import { defaultHighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { unifiedMergeView } from "@codemirror/merge";
import { EditorState, type Extension } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { useEffect, useRef } from "react";

/** The language for a path, or none (plain text). */
export function languageFor(path: string): Extension[] {
  if (/\.(m|c)?[jt]sx?$/i.test(path)) {
    return [javascript({ jsx: /x$/i.test(path), typescript: /\.(m|c)?tsx?$/i.test(path) })];
  }
  if (/\.json$/i.test(path)) return [json()];
  if (/\.(md|markdown)$/i.test(path)) return [markdown()];
  return [];
}

/** CodeMirror styled with the app's own tokens, light and dark. */
const theme = EditorView.theme({
  "&": {
    backgroundColor: "var(--surface)",
    color: "var(--ink)",
    fontSize: "11.5px",
    border: "1px solid var(--line)",
    borderRadius: "6px",
  },
  ".cm-content": { fontFamily: "var(--font-mono)", padding: "6px 0", caretColor: "transparent" },
  ".cm-gutters": {
    backgroundColor: "var(--sunken)",
    color: "var(--ink-3)",
    border: "none",
    borderRight: "1px solid var(--line)",
  },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 8px 0 10px", minWidth: "32px" },
  "&.cm-focused": { outline: "none" },
  ".cm-changedLine": { backgroundColor: "var(--add-bg)" },
  ".cm-changedText": { background: "none", backgroundColor: "transparent" },
  ".cm-insertedLine": { backgroundColor: "var(--add-bg)", color: "var(--add-ink)" },
  ".cm-deletedChunk": { backgroundColor: "var(--del-bg)", color: "var(--del-ink)" },
  ".cm-deletedChunk del": { textDecoration: "none" },
  ".cm-chunkButtons": { display: "none" },
  ".cm-collapsedLines": {
    backgroundColor: "var(--sunken)",
    color: "var(--ink-3)",
    fontFamily: "var(--font-sans)",
    fontSize: "11px",
  },
});

function base(path: string): Extension[] {
  return [
    lineNumbers(),
    EditorState.readOnly.of(true),
    EditorView.editable.of(false),
    EditorView.lineWrapping,
    syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
    theme,
    ...languageFor(path),
  ];
}

function useEditor(make: () => EditorState, deps: unknown[]) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!host.current) return;
    const view = new EditorView({ state: make(), parent: host.current });
    return () => view.destroy();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  return host;
}

/** Read-only code and text preview (spec 10.2), bundled CodeMirror, no CDN. */
export function CodeView({ path, text }: { path: string; text: string }) {
  const host = useEditor(
    () => EditorState.create({ doc: text, extensions: base(path) }),
    [path, text],
  );
  return <div ref={host} role="region" aria-label="File content" data-code-view="" />;
}

/**
 * "Show changes" (spec 10.2): a unified diff of the snapshot and the file
 * on disk with `@codemirror/merge`, read only, unchanged runs collapsed.
 */
export function CodeDiff({ path, before, after }: { path: string; before: string; after: string }) {
  const host = useEditor(
    () =>
      EditorState.create({
        doc: after,
        extensions: [
          ...base(path),
          unifiedMergeView({
            original: before,
            mergeControls: false,
            highlightChanges: true,
            gutter: true,
            collapseUnchanged: { margin: 3, minSize: 6 },
          }),
        ],
      }),
    [path, before, after],
  );
  if (before === after) return <p className="px-3 py-2 text-[12px] text-ink-3">No changes.</p>;
  return <div ref={host} role="region" aria-label="Diff" data-code-diff="" />;
}
