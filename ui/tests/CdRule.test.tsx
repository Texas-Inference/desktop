// Founder, 28 Nov: "we need to enforce the CD in every terminal command rule."
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApprovalCard } from "../src/components/ApprovalCard";
import { CommandActionsContext } from "../src/components/commandActions";
import { CommandOutput } from "../src/components/CommandOutput";
import type { Approval } from "../src/core/types.gen";
import { cdPrefix, quotePath, relativeTo, withCd } from "../src/lib/commands";
import { Main } from "../src/screens/Main";
import { replayInto, team } from "./replay";

const ROOT = "/Users/you/Documents/Texas Inference/acme-site";

describe("withCd", () => {
  it("prefixes every command with cd to the exact absolute folder, quoted when needed", () => {
    expect(withCd(ROOT, "pnpm build", "posix")).toBe(`cd '${ROOT}' && pnpm build`);
    expect(withCd("/srv/app", "ls", "posix")).toBe("cd /srv/app && ls");
    expect(quotePath("/a/it's", "posix")).toBe(`'/a/it'\\''s'`);
    // PowerShell 5.1 has no &&.
    expect(cdPrefix("C:\\Users\\you\\My Project", "powershell")).toBe(
      "cd 'C:\\Users\\you\\My Project'; ",
    );
    expect(relativeTo(ROOT, `${ROOT}/src`)).toBe("src");
    expect(relativeTo(ROOT, ROOT)).toBe("");
    expect(relativeTo(ROOT, `${ROOT}-other`)).toBeNull();
  });
});

const approval: Approval = {
  id: "a1",
  toolCallId: "t1",
  sessionId: "s",
  kind: "shell",
  risk: "normal",
  reason: "Runs a shell command",
  summary: "pnpm build",
  tool: "shell",
  extension: "developer",
  args: { command: "pnpm build" },
  preview: { command: "pnpm build" },
  writtenFiles: [],
  options: [
    { id: "o", label: "Allow once", kind: "allow_once" },
    { id: "d", label: "Deny", kind: "deny" },
  ],
};

describe("approval card", () => {
  it("shows the command as cd <project folder> && <command>, the folder muted", () => {
    render(
      <CommandActionsContext.Provider value={{ root: ROOT, busy: false }}>
        <ApprovalCard approval={approval} position={1} queueLength={1} onAnswer={() => {}} />
      </CommandActionsContext.Provider>,
    );
    const exact = screen.getByLabelText("Exact command");
    expect(exact.textContent).toBe(`cd '${ROOT}' && pnpm build`);
    const prefix = exact.querySelector("[data-cd-prefix]");
    expect(prefix?.textContent).toBe(`cd '${ROOT}' && `);
    expect(prefix).toHaveClass("text-ink-3");
  });

  it("uses the call's own working folder when the core names one", () => {
    const sub = { ...approval, preview: { ...approval.preview, workingDir: `${ROOT}/site` } };
    render(
      <CommandActionsContext.Provider value={{ root: ROOT, busy: false }}>
        <ApprovalCard approval={sub} position={1} queueLength={1} onAnswer={() => {}} />
      </CommandActionsContext.Provider>,
    );
    expect(screen.getByLabelText("Exact command").textContent).toBe(
      `cd '${ROOT}/site' && pnpm build`,
    );
  });

  it("copies the cd-prefixed command", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    render(
      <CommandActionsContext.Provider value={{ root: ROOT, busy: false }}>
        <ApprovalCard approval={approval} position={1} queueLength={1} onAnswer={() => {}} />
      </CommandActionsContext.Provider>,
    );
    fireEvent.click(screen.getByRole("button", { name: /Copy command/ }));
    expect(writeText).toHaveBeenCalledWith(`cd '${ROOT}' && pnpm build`);
  });
});

describe("command cards", () => {
  it("show the prefix, and on failure Rerun, Copy command, and Open in Terminal", () => {
    const onRerun = vi.fn();
    const onOpenTerminal = vi.fn();
    render(
      <CommandOutput
        command="pnpm build --report"
        output="Over by 14.2 kB."
        status="failed"
        exitCode={1}
        cwd={ROOT}
        onRerun={onRerun}
        onOpenTerminal={onOpenTerminal}
      />,
    );
    expect(document.querySelector("[data-cd-prefix]")?.textContent).toBe(`cd '${ROOT}' && `);
    const group = screen.getByRole("group", { name: "Failed command actions" });
    fireEvent.click(within(group).getByRole("button", { name: /Rerun/ }));
    fireEvent.click(within(group).getByRole("button", { name: /Open in Terminal/ }));
    expect(onRerun).toHaveBeenCalled();
    expect(onOpenTerminal).toHaveBeenCalled();
    expect(within(group).getByRole("button", { name: /Copy command/ })).toBeInTheDocument();
  });

  it("show no failure actions on a command that passed", () => {
    render(<CommandOutput command="ls" output="" status="completed" exitCode={0} cwd={ROOT} />);
    expect(screen.queryByRole("group", { name: "Failed command actions" })).toBeNull();
  });

  it("in the app, Open in Terminal opens a terminal tab there, the external app is secondary, and Rerun waits", async () => {
    const client = await replayInto(team);
    const tab = vi.spyOn(client, "terminalOpen");
    const external = vi.spyOn(client, "openTerminal");
    render(<Main client={client} />);
    const failed = screen.getAllByRole("group", { name: "Failed command actions" });
    expect(failed.length).toBeGreaterThan(0);
    const first = failed[0] as HTMLElement;
    expect(within(first).getByRole("button", { name: /Rerun/ })).toBeDisabled();
    fireEvent.click(within(first).getByRole("button", { name: /^Open in Terminal/ }));
    await act(async () => {
      for (let i = 0; i < 5; i++) await Promise.resolve();
    });
    expect(tab).toHaveBeenCalledWith("proj_acme", ROOT);
    fireEvent.click(within(first).getByRole("button", { name: "Open in external terminal" }));
    expect(external).toHaveBeenCalledWith("proj_acme", "");
  });
});
