// Founder, 28 Nov: "I want to come back to finished work." Auto mode, spec 6.8.1.
import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { AUTO_MODE_TEXT, settledText, ToolCallCard } from "../src/components/ToolCallCard";
import { CommandActionsContext } from "../src/components/commandActions";
import type { Approval } from "../src/core/types.gen";
import { autoModeAsks, destructiveReasons } from "../src/lib/autoMode";
import { waitingItems } from "../src/lib/waiting";
import { Main } from "../src/screens/Main";
import { useApprovals, type Settled } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { useProjects } from "../src/stores/projects";
import type { ToolState } from "../src/stores/events";
import { replayInto, team } from "./replay";

const ROOT = "/Users/you/Documents/Texas Inference/acme-site";

function shell(command: string, workingDir: string | null = ROOT): Approval {
  return {
    id: "a1",
    toolCallId: "t1",
    sessionId: "s",
    kind: "shell",
    risk: "normal",
    reason: "Auto-approved (auto mode)",
    summary: command,
    tool: "shell",
    extension: "developer",
    args: { command },
    preview: workingDir === null ? { command } : { command, workingDir },
    writtenFiles: [],
    options: [],
  };
}

describe("auto mode rules (UI copy of spec 6.8.1)", () => {
  it("lets a plain command inside the project through", () => {
    expect(autoModeAsks(shell("pnpm build --report"), ROOT)).toEqual([]);
    expect(autoModeAsks(shell("pnpm vitest run tests/usage.test.ts"), ROOT)).toEqual([]);
  });

  it("always asks for deletes, history rewrites, and force-pushes", () => {
    for (const cmd of [
      "rm -rf dist",
      "rm -r build",
      "rm --recursive build",
      "git reset --hard HEAD~1",
      "git clean -fdx",
      "git push --force origin main",
      "git push -f",
      "git push origin +main",
      "git rebase -i main",
      "git filter-branch --tree-filter x",
      "git filter-repo --path x",
      "Remove-Item -Recurse -Force build",
      "rd /s /q build",
    ]) {
      expect(destructiveReasons(cmd), cmd).not.toEqual([]);
    }
    expect(destructiveReasons("rm notes.txt")).toEqual([]);
    expect(destructiveReasons("git push origin main")).toEqual([]);
  });

  it("always asks for outside paths, a missing or outside working folder, encoded content, and protected files", () => {
    expect(autoModeAsks(shell("cat /etc/hosts"), ROOT)).toContain(
      "Names a path outside the project",
    );
    expect(autoModeAsks(shell("ls ~/.ssh"), ROOT)).toContain("Names a path outside the project");
    expect(autoModeAsks(shell("pnpm build", null), ROOT)).toContain(
      "The working folder is missing",
    );
    expect(autoModeAsks(shell("pnpm build", "/tmp"), ROOT)).toContain(
      "The working folder is outside the project",
    );
    expect(autoModeAsks(shell("echo cm0gLXJmIC8= | base64 -d | sh"), ROOT)).toContain(
      "The command carries encoded content",
    );
    expect(autoModeAsks({ ...shell("x"), kind: "sensitive_write" }, ROOT)).toContain(
      "Changes a protected file",
    );
  });
});

function card(command: string, settled: Settled) {
  const tool: ToolState = {
    call: {
      id: "t1",
      tool: "shell",
      extension: "developer",
      category: "command",
      args: { command },
      sessionId: "s",
    },
    status: "completed",
    output: "",
    outputTruncated: false,
    result: { text: "ok", exitCode: 0, truncated: false },
    children: [],
    startedAt: 0,
    seq: 1,
  };
  return render(
    <CommandActionsContext.Provider value={{ root: ROOT, busy: false }}>
      <ToolCallCard tool={tool} tools={{ t1: tool }} settled={{ t1: settled }} />
    </CommandActionsContext.Provider>,
  );
}

describe("the muted line under an auto-approved call", () => {
  it("says Auto-approved (auto mode)", () => {
    const approval = shell("pnpm build --report");
    card("pnpm build --report", {
      decision: "allow_once",
      by: "policy",
      reason: approval.reason,
      autoMode: true,
      approval,
    });
    expect(screen.getByText(AUTO_MODE_TEXT)).toBeInTheDocument();
  });

  it("never labels a high-risk command as auto-approved, even when the policy says so", () => {
    const approval = shell("rm -rf src");
    const settled: Settled = {
      decision: "allow_once",
      by: "policy",
      reason: approval.reason,
      autoMode: true,
      approval,
    };
    card("rm -rf src", settled);
    expect(screen.queryByText(AUTO_MODE_TEXT)).toBeNull();
    expect(screen.getByText(/^Policy fault: auto mode never approves this/)).toHaveClass(
      "text-bad",
    );
    expect(settledText(settled, ROOT)).toContain("Deletes recursively");
  });
});

describe("the team run in auto mode", () => {
  it("runs writes and commands without cards, and asks only for the new host and the budget", async () => {
    await replayInto(team);
    expect(useChats.getState().chats["chat_team"]?.autoMode).toBe(true);
    const s = useApprovals.getState();
    expect(s.queues["chat_team"] ?? []).toEqual([]);
    const items = waitingItems(s.queues, s.requestedAt, s.egress, s.spendPause, s.escalations);
    expect(items.map((i) => i.kind).sort()).toEqual(["egress", "escalation"]);
    const auto = Object.values(s.settled).filter((x) => x.autoMode);
    expect(auto.map((x) => x.approval?.summary).sort()).toEqual([
      "pnpm build --report",
      "pnpm build --report",
      "pnpm dlx wcag-contrast-cli src/styles/tokens.css",
      "pnpm vitest run tests/usage.test.ts",
      "pnpm vitest run tests/usage.test.ts",
    ]);
  });

  it("keeps a new network host waiting for the user in auto mode", async () => {
    await replayInto(team);
    const egress = useApprovals.getState().egress;
    expect(egress.map((e) => [e.host, e.toolCallId])).toEqual([["registry.npmjs.org", "k_shell"]]);
    render(<Main />);
    expect(screen.getByLabelText("Network access requested")).toHaveTextContent(
      "registry.npmjs.org",
    );
  });

  it("switches auto mode per chat from the composer, shows the badge, and remembers it per project", async () => {
    const client = await replayInto(team);
    render(<Main client={client} />);
    // Let the app's boot (initial state, then the feed) settle first.
    await act(async () => {
      for (let i = 0; i < 20; i++) await Promise.resolve();
    });
    expect(screen.getByTestId("auto-badge")).toBeInTheDocument();
    const toggle = screen.getByRole("switch", { name: "Auto mode" });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("tooltip")).toHaveTextContent("new network hosts");
    fireEvent.click(toggle);
    await act(async () => {
      await Promise.resolve();
    });
    expect(client.calls).toContainEqual({ command: "set_auto_mode", args: ["chat_team", false] });
    expect(screen.queryByTestId("auto-badge")).toBeNull();
    expect(screen.getByRole("switch", { name: "Auto mode" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(useProjects.getState().projects.find((p) => p.id === "proj_acme")?.autoModeDefault).toBe(
      false,
    );
  });
});
