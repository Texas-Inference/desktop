// Founder review: Stop lives in the composer, the header offers Compact.
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatHeader } from "../src/components/ChatHeader";
import { Composer } from "../src/components/Composer";
import { compactedText } from "../src/components/MessageList";
import type { ChatMeta } from "../src/core/types.gen";

const chat: ChatMeta = {
  id: "c",
  projectId: "p",
  title: "Ship it",
  created: "2026-11-28T10:00:00Z",
  updated: "2026-11-28T10:00:00Z",
  running: true,
  pendingApprovals: 0,
  imported: false,
};

function header(running: boolean, onCompact = vi.fn()) {
  render(
    <ChatHeader
      chat={chat}
      projectName="acme"
      usage={{ used: 90_000, size: 128_000 }}
      running={running}
      panelOpen
      onRename={() => {}}
      onCompact={onCompact}
      onTogglePanel={() => {}}
    />,
  );
  return onCompact;
}

describe("Composer", () => {
  it("shows Stop in place of Send while a turn runs", () => {
    const onStop = vi.fn();
    render(<Composer running onSend={() => {}} onStop={onStop} />);
    expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("stops on Esc when the composer has focus", () => {
    const onStop = vi.fn();
    render(<Composer running onSend={() => {}} onStop={onStop} />);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Message" }), { key: "Escape" });
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("shows Send and ignores Esc when idle", () => {
    const onStop = vi.fn();
    const onSend = vi.fn();
    render(<Composer running={false} onSend={onSend} onStop={onStop} />);
    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.keyDown(box, { key: "Escape" });
    expect(onStop).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    fireEvent.change(box, { target: { value: "hi" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith("hi");
  });
});

describe("ChatHeader", () => {
  it("has no Stop button, even while a turn runs", () => {
    header(true);
    expect(screen.queryByRole("button", { name: /Stop/ })).toBeNull();
  });

  it("disables Compact while a turn runs", () => {
    const onCompact = header(true);
    const compact = screen.getByRole("button", { name: /Compact/ });
    expect(compact).toBeDisabled();
    fireEvent.click(compact);
    expect(onCompact).not.toHaveBeenCalled();
  });

  it("compacts when idle", () => {
    const onCompact = header(false);
    fireEvent.click(screen.getByRole("button", { name: /Compact/ }));
    expect(onCompact).toHaveBeenCalledTimes(1);
  });

  it("keeps the context bar", () => {
    header(false);
    expect(screen.getByRole("meter", { name: "Context used" })).toHaveAttribute(
      "aria-valuenow",
      "90000",
    );
  });

  it("words the compact line as specified", () => {
    expect(compactedText(112_400, 18_200)).toBe("Context compacted: 112k to 18k tokens.");
  });
});
