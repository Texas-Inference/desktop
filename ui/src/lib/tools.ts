import type { ToolCall, ToolResult, ToolStatus } from "../core/types.gen";
import { parseInstructions } from "./roles";

/** A card label (spec 9.1): a verb, an optional code target, an optional stat. */
export interface ToolLabel {
  verb: string;
  target?: string;
  stat?: string;
}

function arg(call: ToolCall, ...keys: string[]): string | undefined {
  const a = call.args;
  if (!a || typeof a !== "object") return undefined;
  for (const k of keys) {
    const v = (a as Record<string, unknown>)[k];
    if (typeof v === "string") return v;
  }
  return undefined;
}

/** Delegate instructions without the `Role:` line (spec 9.4). */
export function instructionsBody(call: ToolCall): string {
  return parseInstructions(arg(call, "instructions") ?? "").body;
}

export function firstLine(text: string): string {
  return (text.split("\n").find((l) => l.trim() !== "") ?? "").trim();
}

/** The app's own tools for failures (spec 9.4): `note_recovery` and `escalate`. */
export const RECOVERY_TOOL = "ti-files__note_recovery";
export const ESCALATE_TOOL = "ti-files__escalate";

export function toolLabel(call: ToolCall, status: ToolStatus, result?: ToolResult): ToolLabel {
  const done = status === "completed";
  if (call.tool === RECOVERY_TOOL) return { verb: "Recovered:", stat: arg(call, "summary") ?? "" };
  if (call.tool === ESCALATE_TOOL)
    return { verb: "Asked you to decide:", stat: arg(call, "title") };
  const path = arg(call, "path", "file_path", "filePath", "dir", "directory");
  switch (call.category) {
    case "skill":
      return { verb: done ? "Loaded skill" : "Loading skill", target: arg(call, "name", "source") };
    case "file": {
      if (call.tool === "ti-files__make_dir") {
        const dir = path ? (path.endsWith("/") ? path : `${path}/`) : undefined;
        return { verb: done ? "Created folder" : "Creating folder", target: dir };
      }
      const added = result?.linesAdded;
      const removed = result?.linesRemoved;
      if (call.tool === "edit") {
        const stat = added !== undefined ? `+${added}, -${removed ?? 0}` : undefined;
        return { verb: done ? "Edited" : "Editing", target: path, stat };
      }
      const updated = (removed ?? 0) > 0;
      const stat = added !== undefined ? `+${added} lines` : undefined;
      if (!done) return { verb: "Writing", target: path };
      return { verb: updated ? "Updated" : "Created", target: path, stat };
    }
    case "read":
      if (call.tool === "tree") return { verb: "Read the tree of", target: path ?? "." };
      return { verb: "Read", target: path };
    case "command":
      return {
        verb: done || status === "failed" ? "Ran" : "Running",
        target: arg(call, "command"),
      };
    case "subagent":
      return { verb: "Subagent:", stat: firstLine(instructionsBody(call)) };
    case "tasks":
      return { verb: "Updated the task list" };
    case "mcp": {
      const [server, ...rest] = call.tool.split("__");
      return { verb: `${server ?? call.extension}:`, target: rest.join("__") || call.tool };
    }
    default:
      return { verb: call.tool };
  }
}
