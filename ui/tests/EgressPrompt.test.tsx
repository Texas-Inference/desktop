// Step 7: the real EgressPrompt (spec 6.9, 10.2) and its modal form.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import { EgressPrompt } from "../src/components/EgressPrompt";
import { applyEvent } from "../src/core/dispatch";
import { Main } from "../src/screens/Main";
import { replayInto, team } from "./replay";

const base = {
  requestId: "eg1",
  host: "xn--pypl-qna.com",
  hostUnicode: "pаypal.com",
  port: 443,
  command: "curl https://xn--pypl-qna.com",
  cwd: "/Users/you/acme site",
};

describe("EgressPrompt", () => {
  it("offers once, this session, always in this project, and Deny, after the lock", () => {
    vi.useFakeTimers();
    const onAnswer = vi.fn();
    render(<EgressPrompt {...base} onAnswer={onAnswer} />);
    const card = screen.getByRole("region", { name: "Network access requested" });
    const names = within(card)
      .getAllByRole("button")
      .map((b) => b.textContent);
    expect(names).toEqual([
      "Allow once",
      "Allow for this app session",
      "Always allow this host in this project",
      "Deny",
    ]);
    fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
    expect(onAnswer).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(INPUT_LOCK_MS));
    fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
    expect(onAnswer).toHaveBeenCalledWith("once");
    expect(document.activeElement).toBe(document.body);
    vi.useRealTimers();
  });

  it("shows the ASCII host, the Unicode form, and the cd-prefixed command", () => {
    render(<EgressPrompt {...base} onAnswer={() => {}} />);
    expect(document.querySelector("[data-host]")).toHaveTextContent("xn--pypl-qna.com");
    expect(screen.getByText("pаypal.com")).toBeInTheDocument();
    const command = screen.getByLabelText("Command");
    expect(command.textContent).toBe("cd '/Users/you/acme site' && curl https://xn--pypl-qna.com");
    expect(command.querySelector("[data-cd-prefix]")).not.toBeNull();
  });

  it("offers the whole group for a known host group", () => {
    render(<EgressPrompt {...base} group="npm" onAnswer={() => {}} />);
    expect(screen.getByText(", part of the npm group")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Always allow this group in this project" }),
    ).toBeInTheDocument();
  });

  it("shows as a modal when more than one chat runs, inline when one does", async () => {
    const client = await replayInto(team);
    render(<Main client={client} />);
    const chatId = team.activeChatId as string;
    act(() =>
      applyEvent({
        type: "egress_request",
        requestId: "eg-many",
        host: "pypi.org",
        port: 443,
        chatId,
        command: "pip install x",
      }),
    );
    act(() => applyEvent({ type: "turn_started", chatId }));
    expect(screen.queryByRole("dialog", { name: "Network access request" })).toBeNull();
    act(() => applyEvent({ type: "turn_started", chatId: "another-chat" }));
    const modal = screen.getByRole("dialog", { name: "Network access request" });
    expect(
      within(modal).getByRole("region", { name: "Network access requested" }),
    ).toBeInTheDocument();
    // The chat no longer shows the request inline.
    expect(screen.getAllByRole("region", { name: "Network access requested" })).toHaveLength(1);
  });
});
