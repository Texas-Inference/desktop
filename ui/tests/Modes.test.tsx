// Two interfaces in one app (spec 10.6): Work and Code, saved per project, same stores.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { ModeSwitch } from "../src/components/Sidebar";
import { Main } from "../src/screens/Main";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { MODE_STORAGE_KEY, modeOf, useUi } from "../src/stores/ui";
import { installFlowMocks } from "./flowMocks";
import type { Approval } from "../src/core/types.gen";
import { replayInto, team } from "./replay";

beforeAll(installFlowMocks);
beforeEach(() => localStorage.clear());

const radio = (name: string) =>
  within(screen.getByRole("radiogroup", { name: "Interface" })).getByRole("radio", { name });

describe("mode switch", () => {
  it("saves the mode per project and restores it when the project opens again", async () => {
    await replayInto(team);
    render(<ModeSwitch />);
    expect(radio("Work")).toHaveAttribute("aria-checked", "true");
    fireEvent.click(radio("Code"));
    expect(radio("Code")).toHaveAttribute("aria-checked", "true");
    expect(JSON.parse(localStorage.getItem(MODE_STORAGE_KEY) ?? "{}")).toEqual({
      proj_acme: "code",
    });

    // A chat in another project opens in that project's mode (Work).
    fireEvent.click(radio("Code"));
    useChats.getState().select("chat_update");
    expect(await screen.findByRole("radio", { name: "Work", checked: true })).toBeInTheDocument();
    expect(modeOf(useUi.getState().modes, "proj_notes")).toBe("work");

    // Back in the first project, Code is still on.
    useChats.getState().select("chat_docs");
    expect(await screen.findByRole("radio", { name: "Code", checked: true })).toBeInTheDocument();
  });

  it("reads the saved modes back on start", async () => {
    localStorage.setItem(MODE_STORAGE_KEY, JSON.stringify({ proj_acme: "code", bad: "x" }));
    vi.resetModules();
    const { useUi: fresh } = await import("../src/stores/ui");
    expect(fresh.getState().modes).toEqual({ proj_acme: "code" });
  });
});

describe("layouts", () => {
  it("Work mode keeps the chat-first layout with the right panel", async () => {
    await replayInto(team);
    const { container } = render(<Main />);
    expect(container.querySelector('[data-region="rightPanel"]')).not.toBeNull();
    expect(container.querySelector('[data-mode="code"]')).toBeNull();
  });

  it("Code mode shows the chat at full height, the user's terminal, and Changes on the right", async () => {
    // Founder, round 3: the graph moves into the right column, the chat and a
    // real terminal take the center.
    const client = await replayInto(team);
    useUi.getState().setMode("proj_acme", "code");
    const { container } = render(<Main client={client} />);
    await act(async () => {
      for (let i = 0; i < 20; i++) await Promise.resolve();
    });
    expect(container.querySelector('[data-mode="code"]')).not.toBeNull();
    for (const region of ["sidebar", "chat", "side", "terminal"]) {
      expect(container.querySelector(`[data-region="${region}"]`), region).not.toBeNull();
    }
    expect(container.querySelector('[data-region="rightPanel"]')).toBeNull();
    const side = screen.getByRole("tablist", { name: "Side panel" });
    expect(
      within(side)
        .getAllByRole("tab")
        .map((t) => t.textContent?.replace(/\d+$/, "")),
    ).toEqual(["Changes", "Files", "Agents", "Graph"]);
    expect(within(side).getByRole("tab", { name: /Changes/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // A large composer: four lines to start.
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveAttribute("rows", "4");
    // Same stores: what waits on the user shows in Code mode's chat too, as one line each.
    expect(screen.getByRole("status", { name: "Decision waiting" })).toBeInTheDocument();
    fireEvent.click(within(side).getByRole("tab", { name: /Agents/ }));
    expect(screen.getByRole("region", { name: "Team" })).toHaveTextContent("5 agents");
    fireEvent.click(within(side).getByRole("tab", { name: /Graph/ }));
    fireEvent.click(screen.getByRole("button", { name: /Pop out/ }));
    expect(screen.getByRole("dialog", { name: /full window/ })).toBeInTheDocument();
  });

  it("Work mode can show the graph in place of the messages, with the approval as one line", async () => {
    await replayInto(team);
    render(<Main />);
    fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
    expect(screen.getByRole("region", { name: "Workflow graph" })).toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    const bar = screen.getByRole("status", { name: "Approval waiting" });
    fireEvent.click(within(bar).getByRole("button", { name: /Review/ }));
    expect(useUi.getState().chatPane).toBe("messages");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
  });

  it("a jump to a queued approval shows that approval, not the oldest", async () => {
    await replayInto(team);
    // The team run is in auto mode now, so it has no card of its own: queue two.
    const first: Approval = {
      id: "appr_first",
      toolCallId: "u_edit2",
      sessionId: "sess_ui",
      kind: "shell",
      risk: "normal",
      reason: "Runs a shell command",
      summary: "pnpm test",
      tool: "shell",
      extension: "developer",
      args: { command: "pnpm test" },
      preview: { command: "pnpm test" },
      writtenFiles: [],
      options: [
        { id: "allow_once", label: "Allow once", kind: "allow_once" },
        { id: "deny", label: "Deny", kind: "deny" },
      ],
    };
    useApprovals.getState().request("chat_team", first);
    useApprovals
      .getState()
      .request("chat_team", { ...first, id: "appr_extra", summary: "pnpm lint" });
    render(<Main />);
    expect(screen.getByText("1 of 2")).toBeInTheDocument();
    useUi.getState().focusApproval("appr_extra");
    expect(await screen.findByText("2 of 2")).toBeInTheDocument();
  });
});
