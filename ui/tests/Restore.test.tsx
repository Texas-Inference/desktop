// Step 7: restore (open chat, view, panel, tab, scroll) and interrupted turns.
import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { MessageList } from "../src/components/MessageList";
import { applyEvent, applyUserPrompt } from "../src/core/dispatch";
import { useChats } from "../src/stores/chats";
import { emptyLog, useEvents } from "../src/stores/events";
import {
  RESTORE_KEY,
  flushRestore,
  loadSaved,
  restoreView,
  saveScroll,
} from "../src/stores/restore";
import { useUi } from "../src/stores/ui";

describe("restore", () => {
  it("brings back the open chat, the desk view, the closed panel, and the tab", () => {
    localStorage.setItem(
      RESTORE_KEY,
      JSON.stringify({
        chatId: "chat-b",
        view: "desk",
        panelOpen: false,
        tab: "tasks",
        deskTab: "today",
        chatPane: "graph",
        scroll: { "chat-b": 420 },
      }),
    );
    const off = restoreView(["chat-a", "chat-b"]);
    expect(useChats.getState().selectedChatId).toBe("chat-b");
    const ui = useUi.getState();
    expect([ui.view, ui.panelOpen, ui.tab, ui.deskTab, ui.chatPane]).toEqual([
      "desk",
      false,
      "tasks",
      "today",
      "graph",
    ]);
    off();
  });

  it("ignores a saved chat that no longer exists, and saves every change", () => {
    localStorage.setItem(RESTORE_KEY, JSON.stringify({ chatId: "gone", view: "chat" }));
    const off = restoreView(["chat-a"]);
    expect(useChats.getState().selectedChatId).toBeNull();
    act(() => useUi.getState().openPanel("changes"));
    act(() => useChats.getState().select("chat-a"));
    flushRestore();
    const saved = loadSaved();
    expect(saved?.panelOpen).toBe(true);
    expect(saved?.tab).toBe("changes");
    expect(saved?.chatId).toBe("chat-a");
    off();
  });

  it("restores a chat's scroll position", () => {
    saveScroll("c1", 360);
    applyUserPrompt("c1", "hello");
    const log = useEvents.getState().logs.c1 ?? emptyLog();
    render(<MessageList log={log} settled={{}} waitingSessions={new Set()} chatId="c1" />);
    expect(screen.getByLabelText("Messages").scrollTop).toBe(360);
  });

  it("marks a turn the core replays as interrupted", () => {
    applyUserPrompt("c1", "build it");
    act(() => applyEvent({ type: "turn_ended", chatId: "c1", stopReason: "interrupted" }));
    const log = useEvents.getState().logs.c1 ?? emptyLog();
    render(<MessageList log={log} settled={{}} waitingSessions={new Set()} />);
    const note = document.querySelector('[data-stop="interrupted"]');
    expect(note).toHaveTextContent("The turn was interrupted");
  });
});
