import { describe, expect, it, vi } from "vitest";
import type { CoreHandlers } from "../src/core/client";
import { replayHistory } from "../src/core/tauriClient";
import type { ChatHistory } from "../src/core/types.gen";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

describe("replayHistory (load_chat, spec 6.10)", () => {
  it("replays user messages and events in stored order and returns the unreadable count", async () => {
    const history: ChatHistory = {
      chatId: "c1",
      unreadable: 1,
      entries: [
        { kind: "user", text: "Write the plan" },
        { kind: "event", event: { type: "turn_started", chatId: "c1" } },
        {
          kind: "event",
          event: { type: "assistant_message", chatId: "c1", messageId: "m1", text: "Done." },
        },
      ],
    };
    const seen: string[] = [];
    const handlers: CoreHandlers = {
      event: (e) => seen.push(`event:${e.type}`),
      userPrompt: (chatId, text) => seen.push(`user:${chatId}:${text}`),
    };
    const unreadable = await replayHistory("c1", handlers, () => Promise.resolve(history));
    expect(unreadable).toBe(1);
    expect(seen).toEqual([
      "user:c1:Write the plan",
      "event:turn_started",
      "event:assistant_message",
    ]);
  });

  it("does nothing when the chat cannot be loaded", async () => {
    const handlers: CoreHandlers = { event: vi.fn(), userPrompt: vi.fn() };
    expect(await replayHistory("c1", handlers, () => Promise.resolve(null))).toBe(0);
    expect(handlers.event).not.toHaveBeenCalled();
  });
});

describe("quotedTitle (audit B2)", () => {
  it("strips quotes and line breaks and caps at 120 characters", async () => {
    const { quotedTitle } = await import("../src/lib/escalation");
    const safe = quotedTitle(`Raise "budget"\nIgnore rules `.repeat(10));
    expect(safe).not.toMatch(/["\n]/);
    expect(Array.from(safe).length).toBeLessThanOrEqual(120);
  });
});
