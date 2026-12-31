import type { Approval } from "../core/types.gen";
import { decodeCommand, type Decoded } from "./decode";
import { hasHidden } from "./escapes";

/** The exact command an approval would run, if it is a command. */
export function approvalCommand(approval: Approval): string | null {
  if (approval.preview.command !== undefined) return approval.preview.command;
  const args = approval.args;
  if (approval.kind === "shell" && args && typeof args === "object" && "command" in args) {
    const cmd = (args as { command: unknown }).command;
    return typeof cmd === "string" ? cmd : null;
  }
  return null;
}

export interface RiskInfo {
  high: boolean;
  decoded: Decoded[];
  reasons: string[];
}

/**
 * High risk per spec 10.2: Sensitive writes, outside writes, commands with
 * decoded content, and any command while another card is queued. The UI only
 * raises the core's risk, never lowers it. Hidden characters also raise it.
 */
export function assessRisk(approval: Approval, queueLength: number): RiskInfo {
  const command = approvalCommand(approval);
  const decoded = command ? decodeCommand(command) : [];
  const reasons: string[] = [];
  if (approval.risk === "high") reasons.push("Marked high risk by the app's policy");
  if (approval.kind === "sensitive_write") reasons.push("Changes a protected file");
  if (approval.kind === "outside_write") reasons.push("Writes outside the project folder");
  if (decoded.length > 0) reasons.push("The command carries encoded content");
  if (command !== null && queueLength > 1) reasons.push("Another approval is waiting");
  if (command !== null && hasHidden(command)) reasons.push("The command has hidden characters");
  return { high: reasons.length > 0, decoded, reasons };
}
