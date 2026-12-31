// Step 7: Running processes in the chat header (spec 10.2, 10.4).
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { RunningProcesses } from "../src/components/RunningProcesses";
import { applyEvent } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import { team } from "./replay";

const procs = [
  {
    pid: 4101,
    toolCallId: "t1",
    command: "pnpm dev --port 5173",
    started: new Date().toISOString(),
  },
  { pid: 4188, toolCallId: "t2", command: "pnpm test --watch", started: new Date().toISOString() },
];

describe("RunningProcesses", () => {
  it("is hidden while nothing runs", () => {
    render(<RunningProcesses chatId="c1" onStop={() => {}} />);
    expect(screen.queryByRole("button", { name: /running/ })).toBeNull();
  });

  it("lists the chat's live processes from processes_changed and stops the right pid", () => {
    const onStop = vi.fn();
    render(<RunningProcesses chatId="c1" onStop={onStop} />);
    act(() => applyEvent({ type: "processes_changed", chatId: "c1", processes: procs }));
    act(() =>
      applyEvent({ type: "processes_changed", chatId: "other", processes: procs.slice(0, 1) }),
    );
    fireEvent.click(screen.getByRole("button", { name: "2 running processes" }));
    const panel = screen.getByRole("dialog", { name: "Running processes" });
    expect(within(panel).getByText("pnpm dev --port 5173")).toBeInTheDocument();
    const row = panel.querySelector('[data-pid="4188"]') as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Stop" }));
    expect(onStop).toHaveBeenCalledWith(4188);
    expect(within(row).getByRole("button", { name: "Stopping" })).toBeDisabled();
    act(() => applyEvent({ type: "processes_changed", chatId: "c1", processes: [] }));
    expect(screen.queryByRole("button", { name: /running/ })).toBeNull();
  });

  it("stops through the core client", async () => {
    const client = fixtureClient(team, { speed: 0 });
    await client.stopProcess("c1", 4188);
    expect(client.calls).toContainEqual({ command: "stop_process", args: ["c1", 4188] });
  });
});
