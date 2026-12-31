import { useUi } from "../stores/ui";

/** Something in the chat a roster row or a graph node can jump to. */
export type JumpTarget =
  | { kind: "agent"; id: string }
  | { kind: "tool"; id: string }
  | { kind: "approval" }
  | { kind: "escalation"; id: string };

function find(target: JumpTarget): HTMLElement | null {
  let el: Element | null;
  if (target.kind === "approval") {
    el = document.getElementById("approval-card");
  } else if (target.kind === "escalation") {
    el = document.getElementById(`escalation-${target.id}`);
  } else if (target.kind === "agent") {
    if (target.id === "main") {
      const rows = document.querySelectorAll('[data-agent-row="main"]');
      el = rows[rows.length - 1] ?? null;
    } else {
      el = document.getElementById(`agent-${target.id}`);
    }
  } else {
    el =
      document.getElementById(`tool-${target.id}`) ??
      document.querySelector(`[data-tool-ids~="${CSS.escape(target.id)}"]`);
  }
  return el instanceof HTMLElement ? el : null;
}

function flash(el: HTMLElement): void {
  el.scrollIntoView?.({ block: "center", behavior: "smooth" });
  el.classList.remove("agent-flash");
  void el.offsetWidth;
  el.classList.add("agent-flash");
}

/**
 * A long chat renders only the rows near the viewport (virtualized). Its
 * message list registers this, so a jump to a row off screen first scrolls
 * the list there. The retry below then finds the rendered row.
 */
let virtualJump: ((target: JumpTarget) => boolean) | null = null;

export function registerVirtualJump(fn: ((target: JumpTarget) => boolean) | null): void {
  virtualJump = fn;
}

/** Scrolls the chat to the target now. Returns false when it is not on screen. */
export function scrollToTarget(target: JumpTarget): boolean {
  const el = find(target);
  if (!el) {
    virtualJump?.(target);
    return false;
  }
  flash(el);
  return true;
}

/**
 * Shows the chat (leaving the Waiting view or the Work mode graph if needed),
 * then scrolls to the target and flashes it once it has rendered.
 */
export function revealInChat(target: JumpTarget): void {
  const ui = useUi.getState();
  if (ui.view !== "chat") ui.setView("chat");
  if (ui.chatPane !== "messages") ui.setChatPane("messages");
  if (scrollToTarget(target)) return;
  let tries = 0;
  const retry = () => {
    if (scrollToTarget(target) || ++tries > 8) return;
    requestAnimationFrame(retry);
  };
  requestAnimationFrame(retry);
}

/** One click from a waiting agent to its approval card (pattern 2). */
export function jumpToApproval(approvalId: string): void {
  useUi.getState().focusApproval(approvalId);
  revealInChat({ kind: "approval" });
}
