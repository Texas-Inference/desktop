import { useEffect } from "react";

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

function targetElement(target: EventTarget | null): Element | null {
  if (!target || typeof target !== "object") return null;
  if ("nodeType" in target) {
    const node = target as Node;
    if (node.nodeType === 1) return node as Element;
    if (node.nodeType === 3) return node.parentElement;
  }
  return null;
}

/** True when the event target is an editable control where native copy/paste should remain available. */
export function isEditableTarget(target: EventTarget | null): boolean {
  const el = targetElement(target);
  if (!el) return false;
  const editable = el.closest(
    'textarea, input, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]',
  );
  if (!editable) {
    return (el as HTMLElement).isContentEditable === true;
  }
  if (editable.tagName === "INPUT") {
    const inputType = (editable as HTMLInputElement).type.toLowerCase();
    return !NON_TEXT_INPUT_TYPES.has(inputType);
  }
  return true;
}

/** True when the user currently has a non-empty text selection (so native Copy still works). */
export function hasNonEmptySelection(win: Window = window): boolean {
  const sel = win.getSelection?.();
  if (!sel || sel.isCollapsed) return false;
  return sel.toString().length > 0;
}

/**
 * Returns true if the browser/WebView's native context menu should be allowed
 * (editable inputs/textareas/contenteditable or non-empty text selection).
 */
export function shouldAllowNativeContextMenu(
  target: EventTarget | null,
  win: Window = window,
): boolean {
  return isEditableTarget(target) || hasNonEmptySelection(win);
}

/**
 * Installs a global `contextmenu` listener that blocks raw WebView actions
 * ("Refresh", "Save as...", "Print") on non-editable UI surfaces while
 * preserving copy/paste on inputs, textareas, contenteditable, and text selections.
 */
export function installNativeContextMenuGuard(
  doc: Document = document,
  win: Window = window,
): () => void {
  const onContextMenu = (e: MouseEvent) => {
    if (e.defaultPrevented) return;
    if (!shouldAllowNativeContextMenu(e.target, win)) {
      e.preventDefault();
    }
  };
  doc.addEventListener("contextmenu", onContextMenu);
  return () => doc.removeEventListener("contextmenu", onContextMenu);
}

let activeGuards = 0;
let uninstallGuard: (() => void) | null = null;

/** React hook that keeps one shared native context-menu guard active while mounted. */
export function useNativeContextMenuGuard(): void {
  useEffect(() => {
    if (activeGuards === 0) {
      uninstallGuard = installNativeContextMenuGuard();
    }
    activeGuards += 1;
    return () => {
      activeGuards = Math.max(0, activeGuards - 1);
      if (activeGuards === 0) {
        uninstallGuard?.();
        uninstallGuard = null;
      }
    };
  }, []);
}
