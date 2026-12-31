import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { FirstRun, detectPlatformOs, unsignedBuildNotice } from "../src/components/FirstRun";
import { CoreError } from "../src/core/client";
import { applyEvent, applyUserPrompt } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import { tauriClient } from "../src/core/tauriClient";
import type { Timeline } from "../src/core/timeline";
import type { ChatMeta, ProjectMeta } from "../src/core/types.gen";
import {
  installNativeContextMenuGuard,
  shouldAllowNativeContextMenu,
} from "../src/lib/contextMenu";
import { Main } from "../src/screens/Main";
import { effectiveHarnessState, isChatWorking, useChats } from "../src/stores/chats";
import { useEvents } from "../src/stores/events";
import { resetStores } from "../src/stores/reset";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: () => false,
}));

function makeProject(overrides: Partial<ProjectMeta> = {}): ProjectMeta {
  return {
    id: "proj_win",
    name: "Windows Vault",
    root: "C:\\Users\\developer\\vault",
    missing: false,
    autoModeDefault: false,
    ...overrides,
  };
}

function makeChat(overrides: Partial<ChatMeta> = {}): ChatMeta {
  return {
    id: "chat_1",
    projectId: "proj_win",
    title: "New chat",
    created: "2026-04-10T10:00:00Z",
    updated: "2026-04-10T10:00:00Z",
    running: false,
    pendingApprovals: 0,
    imported: false,
    ...overrides,
  };
}

function makeTimeline(overrides: Partial<Timeline> = {}): Timeline {
  return {
    description: "test",
    projects: [makeProject()],
    chats: [],
    activeChatId: "",
    trees: { proj_win: ["README.md"] },
    files: { proj_win: { "README.md": "# Vault\n" } },
    snapshots: {},
    steps: [],
    ...overrides,
  };
}

