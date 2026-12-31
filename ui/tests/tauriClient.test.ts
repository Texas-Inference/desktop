// Audit minor 11: the production client's step 7 commands, with `invoke` mocked.
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
const listen = vi.fn<(...args: unknown[]) => Promise<() => void>>(() => Promise.resolve(() => {}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: (...a: unknown[]) => listen(...a) }));

const { tauriClient } = await import("../src/core/tauriClient");
const { CoreError } = await import("../src/core/client");

describe("tauriClient", () => {
  beforeEach(() => {
    invoke.mockReset();
    listen.mockReset();
    listen.mockImplementation(() => Promise.resolve(() => {}));
  });

  it("imports a skill through the core command, which owns the picker and confirms", async () => {
    invoke.mockResolvedValueOnce({ name: "ship-card", skipped: [".git"] });
    const result = await tauriClient().importSkill();
    expect(invoke).toHaveBeenCalledWith("import_skill", {});
    expect(result).toEqual({ name: "ship-card", skipped: [".git"] });
  });

  it("returns null when the user cancels the picker", async () => {
    invoke.mockResolvedValueOnce(null);
    expect(await tauriClient().importSkill()).toBeNull();
  });

  it("turns a refusal into a CoreError with the core's code", async () => {
    invoke.mockRejectedValueOnce({ code: "skill_import", message: "The folder has no SKILL.md." });
    await expect(tauriClient().importSkill()).rejects.toEqual(
      new CoreError("skill_import", "The folder has no SKILL.md."),
    );
  });

  it("exports diagnostics and removes skills through their commands", async () => {
    invoke.mockResolvedValue(null);
    const c = tauriClient();
    await c.exportDiagnostics();
    await c.removeSkill("ship-card");
    expect(invoke.mock.calls.map((x) => x[0])).toEqual(["export_diagnostics", "remove_skill"]);
    expect(invoke.mock.calls[1]?.[1]).toEqual({ name: "ship-card" });
  });

  it("surfaces CoreError rejections on compactChat, answerApproval, answerEscalation, and generateReport", async () => {
    const c = tauriClient();

    invoke.mockRejectedValueOnce({ code: "compact_failed", message: "Turn still running" });
    await expect(c.compactChat("c1")).rejects.toEqual(
      new CoreError("compact_failed", "Turn still running"),
    );

    invoke.mockRejectedValueOnce({ code: "approval_missing", message: "No such approval" });
    await expect(c.answerApproval("c1", "a1", "allow_once")).rejects.toEqual(
      new CoreError("approval_missing", "No such approval"),
    );

    invoke.mockRejectedValueOnce({ code: "escalation_missing", message: "Already answered" });
    await expect(c.answerEscalation("c1", "e1", "approve")).rejects.toEqual(
      new CoreError("escalation_missing", "Already answered"),
    );

    invoke.mockRejectedValueOnce({ code: "report_rate_limited", message: "Wait before retrying" });
    await expect(c.generateReport("all", "day")).rejects.toEqual(
      new CoreError("report_rate_limited", "Wait before retrying"),
    );
  });

  it("does not poison loadedChats when load_chat fails, buffers live events during load, and marks created chats loaded", async () => {
    const liveRef: { emit: ((msg: { payload: unknown }) => void) | null } = { emit: null };
    listen.mockImplementation((...args: unknown[]) => {
      liveRef.emit = args[1] as (msg: { payload: unknown }) => void;
      return Promise.resolve(() => {});
    });

    const c = tauriClient();
    const events: unknown[] = [];
    const prompts: Array<[string, string]> = [];
    const off = c.subscribe({
      event: (e) => events.push(e),
      userPrompt: (cid, text) => prompts.push([cid, text]),
    });
    await Promise.resolve();

    // 1. First load_chat fails: must NOT poison loadedChats, and live event during failure still delivers.
    let rejectFirst!: (err: unknown) => void;
    invoke.mockImplementationOnce(
      () =>
        new Promise((_res, rej) => {
          rejectFirst = rej;
        }),
    );
    const p1 = c.loadChat?.("c_retry");
    liveRef.emit?.({ payload: { type: "turn_started", chatId: "c_retry" } });
    rejectFirst(new Error("transient disk error"));
    await p1;
    expect(events).toEqual([{ type: "turn_started", chatId: "c_retry" }]);

    // 2. Second load_chat succeeds: buffers live events, replays history once, reports unreadable, drains without duplicates.
    events.length = 0;
    let resolveSecond!: (val: unknown) => void;
    invoke.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveSecond = res;
        }),
    );
    const p2 = c.loadChat?.("c_retry");
    // Duplicate of persisted message + genuinely new live event arrive while load_chat is in flight.
    liveRef.emit?.({
      payload: { type: "assistant_message", chatId: "c_retry", messageId: "m1", text: "persisted" },
    });
    liveRef.emit?.({
      payload: { type: "assistant_delta", chatId: "c_retry", messageId: "m1", text: "stale" },
    });
    liveRef.emit?.({
      payload: { type: "assistant_delta", chatId: "c_retry", messageId: "m2", text: "live chunk" },
    });
    resolveSecond({
      chatId: "c_retry",
      unreadable: 2,
      entries: [
        { kind: "user", text: "hello" },
        {
          kind: "event",
          event: {
            type: "assistant_message",
            chatId: "c_retry",
            messageId: "m1",
            text: "persisted",
          },
        },
      ],
    });
    const unreadable = await p2;
    expect(unreadable).toBe(2);
    expect(prompts).toEqual([["c_retry", "hello"]]);
    expect(events).toEqual([
      { type: "assistant_message", chatId: "c_retry", messageId: "m1", text: "persisted" },
      {
        type: "error",
        chatId: "c_retry",
        code: "history_unreadable",
        message: "2 lines of history could not be read.",
      },
      { type: "assistant_delta", chatId: "c_retry", messageId: "m2", text: "live chunk" },
    ]);

    // 3. Newly created chat is marked loaded immediately so loadChat does not invoke load_chat.
    invoke.mockReset();
    invoke.mockResolvedValueOnce({
      id: "c_new",
      projectId: "p1",
      title: "New",
      created: "2026-12-13T00:00:00Z",
      updated: "2026-12-13T00:00:00Z",
      running: false,
      pendingApprovals: 0,
      imported: false,
      autoMode: false,
    });
    await c.createChat("p1");
    await c.loadChat?.("c_new");
    expect(invoke.mock.calls.map((x) => x[0])).toEqual(["create_chat"]);
    off();
  });

  it("preserves pendingChats across StrictMode cancel when mount 2 subscribes without re-calling loadChat", async () => {
    let resolveListen1!: (fn: () => void) => void;
    let resolveListen2!: (fn: () => void) => void;
    let resolveLoad1!: (val: unknown) => void;
    listen
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveListen1 = res;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveListen2 = res;
          }),
      );
    invoke
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveLoad1 = res;
          }),
      )
      .mockResolvedValueOnce({
        chatId: "c_strict",
        unreadable: 0,
        entries: [{ kind: "user", text: "replayed once" }],
      });

    const c = tauriClient();
    const prompts: string[] = [];
    const handlers = {
      event: () => {},
      userPrompt: (_cid: string, text: string) => prompts.push(text),
    };

    const off1 = c.subscribe(handlers);
    void c.loadChat?.("c_strict");
    resolveListen1(() => {});
    await Promise.resolve();
    await Promise.resolve();

    // Cancel mount 1 while load_chat is still awaiting; do NOT call loadChat again on mount 2.
    off1();
    const off2 = c.subscribe(handlers);
    resolveListen2(() => {});
    resolveLoad1({
      chatId: "c_strict",
      unreadable: 0,
      entries: [{ kind: "user", text: "stale mount 1" }],
    });

    await new Promise((r) => setTimeout(r, 10));
    expect(prompts).toEqual(["replayed once"]);
    off2();
  });

  it("does not let mount 1 cancelled load_chat delete mount 2 live buffer when mount 1 resolves first", async () => {
    const liveRef: { emit2: ((msg: { payload: unknown }) => void) | null } = { emit2: null };
    let resolveLoad1!: (val: unknown) => void;
    let resolveLoad2!: (val: unknown) => void;

    listen
      .mockImplementationOnce(() => Promise.resolve(() => {}))
      .mockImplementationOnce((...args: unknown[]) => {
        liveRef.emit2 = args[1] as (msg: { payload: unknown }) => void;
        return Promise.resolve(() => {});
      });

    invoke
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveLoad1 = res;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveLoad2 = res;
          }),
      );

    const c = tauriClient();
    const order: string[] = [];
    const handlers = {
      event: (e: { type: string; text?: string }) => {
        order.push(`event:${e.type}:${"text" in e ? (e.text ?? "") : ""}`);
      },
      userPrompt: (_cid: string, text: string) => {
        order.push(`user:${text}`);
      },
    };

    // Mount 1 starts load_chat #1, then StrictMode unmounts mount 1 before load_chat #1 resolves.
    const off1 = c.subscribe(handlers);
    void c.loadChat?.("c_race");
    await Promise.resolve();
    await Promise.resolve();
    off1();

    // Mount 2 subscribes and starts load_chat #2, registering mount 2's live buffer.
    const off2 = c.subscribe(handlers);
    await Promise.resolve();
    await Promise.resolve();

    // Mount 1's cancelled load_chat #1 resolves BEFORE mount 2's load_chat #2.
    resolveLoad1({
      chatId: "c_race",
      unreadable: 0,
      entries: [{ kind: "user", text: "stale mount 1" }],
    });
    await Promise.resolve();
    await Promise.resolve();

    // A live event arrives while mount 2's load_chat #2 is still in flight.
    liveRef.emit2?.({
      payload: {
        type: "assistant_delta",
        chatId: "c_race",
        messageId: "m_live",
        text: "live-after-history",
      },
    });
    // Must stay buffered until mount 2's history replays.
    expect(order).toEqual([]);

    // Mount 2's load_chat #2 resolves -> history replays first, then buffered live event replays after.
    resolveLoad2({
      chatId: "c_race",
      unreadable: 0,
      entries: [{ kind: "user", text: "history-first" }],
    });
    await new Promise((r) => setTimeout(r, 10));

    expect(order).toEqual(["user:history-first", "event:assistant_delta:live-after-history"]);
    off2();
  });

  it("clears livePrompts once loaded so failed load_chat retries never swallow later identical prompts", async () => {
    const c = tauriClient();
    const prompts: string[] = [];
    const off = c.subscribe({
      event: () => {},
      userPrompt: (_cid, text) => prompts.push(text),
    });
    await Promise.resolve();

    // 1. First load_chat fails, then user sends "continue" before retry succeeds.
    invoke.mockImplementation((cmd: string) => {
      if (cmd === "send_prompt") return Promise.resolve(null);
      return Promise.resolve(null);
    });
    invoke.mockRejectedValueOnce(new Error("transient io"));
    await c.loadChat("c_cont");

    await c.sendPrompt("c_cont", "continue");
    expect(prompts).toEqual(["continue"]);

    // 2. Retry load_chat succeeds with older history + the persisted live "continue".
    invoke.mockResolvedValueOnce({
      chatId: "c_cont",
      unreadable: 0,
      entries: [
        { kind: "user", text: "first task" },
        { kind: "user", text: "continue" },
      ],
    });
    await c.loadChat("c_cont");
    // "continue" was deduplicated once, leaving ["continue", "first task"].
    expect(prompts).toEqual(["continue", "first task"]);

    // 3. Subsequent identical "continue" sends after load must NEVER be swallowed or accumulated.
    await c.sendPrompt("c_cont", "continue");
    await c.sendPrompt("c_cont", "continue");
    expect(prompts).toEqual(["continue", "first task", "continue", "continue"]);
    off();
  });

  it("queries voice_status and invokes transcribe_audio with typed CoreError propagation", async () => {
    invoke.mockResolvedValueOnce({
      localAvailable: true,
      engine: "whisper-cli",
      modelConfigured: true,
    });
    invoke.mockResolvedValueOnce({
      text: "hello local",
      engine: "local_whisper",
      durationMs: 18,
    });
    const c = tauriClient();
    const status = await c.voiceStatus();
    expect(status).toEqual({
      localAvailable: true,
      engine: "whisper-cli",
      modelConfigured: true,
    });
    const result = await c.transcribeAudio("UklGRg==", "en-US");
    expect(result).toEqual({
      text: "hello local",
      engine: "local_whisper",
      durationMs: 18,
    });
    expect(invoke).toHaveBeenNthCalledWith(1, "voice_status", {});
    expect(invoke).toHaveBeenNthCalledWith(2, "transcribe_audio", {
      wavBase64: "UklGRg==",
      language: "en-US",
    });

    invoke.mockRejectedValueOnce({ code: "audio_too_large", message: "too big" });
    await expect(c.transcribeAudio("AAAA")).rejects.toEqual(
      new CoreError("audio_too_large", "too big"),
    );
  });
});
