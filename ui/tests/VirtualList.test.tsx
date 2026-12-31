// Step 7: the message list is virtualized for long chats (spec 10).
import { render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MessageList, VIRTUAL_THRESHOLD } from "../src/components/MessageList";
import { applyUserPrompt } from "../src/core/dispatch";
import { emptyLog, useEvents } from "../src/stores/events";

function chat(id: string, n: number) {
  for (let i = 0; i < n; i++) applyUserPrompt(id, `message ${i}`);
  return useEvents.getState().logs[id] ?? emptyLog();
}

describe("virtualized message list", () => {
  // jsdom has no layout: give the list a viewport and each row a height.
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(800);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(760);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.dataset.index !== undefined ? 96 : 800;
    });
  });
  afterEach(() => vi.restoreAllMocks());

  it("renders only the rows near the viewport in a long chat", () => {
    const log = chat("long", 400);
    render(<MessageList log={log} settled={{}} waitingSessions={new Set()} />);
    const list = screen.getByLabelText("Messages");
    expect(list.dataset.virtual).toBe("on");
    const rendered = list.querySelectorAll("[data-row]").length;
    expect(rendered).toBeGreaterThan(0);
    expect(rendered).toBeLessThan(60);
  });

  it("renders every row in a short chat", () => {
    const log = chat("short", 10);
    render(<MessageList log={log} settled={{}} waitingSessions={new Set()} />);
    const list = screen.getByLabelText("Messages");
    expect(list.dataset.virtual).toBe("off");
    expect(list.querySelectorAll("[data-row]")).toHaveLength(10);
    expect(VIRTUAL_THRESHOLD).toBeGreaterThan(10);
  });
});
