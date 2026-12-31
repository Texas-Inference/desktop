import type { Escalation, EscalationOptionKind } from "../core/types.gen";

/**
 * The user message an escalation answer becomes (spec 7, `answer_escalation`).
 * The core builds the same text in the chat's main session. The prefix names
 * the escalation, so the model sees which question the answer settles.
 */
/** The title as the core quotes it: no quotes or line breaks, at most 120 characters. */
export function quotedTitle(title: string): string {
  return Array.from(title)
    .filter((c) => !`"'\`\u201c\u201d`.includes(c))
    .map((c) => (c.charCodeAt(0) < 32 || c.charCodeAt(0) === 127 ? " " : c))
    .slice(0, 120)
    .join("")
    .trim();
}

export function escalationAnswerText(
  escalation: Escalation,
  kind: EscalationOptionKind,
  text?: string,
): string {
  const prefix = `Answer to escalation ${escalation.id} ("${quotedTitle(escalation.title)}"):`;
  switch (kind) {
    case "approve":
      return `${prefix} Approved. Do the recommendation: ${escalation.recommendation}`;
    case "reply":
      return `${prefix} Do not follow the recommendation. Do this instead: ${(text ?? "").trim()}`;
    case "stop":
      return `${prefix} Stop the task. Make no more changes and summarize where things stand.`;
  }
}

/** One short line for the chat row once an escalation is answered. */
export function answeredText(kind: string, text?: string): string {
  switch (kind) {
    case "approve":
      return "You approved the recommendation";
    case "reply":
      return text ? `You replied: ${text}` : "You replied with another instruction";
    case "stop":
      return "You stopped the task";
    default:
      return "Cancelled";
  }
}
