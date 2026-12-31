import type { Approval } from "../src/core/types.gen";

const OPTIONS = [
  { id: "allow_once", label: "Allow once", kind: "allow_once" },
  { id: "allow_chat", label: "Allow this exact command for this chat", kind: "allow_chat" },
  { id: "deny", label: "Deny", kind: "deny" },
] as const;

export function shellApproval(command = "pnpm build", extra: Partial<Approval> = {}): Approval {
  return {
    id: "appr_1",
    toolCallId: "call_1",
    sessionId: "sess_main",
    kind: "shell",
    risk: "normal",
    reason: "Runs a shell command",
    summary: command,
    tool: "shell",
    extension: "developer",
    args: { command },
    preview: { command },
    writtenFiles: [],
    options: OPTIONS.map((o) => ({ ...o })),
    ...extra,
  };
}

export function outsideWrite(): Approval {
  return {
    id: "appr_2",
    toolCallId: "call_2",
    sessionId: "sess_main",
    kind: "outside_write",
    risk: "high",
    reason: "Writes outside the project folder: /Users/you/Desktop/x.md",
    summary: "/Users/you/Desktop/x.md",
    tool: "write",
    extension: "developer",
    args: { path: "/Users/you/Desktop/x.md", content: "hello\n" },
    preview: { path: "/Users/you/Desktop/x.md", contentHead: "hello\n" },
    writtenFiles: [],
    options: [
      { id: "allow_once", label: "Allow once", kind: "allow_once" },
      { id: "allow_chat", label: "Allow this path for this chat", kind: "allow_chat" },
      { id: "deny", label: "Deny", kind: "deny" },
    ],
  };
}

/** PowerShell -EncodedCommand payload: UTF-16LE, then base64. */
export function encodePs(script: string): string {
  const bytes: number[] = [];
  for (const ch of script) {
    const c = ch.charCodeAt(0);
    bytes.push(c & 0xff, c >> 8);
  }
  return btoa(String.fromCharCode(...bytes));
}