describe("v0.1.2 Windows dogfooding UX regressions", () => {
  beforeEach(() => {
    resetStores();
    vi.mocked(invoke).mockReset();
  });

  describe("Bug 1: Auto-open a ready chat on launch (no blank 'No chat selected' screen)", () => {
    it("opens the most recent chat when activeChatId is null and chats exist", async () => {
      const older = makeChat({
        id: "chat_old",
        title: "Older chat",
        updated: "2026-04-09T09:00:00Z",
      });
      const newer = makeChat({
        id: "chat_new",
        title: "Most recent chat",
        updated: "2026-04-10T15:30:00Z",
      });
      const client = fixtureClient(makeTimeline({ chats: [older, newer], activeChatId: "" }), {
        speed: 0,
      });

      render(
        <Main
          client={client}
          initialState={{ projects: [makeProject()], chats: [older, newer], activeChatId: null }}
        />,
      );

      await waitFor(() => {
        expect(useChats.getState().selectedChatId).toBe("chat_new");
      });
      expect(screen.getByLabelText("Message")).toBeInTheDocument();
      expect(screen.queryByText("No chat selected")).toBeNull();
    });

    it("creates and selects a single ready-to-type empty draft chat when project has zero chats", async () => {
      const client = fixtureClient(makeTimeline({ chats: [], activeChatId: "" }), { speed: 0 });
      const createSpy = vi.spyOn(client, "createChat");

      render(
        <Main
          client={client}
          initialState={{ projects: [makeProject()], chats: [], activeChatId: null }}
        />,
      );

      await waitFor(() => {
        expect(createSpy).toHaveBeenCalledTimes(1);
        expect(createSpy).toHaveBeenCalledWith("proj_win");
        expect(useChats.getState().selectedChatId).not.toBeNull();
      });
      expect(screen.getByLabelText("Message")).toBeInTheDocument();
      expect(screen.queryByText("No chat selected")).toBeNull();
    });
  });

  describe("Bug 2: Prevent empty duplicate chats when clicking 'New chat' repeatedly", () => {
    it("focuses the composer instead of creating another empty chat when active chat has 0 messages", async () => {
      const emptyChat = makeChat({ id: "chat_empty", title: "New chat" });
      const client = fixtureClient(
        makeTimeline({ chats: [emptyChat], activeChatId: "chat_empty" }),
        { speed: 0 },
      );
      const createSpy = vi.spyOn(client, "createChat");

      render(<Main client={client} />);

      const composer = await screen.findByLabelText("Message");
      const newChatBtn = screen.getAllByRole("button", { name: "New chat" })[0];
      if (!newChatBtn) throw new Error("missing New chat button");
      newChatBtn.focus();
      expect(document.activeElement).toBe(newChatBtn);

      fireEvent.click(newChatBtn);
      fireEvent.click(newChatBtn);

      expect(createSpy).not.toHaveBeenCalled();
      expect(Object.keys(useChats.getState().chats)).toEqual(["chat_empty"]);
      await waitFor(() => {
        expect(document.activeElement).toBe(composer);
      });
    });

    it("creates a new chat and focuses the composer when active chat already has messages", async () => {
      const usedChat = makeChat({ id: "chat_used", title: "Used chat" });
      const client = fixtureClient(makeTimeline({ chats: [usedChat], activeChatId: "chat_used" }), {
        speed: 0,
      });
      const createSpy = vi.spyOn(client, "createChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      act(() => {
        applyUserPrompt("chat_used", "Hello agent");
      });

      fireEvent.click(screen.getByRole("button", { name: "New chat" }));

      await waitFor(() => {
        expect(createSpy).toHaveBeenCalledTimes(1);
        expect(Object.keys(useChats.getState().chats)).toHaveLength(2);
        expect(useChats.getState().selectedChatId).not.toBe("chat_used");
      });
      expect(document.activeElement).toBe(screen.getByLabelText("Message"));
    });
  });

  describe("Bug 3: Allow deleting chats cleanly", () => {
    it("deletes an empty chat immediately via the delete button and selects the next chat", async () => {
      const first = makeChat({
        id: "chat_a",
        title: "New chat",
        created: "2026-04-10T12:00:00Z",
        updated: "2026-04-10T12:00:00Z",
      });
      const second = makeChat({
        id: "chat_b",
        title: "Keep me",
        updated: "2026-04-10T11:00:00Z",
      });
      const client = fixtureClient(
        makeTimeline({ chats: [first, second], activeChatId: "chat_a" }),
        { speed: 0 },
      );
      const deleteSpy = vi.spyOn(client, "deleteChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      fireEvent.click(screen.getByTestId("delete-chat-chat_a"));

      await waitFor(() => {
        expect(deleteSpy).toHaveBeenCalledWith("chat_a");
        expect(useChats.getState().chats["chat_a"]).toBeUndefined();
        expect(useChats.getState().selectedChatId).toBe("chat_b");
      });
    });

    it("requires Delete/Cancel confirmation for an unselected historical chat whose log is not yet loaded", async () => {
      const active = makeChat({
        id: "chat_active",
        title: "New chat",
        created: "2026-04-10T12:00:00Z",
        updated: "2026-04-10T12:00:00Z",
      });
      const historical = makeChat({
        id: "chat_hist_unloaded",
        title: "Auth refactor",
        created: "2026-04-09T09:00:00Z",
        updated: "2026-04-09T11:30:00Z",
      });
      const client = fixtureClient(
        makeTimeline({ chats: [active, historical], activeChatId: "chat_active" }),
        { speed: 0 },
      );
      const deleteSpy = vi.spyOn(client, "deleteChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      // Unselected historical chat has no loaded log in memory yet.
      expect(useEvents.getState().logs["chat_hist_unloaded"]).toBeUndefined();

      fireEvent.click(screen.getByTestId("delete-chat-chat_hist_unloaded"));
      expect(deleteSpy).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "Confirm delete" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Cancel delete" })).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Confirm delete" }));
      await waitFor(() => {
        expect(deleteSpy).toHaveBeenCalledWith("chat_hist_unloaded");
        expect(useChats.getState().chats["chat_hist_unloaded"]).toBeUndefined();
      });
    });

    it("asks for confirmation on a non-empty chat via context menu and deletes only on confirm", async () => {
      const chat = makeChat({ id: "chat_hist", title: "Important thread" });
      const other = makeChat({
        id: "chat_other",
        title: "Other thread",
        updated: "2026-04-09T10:00:00Z",
      });
      const client = fixtureClient(
        makeTimeline({ chats: [chat, other], activeChatId: "chat_hist" }),
        { speed: 0 },
      );
      const deleteSpy = vi.spyOn(client, "deleteChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      act(() => {
        applyUserPrompt("chat_hist", "Do not lose this accidentally");
      });

      const nav = screen.getByRole("navigation");
      const chatBtn = within(nav).getByRole("button", { name: "Important thread" });
      fireEvent.contextMenu(chatBtn, { clientX: 80, clientY: 120 });

      const menu = screen.getByRole("menu", { name: "Actions for Important thread" });
      fireEvent.click(within(menu).getByRole("menuitem", { name: /Delete chat/ }));

      // Non-empty chat must not delete until confirmed.
      expect(deleteSpy).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "Confirm delete" })).toBeInTheDocument();

      // Cancelling keeps the chat intact.
      fireEvent.click(screen.getByRole("button", { name: "Cancel delete" }));
      expect(deleteSpy).not.toHaveBeenCalled();
      expect(useChats.getState().chats["chat_hist"]).toBeDefined();

      // Trigger delete again and confirm.
      fireEvent.click(screen.getByTestId("delete-chat-chat_hist"));
      fireEvent.click(screen.getByRole("button", { name: "Confirm delete" }));

      await waitFor(() => {
        expect(deleteSpy).toHaveBeenCalledWith("chat_hist");
        expect(useChats.getState().chats["chat_hist"]).toBeUndefined();
        expect(useChats.getState().selectedChatId).toBe("chat_other");
      });
    });

    it("opens a single fresh empty draft when the last remaining chat is deleted", async () => {
      const only = makeChat({
        id: "chat_only",
        title: "New chat",
        created: "2026-04-10T10:00:00Z",
        updated: "2026-04-10T10:00:00Z",
      });
      const client = fixtureClient(makeTimeline({ chats: [only], activeChatId: "chat_only" }), {
        speed: 0,
      });
      const deleteSpy = vi.spyOn(client, "deleteChat");
      const createSpy = vi.spyOn(client, "createChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      fireEvent.click(screen.getByTestId("delete-chat-chat_only"));

      await waitFor(() => {
        expect(deleteSpy).toHaveBeenCalledWith("chat_only");
        expect(createSpy).toHaveBeenCalledTimes(1);
        expect(useChats.getState().chats["chat_only"]).toBeUndefined();
        const remainingIds = Object.keys(useChats.getState().chats);
        expect(remainingIds).toHaveLength(1);
        expect(useChats.getState().selectedChatId).toBe(remainingIds[0]);
      });
      expect(screen.getByLabelText("Message")).toBeInTheDocument();
      expect(screen.queryByText("No chat selected")).toBeNull();
    });

    it("tauriClient.deleteChat invokes the Rust delete_chat command", async () => {
      vi.mocked(invoke).mockResolvedValueOnce(null);
      await tauriClient().deleteChat("chat_del");
      expect(invoke).toHaveBeenCalledWith("delete_chat", { chatId: "chat_del" });
    });

    it("closes the first chat context menu when right-clicking a second chat or scrolling, and clamps coordinates", async () => {
      const first = makeChat({
        id: "chat_m1",
        title: "First thread",
        updated: "2026-04-10T12:00:00Z",
      });
      const second = makeChat({
        id: "chat_m2",
        title: "Second thread",
        updated: "2026-04-10T11:00:00Z",
      });
      const client = fixtureClient(
        makeTimeline({ chats: [first, second], activeChatId: "chat_m1" }),
        { speed: 0 },
      );

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      const nav = screen.getByRole("navigation");
      const firstBtn = within(nav).getByRole("button", { name: "First thread" });
      const secondBtn = within(nav).getByRole("button", { name: "Second thread" });

      // Negative coordinates are clamped to >= 8px.
      fireEvent.contextMenu(firstBtn, { clientX: -50, clientY: -20 });
      const firstMenu = screen.getByRole("menu", { name: "Actions for First thread" });
      expect(firstMenu.style.left).toBe("8px");
      expect(firstMenu.style.top).toBe("8px");

      // Right-clicking a second chat closes the first menu and opens only the second.
      fireEvent.contextMenu(secondBtn, { clientX: 60, clientY: 90 });
      expect(screen.queryByRole("menu", { name: "Actions for First thread" })).toBeNull();
      expect(screen.getByRole("menu", { name: "Actions for Second thread" })).toBeInTheDocument();

      // Scrolling closes the open menu.
      fireEvent.scroll(nav);
      expect(screen.queryByRole("menu", { name: "Actions for Second thread" })).toBeNull();
    });

    it("guards replacement createChat in onDeleteChat against concurrent New chat clicks", async () => {
      const only = makeChat({
        id: "chat_race",
        title: "New chat",
        created: "2026-04-10T10:00:00Z",
        updated: "2026-04-10T10:00:00Z",
      });
      const client = fixtureClient(makeTimeline({ chats: [only], activeChatId: "chat_race" }), {
        speed: 0,
      });
      let resolveCreate: ((chat: ChatMeta) => void) | null = null;
      const createSpy = vi.spyOn(client, "createChat").mockImplementation(
        () =>
          new Promise<ChatMeta>((resolve) => {
            resolveCreate = resolve;
          }),
      );

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      fireEvent.click(screen.getByTestId("delete-chat-chat_race"));
      await waitFor(() => expect(createSpy).toHaveBeenCalledTimes(1));

      // Clicking New chat while replacement createChat is in flight must not spawn a second chat.
      const newChatBtn = screen.getAllByRole("button", { name: "New chat" })[0];
      if (!newChatBtn) throw new Error("missing New chat button");
      fireEvent.click(newChatBtn);
      expect(createSpy).toHaveBeenCalledTimes(1);

      act(() => {
        resolveCreate?.(
          makeChat({
            id: "chat_fresh",
            title: "New chat",
            created: "2026-04-10T12:00:00Z",
            updated: "2026-04-10T12:00:00Z",
          }),
        );
      });
      await waitFor(() => expect(useChats.getState().selectedChatId).toBe("chat_fresh"));
      expect(Object.keys(useChats.getState().chats)).toEqual(["chat_fresh"]);
    });
  });

  describe("Bug 4: Disable raw browser WebView context menu on non-editable surfaces", () => {
    it("prevents default on non-editable UI while allowing inputs, textareas, contenteditable, and selections", () => {
      const cleanup = installNativeContextMenuGuard();
      const container = document.createElement("div");
      container.innerHTML = `
        <div id="chrome">Sidebar Chrome</div>
        <button id="btn" type="button">Action</button>
        <input id="txt" type="text" value="hello" />
        <textarea id="area">draft</textarea>
        <div id="ce" contenteditable="true">editable</div>
        <p id="msg">Selectable assistant output</p>
      `;
      document.body.appendChild(container);

      try {
        const chrome = container.querySelector("#chrome");
        const btn = container.querySelector("#btn");
        const txt = container.querySelector("#txt");
        const area = container.querySelector("#area");
        const ce = container.querySelector("#ce");
        const msg = container.querySelector("#msg");
        if (!chrome || !btn || !txt || !area || !ce || !msg) {
          throw new Error("missing test DOM elements");
        }

        const chromeEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        chrome.dispatchEvent(chromeEvt);
        expect(chromeEvt.defaultPrevented).toBe(true);

        const btnEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        btn.dispatchEvent(btnEvt);
        expect(btnEvt.defaultPrevented).toBe(true);

        const txtEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        txt.dispatchEvent(txtEvt);
        expect(txtEvt.defaultPrevented).toBe(false);

        const areaEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        area.dispatchEvent(areaEvt);
        expect(areaEvt.defaultPrevented).toBe(false);

        const ceEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        ce.dispatchEvent(ceEvt);
        expect(ceEvt.defaultPrevented).toBe(false);

        // With a non-empty text selection, right-click is allowed for Copy.
        const range = document.createRange();
        range.selectNodeContents(msg);
        const sel = window.getSelection();
        sel?.removeAllRanges();
        sel?.addRange(range);
        expect(shouldAllowNativeContextMenu(msg)).toBe(true);
        const selEvt = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
        msg.dispatchEvent(selEvt);
        expect(selEvt.defaultPrevented).toBe(false);
        sel?.removeAllRanges();
      } finally {
        cleanup();
        container.remove();
      }
    });
  });

  describe("Bug 5: Single source of truth for footer & composer status, error clears working", () => {
    it("clears running immediately on an API error (e.g. HTTP 400) so composer never stays stuck working", async () => {
      const chat = makeChat({ id: "chat_err", title: "API error chat" });
      const client = fixtureClient(makeTimeline({ chats: [chat], activeChatId: "chat_err" }), {
        speed: 0,
      });

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      act(() => {
        applyEvent({ type: "harness_status", state: "ready", detail: "" });
        applyEvent({ type: "turn_started", chatId: "chat_err" });
      });

      expect(screen.getByText("Connected")).toBeInTheDocument();
      expect(screen.getByPlaceholderText(/The agent is working/)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();

      // API HTTP 400 error arrives without a turn_ended event.
      act(() => {
        applyEvent({
          type: "error",
          chatId: "chat_err",
          code: "api_error",
          message: "HTTP 400 Bad Request: invalid message payload",
        });
      });

      expect(isChatWorking(useChats.getState(), "chat_err")).toBe(false);
      expect(screen.getByPlaceholderText("Message the agent")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Send" })).toBeInTheDocument();
      expect(useEvents.getState().logs["chat_err"]?.items.at(-1)).toMatchObject({
        kind: "error",
        code: "api_error",
      });
    });

    it("never shows 'Agent stopped' in the footer while composer says 'The agent is working'", async () => {
      const chat = makeChat({ id: "chat_sync", title: "Sync chat" });
      const client = fixtureClient(makeTimeline({ chats: [chat], activeChatId: "chat_sync" }), {
        speed: 0,
      });

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      // On boot, appStatus seeds ready -> footer says Connected, not Agent stopped.
      await waitFor(() => {
        expect(screen.getByText("Connected")).toBeInTheDocument();
      });

      act(() => {
        applyEvent({ type: "turn_started", chatId: "chat_sync" });
      });
      expect(screen.getByPlaceholderText(/The agent is working/)).toBeInTheDocument();
      expect(effectiveHarnessState(useChats.getState())).toBe("ready");

      // If the harness fails/stops, BOTH footer and composer transition together.
      act(() => {
        applyEvent({ type: "harness_status", state: "failed", detail: "sidecar exited" });
      });

      expect(screen.getByText("Agent stopped")).toBeInTheDocument();
      expect(isChatWorking(useChats.getState(), "chat_sync")).toBe(false);
      expect(screen.getByPlaceholderText("Message the agent")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    });

    it("clears running if sendPrompt rejects directly (e.g. HTTP 400 from core)", async () => {
      const chat = makeChat({ id: "chat_rej", title: "Reject chat" });
      const client = fixtureClient(makeTimeline({ chats: [chat], activeChatId: "chat_rej" }), {
        speed: 0,
      });
      vi.spyOn(client, "sendPrompt").mockRejectedValueOnce(
        new CoreError("api_error", "HTTP 400 Bad Request"),
      );

      render(<Main client={client} />);
      const area = await screen.findByLabelText("Message");
      fireEvent.change(area, { target: { value: "Trigger 400" } });
      fireEvent.click(screen.getByRole("button", { name: "Send" }));

      expect(await screen.findByRole("alert")).toHaveTextContent("HTTP 400 Bad Request");
      expect(isChatWorking(useChats.getState(), "chat_rej")).toBe(false);
      expect(screen.getByPlaceholderText("Message the agent")).toBeInTheDocument();
    });

    it("upgrades harness from 'starting' to 'ready' via appStatus on boot without overwriting live harness_status", async () => {
      const chat = makeChat({ id: "chat_boot", title: "Boot race chat" });
      const client = fixtureClient(makeTimeline({ chats: [chat], activeChatId: "chat_boot" }), {
        speed: 0,
      });

      // Simulate Root.tsx seeding harness as "starting" before Main mounts.
      useChats.getState().setHarness("starting", "");
      const { unmount } = render(<Main client={client} />);

      await waitFor(() => {
        expect(screen.getByText("Connected")).toBeInTheDocument();
      });
      unmount();

      // Now verify a live harness_status event after subscribe is NOT overwritten by a delayed appStatus.
      resetStores();
      let resolveStatus: ((v: Awaited<ReturnType<typeof client.appStatus>>) => void) | null = null;
      const client2 = fixtureClient(makeTimeline({ chats: [chat], activeChatId: "chat_boot" }), {
        speed: 0,
      });
      const origStatus = client2.appStatus.bind(client2);
      vi.spyOn(client2, "appStatus").mockImplementation(
        () =>
          new Promise((resolve) => {
            resolveStatus = resolve;
          }),
      );
      let emitLive:
        ((ev: { type: "harness_status"; state: "failed"; detail: string }) => void) | null = null;
      vi.spyOn(client2, "subscribe").mockImplementation((handlers) => {
        emitLive = (ev) => handlers.event(ev);
        return () => {};
      });

      useChats.getState().setHarness("starting", "");
      render(<Main client={client2} />);
      await waitFor(() => expect(emitLive).not.toBeNull());

      // Live failure arrives before delayed appStatus resolves.
      act(() => {
        emitLive?.({ type: "harness_status", state: "failed", detail: "crashed" });
      });
      expect(screen.getByText("Agent stopped")).toBeInTheDocument();

      // Delayed appStatus resolves with stale "ready" -> must NOT overwrite live "failed".
      const realStatus = await origStatus();
      await act(async () => {
        resolveStatus?.({ ...realStatus, harness: "ready" });
        await Promise.resolve();
      });
      expect(screen.getByText("Agent stopped")).toBeInTheDocument();
    });

    it("evicts bootAutoChat cache on transient createChat failure so a retry succeeds", async () => {
      const client = fixtureClient(makeTimeline({ chats: [], activeChatId: "" }), { speed: 0 });
      const fresh = makeChat({
        id: "chat_retry_ok",
        title: "New chat",
        created: "2026-04-10T10:00:00Z",
        updated: "2026-04-10T10:00:00Z",
      });
      const createSpy = vi
        .spyOn(client, "createChat")
        .mockRejectedValueOnce(new CoreError("transient", "Core restarting"))
        .mockResolvedValueOnce(fresh);

      const firstRender = render(
        <Main
          client={client}
          initialState={{ projects: [makeProject()], chats: [], activeChatId: null }}
        />,
      );
      await waitFor(() => expect(createSpy).toHaveBeenCalledTimes(1));
      firstRender.unmount();

      // Remounting with the same client retries createChat instead of reusing the failed promise.
      render(
        <Main
          client={client}
          initialState={{ projects: [makeProject()], chats: [], activeChatId: null }}
        />,
      );
      await waitFor(() => {
        expect(createSpy).toHaveBeenCalledTimes(2);
        expect(useChats.getState().selectedChatId).toBe("chat_retry_ok");
      });
    });
  });

  describe("Bug 6 & Bug 7: Onboarding copy, viewport logo clipping, and Windows platform banner", () => {
    it("uses clean Obsidian vault recommendation copy without comma slop", () => {
      const client = fixtureClient(makeTimeline(), { firstRun: true, os: "windows", speed: 0 });
      render(<FirstRun client={client} />);

      expect(screen.getByText("We recommend an Obsidian vault.")).toBeInTheDocument();
      expect(screen.queryByText(/Any folder, an Obsidian vault too/i)).toBeNull();
    });

    it("avoids top-clipping flex items-center on FirstRun and uses overflow-y-auto + m-auto + top padding", () => {
      const client = fixtureClient(makeTimeline(), { firstRun: true, os: "windows", speed: 0 });
      render(<FirstRun client={client} />);

      const outer = screen.getByTestId("first-run-container");
      expect(outer.className).toContain("overflow-y-auto");
      expect(outer.className).not.toContain("items-center");
      expect(outer.className).toMatch(/pt-(8|10|12)/);
      const inner = outer.firstElementChild as HTMLElement;
      expect(inner.className).toContain("m-auto");
    });

    it("shows Windows credential banner on Windows and macOS keychain banner on macOS", async () => {
      const winClient = fixtureClient(makeTimeline(), { firstRun: true, os: "windows", speed: 0 });
      const { unmount } = render(<FirstRun client={winClient} />);

      expect(
        await screen.findByText(
          "This is an unsigned test build. Windows may prompt for credential access after each update.",
        ),
      ).toBeInTheDocument();
      expect(screen.queryByText(/macOS may ask for keychain access/i)).toBeNull();
      unmount();

      const macClient = fixtureClient(makeTimeline(), { firstRun: true, os: "macos", speed: 0 });
      render(<FirstRun client={macClient} />);
      expect(
        await screen.findByText(
          "This is an unsigned test build. macOS may ask for keychain access after each update.",
        ),
      ).toBeInTheDocument();

      expect(detectPlatformOs("linux")).toBe("other");
      expect(unsignedBuildNotice("other")).toBe(
        "This is an unsigned test build. Your OS may ask for credential access after each update.",
      );
    });
  });
});
