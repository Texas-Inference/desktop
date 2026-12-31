import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Approval, ChatMeta, CoreEvent, Escalation, ProjectMeta } from "../src/core/types.gen";
import type { Timeline } from "../src/core/timeline";

const invoke = vi.fn();
let eventListener: ((msg: { payload: CoreEvent }) => void) | null = null;

vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((_event: string, cb: (msg: { payload: CoreEvent }) => void) => {
    eventListener = cb;
    return Promise.resolve(() => {
      if (eventListener === cb) eventListener = null;
    });
  }),
}));

const { tauriClient, replayHistory } = await import("../src/core/tauriClient");
const { CoreError } = await import("../src/core/client");
const { fixtureClient } = await import("../src/core/fixtureClient");
const { applyEvent, applyUserPrompt } = await import("../src/core/dispatch");
const { ApprovalCard, INPUT_LOCK_MS } = await import("../src/components/ApprovalCard");
const { ChatHeader } = await import("../src/components/ChatHeader");
const { Composer } = await import("../src/components/Composer");
const { EscalationCard } = await import("../src/components/EscalationCard");
const { FilePreview, revealLabel } = await import("../src/components/FilePreview");
const { TerminalPanel } = await import("../src/components/TerminalPanel");
const { CommandActionsContext } = await import("../src/components/commandActions");
const { Main } = await import("../src/screens/Main");
const { useApprovals } = await import("../src/stores/approvals");
const { useChats } = await import("../src/stores/chats");
const { useEvents } = await import("../src/stores/events");
const { useProjects } = await import("../src/stores/projects");
const { flushRestore, restoreView, RESTORE_KEY } = await import("../src/stores/restore");
const { useTerminals } = await import("../src/stores/terminals");
const { useUi } = await import("../src/stores/ui");
const { escalationAnswerText } = await import("../src/lib/escalation");

function makeProject(overrides: Partial<ProjectMeta> & { id: string; name: string }): ProjectMeta {
  return {
    root: `/projects/${overrides.id}`,
    missing: false,
    ...overrides,
  };
}

function makeChat(
  overrides: Partial<ChatMeta> & { id: string; projectId: string; title: string },
): ChatMeta {
  return {
    created: "2026-12-01T10:00:00Z",
    updated: "2026-12-01T10:00:00Z",
    running: false,
    pendingApprovals: 0,
    imported: false,
    ...overrides,
  };
}

function twoProjectTimeline(): Timeline {
  const projA = makeProject({ id: "proj_a", name: "Alpha", root: "/projects/alpha" });
  const projB = makeProject({ id: "proj_b", name: "Beta", root: "/projects/beta" });
  const chatA = makeChat({ id: "chat_a", projectId: "proj_a", title: "Alpha Chat" });
  const chatB = makeChat({ id: "chat_b", projectId: "proj_b", title: "Beta Chat" });
  return {
    description: "AB-301 two-project isolation fixture",
    projects: [projA, projB],
    chats: [chatA, chatB],
    activeChatId: "chat_a",
    trees: {
      proj_a: ["README.md", "photo.png", "archive.bin"],
      proj_b: ["notes.md"],
    },
    files: {
      proj_a: {
        "README.md": "# Alpha",
        "photo.png": "",
        "archive.bin": "binary",
      },
      proj_b: {
        "notes.md": "# Beta",
      },
    },
    snapshots: {},
    steps: [],
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

beforeEach(() => {
  invoke.mockReset();
  eventListener = null;
});

afterEach(() => {
  vi.useRealTimers();
});

describe("AB-301 #1: Live Tauri sent prompts & escalation answers + Composer draft preservation", () => {
  it("tauriClient.sendPrompt uses strict, rejects on refusal without mutating events, and appends user message on success", async () => {
    const client = tauriClient();
    const unsub = client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
    await Promise.resolve();

    invoke.mockRejectedValueOnce({ code: "turn_running", message: "A turn is already running." });
    await expect(client.sendPrompt("chat_1", "Hello live")).rejects.toEqual(
      new CoreError("turn_running", "A turn is already running."),
    );
    expect(useEvents.getState().logs["chat_1"]).toBeUndefined();

    invoke.mockResolvedValueOnce(null);
    await client.sendPrompt("chat_1", "Hello live");
    expect(invoke).toHaveBeenLastCalledWith("send_prompt", {
      chatId: "chat_1",
      text: "Hello live",
    });
    const items = useEvents.getState().logs["chat_1"]?.items ?? [];
    expect(items.filter((i) => i.kind === "user")).toHaveLength(1);
    expect(items[0]).toMatchObject({ kind: "user", text: "Hello live" });

    unsub();

    // Verify restart replay produces exactly one user entry (no duplicate)
    const replayed: string[] = [];
    await replayHistory(
      "chat_1",
      { event: () => {}, userPrompt: (_id, text) => replayed.push(text) },
      async () => ({
        chatId: "chat_1",
        entries: [{ kind: "user", text: "Hello live" }],
        unreadable: 0,
      }),
    );
    expect(replayed).toEqual(["Hello live"]);
  });

  it("tauriClient.answerEscalation uses strict and appends the formatted escalation answer on success", async () => {
    const escalation: Escalation = {
      id: "esc_1",
      title: "Raise bundle budget?",
      failed: "Build exceeded 200 kB.",
      evidence: { lines: ["Over by 12 kB"] },
      tried: ["Tree-shook icons"],
      recommendation: "Raise the budget to 240 kB.",
      agent: { sessionId: "sess_1", role: "Build Engineer" },
      options: [
        { id: "opt_approve", kind: "approve", label: "Approve recommendation" },
        { id: "opt_reply", kind: "reply", label: "Reply" },
        { id: "opt_stop", kind: "stop", label: "Stop" },
      ],
    };

    const client = tauriClient();
    const unsub = client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
    await Promise.resolve();

    eventListener?.({
      payload: { type: "escalation_requested", chatId: "chat_1", escalation },
    });

    invoke.mockRejectedValueOnce({ code: "reply_empty", message: "Write a reply first." });
    await expect(client.answerEscalation("chat_1", "esc_1", "reply", "")).rejects.toEqual(
      new CoreError("reply_empty", "Write a reply first."),
    );
    expect(useEvents.getState().logs["chat_1"]).toBeUndefined();

    invoke.mockResolvedValueOnce(null);
    await client.answerEscalation("chat_1", "esc_1", "approve");
    expect(invoke).toHaveBeenLastCalledWith("answer_escalation", {
      chatId: "chat_1",
      escalationId: "esc_1",
      kind: "approve",
      text: null,
    });
    const items = useEvents.getState().logs["chat_1"]?.items ?? [];
    expect(items.filter((i) => i.kind === "user")).toHaveLength(1);
    expect(items[0]).toMatchObject({
      kind: "user",
      text: escalationAnswerText(escalation, "approve"),
    });

    unsub();
  });

  it("Composer keeps draft while onSend is pending, clears on resolve, and preserves draft + shows error on reject", async () => {
    const d1 = deferred<undefined>();
    const onSend = vi.fn(() => d1.promise.then(() => undefined));
    render(<Composer chatId="chat_a" running={false} onSend={onSend} onStop={() => {}} />);

    const box = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "Keep this draft" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    // While pending: draft is NOT cleared yet and Send is disabled
    expect(box.value).toBe("Keep this draft");
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();

    // On reject: draft stays intact and error is surfaced cleanly
    await act(async () => {
      d1.reject(new CoreError("turn_running", "A turn is already running."));
      await Promise.resolve();
    });
    expect(box.value).toBe("Keep this draft");
    expect(screen.getByRole("alert")).toHaveTextContent("A turn is already running.");

    // Retry and resolve: draft clears and error clears
    const d2 = deferred<undefined>();
    onSend.mockReturnValueOnce(d2.promise.then(() => undefined));
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(box.value).toBe("Keep this draft");

    await act(async () => {
      d2.resolve(undefined);
      await Promise.resolve();
    });
    expect(box.value).toBe("");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("AB-301 #3: Chat rename persistence & cross-chat blur leak", () => {
  it("tauriClient.renameChat calls rename_chat via strict", async () => {
    invoke.mockResolvedValueOnce(null);
    await tauriClient().renameChat("chat_a", "Renamed title");
    expect(invoke).toHaveBeenCalledWith("rename_chat", {
      chatId: "chat_a",
      title: "Renamed title",
    });

    invoke.mockRejectedValueOnce({ code: "chat_unknown", message: "No such chat." });
    await expect(tauriClient().renameChat("missing", "X")).rejects.toEqual(
      new CoreError("chat_unknown", "No such chat."),
    );
  });

  it("Main persists chat rename through client.renameChat and never leaks blur edits across chats", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const renameSpy = vi.spyOn(client, "renameChat");
    render(<Main client={client} />);

    const titleBtn = await screen.findByTitle("Rename chat");
    expect(titleBtn).toHaveTextContent("Alpha Chat");
    fireEvent.click(titleBtn);
    const input = screen.getByRole("textbox", { name: "Chat title" });
    fireEvent.change(input, { target: { value: "Alpha Persisted" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => {
      expect(renameSpy).toHaveBeenCalledWith("chat_a", "Alpha Persisted");
      expect(useChats.getState().chats["chat_a"]?.title).toBe("Alpha Persisted");
    });

    // Now start editing chat_a, switch selected chat to chat_b, and ensure chat_b is never renamed
    fireEvent.click(screen.getByTitle("Rename chat"));
    const editInput = screen.getByRole("textbox", { name: "Chat title" });
    fireEvent.change(editInput, { target: { value: "Unsaved Alpha Draft" } });

    renameSpy.mockClear();
    fireEvent.click(screen.getByRole("button", { name: /Beta Chat/ }));
    expect(useChats.getState().chats["chat_b"]?.title).toBe("Beta Chat");
    expect(screen.queryByRole("textbox", { name: "Chat title" })).toBeNull();
    expect(screen.getByTitle("Rename chat")).toHaveTextContent("Beta Chat");
  });

  it("ChatHeader ignores blur if chat prop switched before blur fires", () => {
    const onRename = vi.fn();
    const chatA = makeChat({ id: "chat_a", projectId: "proj_a", title: "Alpha" });
    const chatB = makeChat({ id: "chat_b", projectId: "proj_b", title: "Beta" });

    const { rerender } = render(
      <ChatHeader
        chat={chatA}
        projectName="Alpha"
        running={false}
        panelOpen
        onRename={onRename}
        onCompact={() => {}}
        onTogglePanel={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Alpha" }));
    const input = screen.getByRole("textbox", { name: "Chat title" });
    fireEvent.change(input, { target: { value: "Leaked Title" } });

    rerender(
      <ChatHeader
        chat={chatB}
        projectName="Beta"
        running={false}
        panelOpen
        onRename={onRename}
        onCompact={() => {}}
        onTogglePanel={() => {}}
      />,
    );

    // Input should not still be editing chatA's draft on chatB
    expect(screen.queryByRole("textbox", { name: "Chat title" })).toBeNull();
    expect(onRename).not.toHaveBeenCalled();
  });
});

describe("AB-301 #4: Cross-project leaks in Composer, Skills, and TerminalPanel", () => {
  it("Composer persists per-chat drafts and never leaks Project A's draft into Project B", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    render(<Main client={client} />);

    const box = (await screen.findByRole("textbox", { name: "Message" })) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "Secret draft for Alpha" } });
    expect(box.value).toBe("Secret draft for Alpha");

    // Switch to Project B's chat
    fireEvent.click(screen.getByRole("button", { name: /Beta Chat/ }));
    expect(box.value).toBe("");

    fireEvent.change(box, { target: { value: "Draft for Beta" } });
    expect(box.value).toBe("Draft for Beta");

    // Switch back to Project A's chat: Alpha's draft is preserved
    fireEvent.click(screen.getByRole("button", { name: /Alpha Chat/ }));
    expect(box.value).toBe("Secret draft for Alpha");
  });

  it("useSkills clears previous project's skills immediately when switching projects", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const betaSkills = deferred<Array<{ name: string; source: string }>>();
    vi.spyOn(client, "listSkills").mockImplementation((projectId) => {
      if (projectId === "proj_a") {
        return Promise.resolve([{ name: "alpha-only-skill", source: "project .claude/skills" }]);
      }
      return betaSkills.promise;
    });

    render(<Main client={client} />);
    const box = (await screen.findByRole("textbox", { name: "Message" })) as HTMLTextAreaElement;

    // Wait for Project A skills to load and open / menu
    await waitFor(() => {
      fireEvent.change(box, { target: { value: "/alpha", selectionStart: 6 } });
      expect(screen.getByRole("option", { name: /alpha-only-skill/ })).toBeInTheDocument();
    });

    // Switch to Project B while proj_b listSkills is still pending
    fireEvent.click(screen.getByRole("button", { name: /Beta Chat/ }));
    fireEvent.change(box, { target: { value: "/alpha", selectionStart: 6 } });
    expect(screen.queryByRole("option", { name: /alpha-only-skill/ })).toBeNull();

    // Resolve Project B skills
    await act(async () => {
      betaSkills.resolve([{ name: "beta-only-skill", source: "project .claude/skills" }]);
      await Promise.resolve();
    });
    fireEvent.change(box, { target: { value: "/beta", selectionStart: 5 } });
    expect(await screen.findByRole("option", { name: /beta-only-skill/ })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: /alpha-only-skill/ })).toBeNull();
  });

  it("TerminalPanel computes current terminal per project before lastRun and never sends Project A output into Project B", () => {
    const onSend = vi.fn();
    const store = useTerminals.getState();
    store.addTab({
      id: "term_a",
      projectId: "proj_a",
      cwd: "/projects/alpha",
      title: "alpha",
      exited: false,
    });
    store.append("term_a", "ALPHA_SECRET_OUTPUT\n");

    store.addTab({
      id: "term_b",
      projectId: "proj_b",
      cwd: "/projects/beta",
      title: "beta",
      exited: false,
    });
    store.append("term_b", "BETA_EXPECTED_OUTPUT\n");

    // Global active is still term_a (simulating user was active in Project A's terminal)
    store.setActive("term_a");
    expect(useTerminals.getState().active).toBe("term_a");

    render(
      <TerminalPanel client={null} projectId="proj_b" root="/projects/beta" onSend={onSend} />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Send to agent/ }));
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend).toHaveBeenCalledWith("BETA_EXPECTED_OUTPUT", "/projects/beta");
  });
});

describe("AB-301 #8: Executive Desk ApprovalCard uses the item's own project root", () => {
  const shellApproval: Approval = {
    id: "appr_beta",
    toolCallId: "tc_beta",
    sessionId: "sess_beta",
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

  it("Executive Desk passes each approval's own project root instead of the selected chat's root", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    render(<Main client={client} />);
    await screen.findByTitle("Rename chat");

    // Alpha (proj_a) is selected, Beta (proj_b) has a pending approval with no workingDir
    act(() => {
      useApprovals.getState().request("chat_b", shellApproval);
      useUi.getState().setView("desk");
    });

    const card = await screen.findByRole("alertdialog", { name: "Approval needed" });
    const exact = within(card).getByLabelText("Exact command");
    expect(exact.textContent).toBe("cd /projects/beta && pnpm test");
  });

  it("ApprovalCard respects explicit root={null} over CommandActionsContext root", () => {
    render(
      <CommandActionsContext.Provider value={{ root: "/projects/alpha", busy: false }}>
        <ApprovalCard
          approval={shellApproval}
          position={1}
          queueLength={1}
          root={null}
          onAnswer={() => {}}
        />
      </CommandActionsContext.Provider>,
    );
    expect(screen.getByText(/Working folder unknown/)).toBeInTheDocument();
    expect(screen.getByLabelText("Exact command").textContent).toBe("pnpm test");
  });
});

describe("AB-301 #9: Egress 'Always allow' native confirm cancel keeps card and disables buttons while awaiting", () => {
  it("tauriClient.answerEgress uses strict and throws CoreError('cancelled', ...) on decline", async () => {
    invoke.mockRejectedValueOnce({ code: "cancelled", message: "Cancelled." });
    await expect(tauriClient().answerEgress("eg_1", "always")).rejects.toEqual(
      new CoreError("cancelled", "Cancelled."),
    );
  });

  it("disables egress buttons while awaiting and keeps card open when native confirm is cancelled", async () => {
    vi.useFakeTimers();
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const pendingAlways = deferred<undefined>();
    const answerSpy = vi
      .spyOn(client, "answerEgress")
      .mockReturnValueOnce(pendingAlways.promise.then(() => undefined))
      .mockResolvedValueOnce(undefined);

    render(<Main client={client} />);
    await act(async () => {
      await Promise.resolve();
    });

    act(() => {
      useApprovals.getState().addEgress({
        requestId: "eg_cancel_1",
        chatId: "chat_a",
        host: "registry.npmjs.org",
        port: 443,
        command: "npm ci",
      });
    });

    const card = screen.getByRole("region", { name: "Network access requested" });
    act(() => {
      vi.advanceTimersByTime(INPUT_LOCK_MS);
    });

    const alwaysBtn = within(card).getByRole("button", {
      name: "Always allow this host in this project",
    });
    const onceBtn = within(card).getByRole("button", { name: "Allow once" });
    fireEvent.click(alwaysBtn);

    // While awaiting native confirm: all egress buttons are disabled and request is NOT dropped
    expect(answerSpy).toHaveBeenCalledWith("eg_cancel_1", "always");
    expect(alwaysBtn).toBeDisabled();
    expect(onceBtn).toBeDisabled();
    expect(useApprovals.getState().egress).toHaveLength(1);

    // User cancels the native confirm dialog
    await act(async () => {
      pendingAlways.reject(new CoreError("cancelled", "Cancelled."));
      await Promise.resolve();
    });

    // Card remains visible and buttons re-enable
    expect(useApprovals.getState().egress).toHaveLength(1);
    expect(screen.getByRole("region", { name: "Network access requested" })).toBeInTheDocument();
    expect(onceBtn).not.toBeDisabled();

    // Now user picks Allow once -> resolves and drops the egress card
    await act(async () => {
      fireEvent.click(onceBtn);
      await Promise.resolve();
    });
    expect(answerSpy).toHaveBeenCalledWith("eg_cancel_1", "once");
    expect(useApprovals.getState().egress).toHaveLength(0);
  });
});

describe("AB-301 #10: Wire 4 dead buttons (Locate, Open with default app, Open in Obsidian, Reveal in Finder/Explorer)", () => {
  it("tauriClient wraps locate_project, open_with_default_app, open_in_obsidian, and reveal_in_os via strict", async () => {
    const client = tauriClient();
    const located = makeProject({ id: "proj_m", name: "Moved", root: "/new/path", missing: false });

    invoke.mockResolvedValueOnce(located);
    expect(await client.locateProject("proj_m", "/new/path")).toEqual(located);
    expect(invoke).toHaveBeenLastCalledWith("locate_project", {
      projectId: "proj_m",
      folder: "/new/path",
    });

    invoke.mockResolvedValueOnce(null);
    await client.openWithDefaultApp("proj_m", "doc.pdf");
    expect(invoke).toHaveBeenLastCalledWith("open_with_default_app", {
      projectId: "proj_m",
      path: "doc.pdf",
    });

    invoke.mockResolvedValueOnce(null);
    await client.openInObsidian("proj_m", "note.md");
    expect(invoke).toHaveBeenLastCalledWith("open_in_obsidian", {
      projectId: "proj_m",
      path: "note.md",
    });

    invoke.mockResolvedValueOnce(null);
    await client.revealInOs("proj_m", "note.md");
    expect(invoke).toHaveBeenLastCalledWith("reveal_in_os", {
      projectId: "proj_m",
      path: "note.md",
    });

    invoke.mockRejectedValueOnce({ code: "open", message: "Obsidian is not installed." });
    await expect(client.openInObsidian("proj_m", "note.md")).rejects.toEqual(
      new CoreError("open", "Obsidian is not installed."),
    );
  });

  it("wires Locate button in ProjectList via Main, updates store on success, and displays error on failure", async () => {
    const tl = twoProjectTimeline();
    const firstProject = tl.projects[0];
    if (firstProject) tl.projects[0] = { ...firstProject, missing: true };
    const client = fixtureClient(tl, { speed: 0 });
    vi.spyOn(client, "pickFolder").mockResolvedValue("/relocated/alpha");
    const locateSpy = vi
      .spyOn(client, "locateProject")
      .mockRejectedValueOnce(new CoreError("project_refused", "Folder is not valid."))
      .mockResolvedValueOnce(
        makeProject({ id: "proj_a", name: "Alpha", root: "/relocated/alpha", missing: false }),
      );
    const treeSpy = vi.spyOn(client, "listTree").mockResolvedValue(["relocated.md"]);
    const chatsSpy = vi
      .spyOn(client, "listChats")
      .mockResolvedValue([
        makeChat({ id: "chat_relocated", projectId: "proj_a", title: "Recovered Chat" }),
      ]);

    render(<Main client={client} />);
    const locateBtn = await screen.findByRole("button", { name: "Locate" });

    // First attempt fails -> error shown
    fireEvent.click(locateBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("Folder is not valid.");

    // Second attempt succeeds -> project updated, tree & chats loaded
    fireEvent.click(locateBtn);
    await waitFor(() => {
      expect(locateSpy).toHaveBeenCalledWith("proj_a", "/relocated/alpha");
      expect(useProjects.getState().projects.find((p) => p.id === "proj_a")).toMatchObject({
        root: "/relocated/alpha",
        missing: false,
      });
      expect(treeSpy).toHaveBeenCalledWith("proj_a");
      expect(chatsSpy).toHaveBeenCalledWith("proj_a");
      expect(useProjects.getState().trees["proj_a"]).toEqual(["relocated.md"]);
      expect(useChats.getState().chats["chat_relocated"]?.title).toBe("Recovered Chat");
    });
  });

  it("wires Open with default app, Open in Obsidian, and Reveal in Finder/Explorer in FilePreview with error display", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const obsidianSpy = vi
      .spyOn(client, "openInObsidian")
      .mockRejectedValueOnce(new CoreError("open", "Obsidian not found."));
    const revealSpy = vi.spyOn(client, "revealInOs");
    const defaultAppSpy = vi
      .spyOn(client, "openWithDefaultApp")
      .mockRejectedValueOnce(new CoreError("open", "Unsupported file type."));

    const { rerender } = render(
      <FilePreview
        client={client}
        projectId="proj_a"
        path="photo.png"
        showDiff={false}
        onShowDiff={() => {}}
        onClose={() => {}}
      />,
    );

    const openDefaultBtn = await screen.findByRole("button", { name: "Open with default app" });
    fireEvent.click(openDefaultBtn);
    expect(defaultAppSpy).toHaveBeenCalledWith("proj_a", "photo.png");
    expect(await screen.findByRole("alert")).toHaveTextContent("Unsupported file type.");

    fireEvent.click(screen.getByRole("button", { name: "Open in Obsidian" }));
    expect(obsidianSpy).toHaveBeenCalledWith("proj_a", "photo.png");
    expect(await screen.findByRole("alert")).toHaveTextContent("Obsidian not found.");

    fireEvent.click(screen.getByRole("button", { name: revealLabel() }));
    expect(revealSpy).toHaveBeenCalledWith("proj_a", "photo.png");

    // Non-text non-image file also wires Open with default app
    defaultAppSpy.mockResolvedValueOnce(undefined);
    rerender(
      <FilePreview
        client={client}
        projectId="proj_a"
        path="archive.bin"
        showDiff={false}
        onShowDiff={() => {}}
        onClose={() => {}}
      />,
    );
    const binBtn = await screen.findByRole("button", { name: "Open with default app" });
    fireEvent.click(binBtn);
    expect(defaultAppSpy).toHaveBeenCalledWith("proj_a", "archive.bin");
  });
});

describe("AB-301 #11: onAddProject avoids stale closure, loads tree and chats, and surfaces errors", () => {
  it("reads latest projects from store, loads tree & chats, and displays errors on failure", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const pickDeferred = deferred<string | null>();
    vi.spyOn(client, "pickFolder")
      .mockReturnValueOnce(pickDeferred.promise)
      .mockResolvedValueOnce("/forbidden");

    const projNew = makeProject({ id: "proj_new", name: "Gamma", root: "/projects/gamma" });
    const openSpy = vi
      .spyOn(client, "openProject")
      .mockResolvedValueOnce(projNew)
      .mockRejectedValueOnce(new CoreError("project_refused", "Cannot open system folder."));
    const treeSpy = vi.spyOn(client, "listTree").mockResolvedValue(["src/index.ts"]);
    const chatsSpy = vi
      .spyOn(client, "listChats")
      .mockResolvedValue([
        makeChat({ id: "chat_gamma_1", projectId: "proj_new", title: "Gamma Imported" }),
      ]);

    render(<Main client={client} />);
    const addBtn = await screen.findByRole("button", { name: "Add project" });
    fireEvent.click(addBtn);

    // Concurrently mutate useProjects while folder picker is open
    const concurrent = makeProject({
      id: "proj_concurrent",
      name: "Concurrent",
      root: "/projects/concurrent",
    });
    act(() => {
      const current = useProjects.getState().projects;
      useProjects.getState().setProjects([...current, concurrent]);
    });

    await act(async () => {
      pickDeferred.resolve("/projects/gamma");
      await Promise.resolve();
    });

    await waitFor(() => {
      const ids = useProjects.getState().projects.map((p) => p.id);
      expect(ids).toContain("proj_concurrent");
      expect(ids).toContain("proj_new");
      expect(treeSpy).toHaveBeenCalledWith("proj_new");
      expect(chatsSpy).toHaveBeenCalledWith("proj_new");
      expect(useProjects.getState().trees["proj_new"]).toEqual(["src/index.ts"]);
      expect(useChats.getState().chats["chat_gamma_1"]?.title).toBe("Gamma Imported");
    });

    // Second click fails -> surfaces error cleanly
    fireEvent.click(addBtn);
    await waitFor(() => {
      expect(openSpy).toHaveBeenCalledWith("/forbidden");
      expect(screen.getByRole("alert")).toHaveTextContent("Cannot open system folder.");
    });
  });
});

describe("AB-301 Audit Round 2 fixes", () => {
  it("[HIGH #1] onAddProject & onLocateProject load chat history and guard against concurrent folder pickers", async () => {
    const tl = twoProjectTimeline();
    const first = tl.projects[0];
    const second = tl.projects[1];
    if (first) tl.projects[0] = { ...first, missing: true };
    if (second) tl.projects[1] = { ...second, missing: true };
    const client = fixtureClient(tl, { speed: 0 });
    const pick1 = deferred<string | null>();
    const pickSpy = vi.spyOn(client, "pickFolder").mockReturnValueOnce(pick1.promise);
    const projNew = makeProject({ id: "proj_gamma", name: "Gamma", root: "/projects/gamma" });
    vi.spyOn(client, "openProject").mockResolvedValueOnce(projNew);
    vi.spyOn(client, "listTree").mockResolvedValue([]);
    vi.spyOn(client, "listChats").mockResolvedValue([
      makeChat({ id: "chat_gamma_hist", projectId: "proj_gamma", title: "Gamma History" }),
    ]);
    const loadChatSpy = vi.spyOn(client, "loadChat");

    render(<Main client={client} />);
    const addBtn = await screen.findByRole("button", { name: "Add project" });

    // Double-click Add project while picker is in flight -> only one pickFolder call
    fireEvent.click(addBtn);
    fireEvent.click(addBtn);
    expect(pickSpy).toHaveBeenCalledTimes(1);
    expect(addBtn).toBeDisabled();

    await act(async () => {
      pick1.resolve("/projects/gamma");
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Gamma History/ })).toBeInTheDocument();
      expect(addBtn).not.toBeDisabled();
    });
    // Must NOT eagerly fan out loadChat for unopened chats on addProject.
    expect(loadChatSpy).not.toHaveBeenCalledWith("chat_gamma_hist");
    // Opening the restored chat triggers lazy loadChat on demand.
    fireEvent.click(screen.getByRole("button", { name: /Gamma History/ }));
    await waitFor(() => {
      expect(loadChatSpy).toHaveBeenCalledWith("chat_gamma_hist");
    });

    // Double-clicking Locate across two missing projects opens only one folder picker at a time
    const pick2 = deferred<string | null>();
    pickSpy.mockReturnValueOnce(pick2.promise);
    vi.spyOn(client, "locateProject").mockResolvedValueOnce(
      makeProject({ id: "proj_a", name: "Alpha", root: "/located/alpha", missing: false }),
    );
    vi.spyOn(client, "listChats").mockResolvedValueOnce([
      makeChat({ id: "chat_alpha_hist", projectId: "proj_a", title: "Alpha History" }),
    ]);
    const locateBtns = screen.getAllByRole("button", { name: "Locate" });
    expect(locateBtns).toHaveLength(2);
    const [firstLocate, secondLocate] = locateBtns;
    if (!firstLocate || !secondLocate) throw new Error("expected two Locate buttons");
    fireEvent.click(firstLocate);
    fireEvent.click(secondLocate);
    expect(pickSpy).toHaveBeenCalledTimes(2);
    expect(firstLocate).toBeDisabled();
    expect(secondLocate).toBeDisabled();

    await act(async () => {
      pick2.resolve("/located/alpha");
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Alpha History/ })).toBeInTheDocument();
    });
    // Must NOT eagerly fan out loadChat for unopened chats on locateProject.
    expect(loadChatSpy).not.toHaveBeenCalledWith("chat_alpha_hist");
    fireEvent.click(screen.getByRole("button", { name: /Alpha History/ }));
    await waitFor(() => {
      expect(loadChatSpy).toHaveBeenCalledWith("chat_alpha_hist");
    });
  });

  it("[HIGH #2] tauriClient prevents StrictMode double-replay and sendPrompt vs replayHistory double-insert", async () => {
    const chatLoad = deferred<{
      chatId: string;
      entries: Array<{ kind: "user"; text: string }>;
      unreadable: number;
    }>();

    invoke.mockImplementation((cmd: string, args: Record<string, unknown>) => {
      if (cmd === "list_projects") {
        return Promise.resolve([makeProject({ id: "proj_1", name: "One" })]);
      }
      if (cmd === "list_chats") {
        return Promise.resolve([makeChat({ id: "chat_1", projectId: "proj_1", title: "One" })]);
      }
      if (cmd === "load_chat" && args.chatId === "chat_1") {
        return chatLoad.promise;
      }
      if (cmd === "send_prompt") {
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });

    const client = tauriClient();
    await client.initialState();

    // StrictMode mount 1 -> lazy loadChat -> unmount before load_chat resolves -> mount 2
    const unsub1 = client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
    void client.loadChat("chat_1");
    await Promise.resolve();
    await Promise.resolve();
    unsub1();

    const unsub2 = client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
    await Promise.resolve();
    await Promise.resolve();

    // User sends a prompt during the startup window before load_chat resolves
    await client.sendPrompt("chat_1", "Live startup prompt");
    expect(
      useEvents.getState().logs["chat_1"]?.items.filter((i) => i.kind === "user"),
    ).toHaveLength(1);

    // load_chat resolves containing both older history AND the newly stored startup prompt
    await act(async () => {
      chatLoad.resolve({
        chatId: "chat_1",
        entries: [
          { kind: "user", text: "Older history prompt" },
          { kind: "user", text: "Live startup prompt" },
        ],
        unreadable: 0,
      });
      await Promise.resolve();
      await Promise.resolve();
    });

    const userTexts = (useEvents.getState().logs["chat_1"]?.items ?? [])
      .filter((i) => i.kind === "user")
      .map((i) => (i.kind === "user" ? i.text : ""));
    expect(userTexts.filter((t) => t === "Live startup prompt")).toHaveLength(1);
    expect(userTexts.filter((t) => t === "Older history prompt")).toHaveLength(1);

    // Explicit loadChat or a third subscribe never replays chat_1 again
    await client.loadChat("chat_1");
    unsub2();
    const unsub3 = client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
    await Promise.resolve();
    await Promise.resolve();
    const afterResub = (useEvents.getState().logs["chat_1"]?.items ?? []).filter(
      (i) => i.kind === "user",
    );
    expect(afterResub).toHaveLength(2);
    unsub3();
  });

  it("[HIGH #3] EscalationCard disables buttons while awaiting and surfaces answerEscalation errors", async () => {
    vi.useFakeTimers();
    const escalation: Escalation = {
      id: "esc_err",
      title: "Budget decision",
      failed: "Exceeded cap",
      evidence: { lines: ["Over budget"] },
      tried: ["Attempt 1"],
      recommendation: "Raise cap",
      agent: { sessionId: "sess_1", role: "Build Engineer" },
      options: [
        { id: "opt_a", kind: "approve", label: "Approve recommendation" },
        { id: "opt_r", kind: "reply", label: "Reply" },
        { id: "opt_s", kind: "stop", label: "Stop" },
      ],
    };
    const pending = deferred<undefined>();
    const onAnswer = vi.fn(() => pending.promise.then(() => undefined));

    render(<EscalationCard escalation={escalation} onAnswer={onAnswer} />);
    act(() => {
      vi.advanceTimersByTime(INPUT_LOCK_MS);
    });

    const approveBtn = screen.getByRole("button", { name: "Approve recommendation" });
    const stopBtn = screen.getByRole("button", { name: "Stop" });
    fireEvent.click(approveBtn);
    fireEvent.click(approveBtn);
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(approveBtn).toBeDisabled();
    expect(stopBtn).toBeDisabled();

    await act(async () => {
      pending.reject(new CoreError("escalation_unknown", "This decision is no longer open."));
      await Promise.resolve();
    });

    expect(screen.getByRole("alert")).toHaveTextContent("This decision is no longer open.");
    expect(approveBtn).not.toBeDisabled();
  });

  it("[MEDIUM #5] Composer locks textarea while sending and does not wipe an edited draft on resolve", async () => {
    const d = deferred<undefined>();
    const onSend = vi.fn(() => d.promise.then(() => undefined));
    render(<Composer chatId="chat_lock" running={false} onSend={onSend} onStop={() => {}} />);

    const box = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "Original prompt" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    // Textarea is disabled while sending
    expect(box).toBeDisabled();

    // Even if draft store changes externally while sending, resolving does not wipe the newer draft
    act(() => {
      useUi.getState().setDraft("chat_lock", "Newer edited draft");
    });

    await act(async () => {
      d.resolve(undefined);
      await Promise.resolve();
    });
    expect(useUi.getState().drafts["chat_lock"]).toBe("Newer edited draft");
    expect(box).not.toBeDisabled();
  });

  it("[MEDIUM #6] Main onRename ignores stale responses, does not resurrect deleted chats, and surfaces errors", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    const r1 = deferred<undefined>();
    const r2 = deferred<undefined>();
    vi.spyOn(client, "renameChat")
      .mockReturnValueOnce(r1.promise.then(() => undefined))
      .mockReturnValueOnce(r2.promise.then(() => undefined))
      .mockRejectedValueOnce(new CoreError("rename_failed", "Could not rename chat."));

    render(<Main client={client} />);

    // Start rename #1 ("First Name")
    fireEvent.click(await screen.findByTitle("Rename chat"));
    fireEvent.change(screen.getByRole("textbox", { name: "Chat title" }), {
      target: { value: "First Name" },
    });
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Chat title" }), { key: "Enter" });

    // Start rename #2 ("Second Name") before #1 resolves
    fireEvent.click(screen.getByTitle("Rename chat"));
    fireEvent.change(screen.getByRole("textbox", { name: "Chat title" }), {
      target: { value: "Second Name" },
    });
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Chat title" }), { key: "Enter" });

    // #2 resolves first, then stale #1 resolves -> title stays "Second Name"
    await act(async () => {
      r2.resolve(undefined);
      await Promise.resolve();
      r1.resolve(undefined);
      await Promise.resolve();
    });
    expect(useChats.getState().chats["chat_a"]?.title).toBe("Second Name");

    // Third rename rejects -> surfaces error cleanly in UI
    fireEvent.click(screen.getByTitle("Rename chat"));
    fireEvent.change(screen.getByRole("textbox", { name: "Chat title" }), {
      target: { value: "Will Fail" },
    });
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Chat title" }), { key: "Enter" });
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not rename chat.");

    // Deleted chat is never resurrected when an in-flight rename resolves
    const rDelete = deferred<undefined>();
    vi.spyOn(client, "renameChat").mockReturnValueOnce(rDelete.promise.then(() => undefined));
    fireEvent.click(screen.getByTitle("Rename chat"));
    fireEvent.change(screen.getByRole("textbox", { name: "Chat title" }), {
      target: { value: "Ghost Title" },
    });
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Chat title" }), { key: "Enter" });

    act(() => {
      const rest = Object.values(useChats.getState().chats).filter((c) => c.id !== "chat_a");
      useChats.getState().setChats(rest);
    });
    await act(async () => {
      rDelete.resolve(undefined);
      await Promise.resolve();
    });
    expect(useChats.getState().chats["chat_a"]).toBeUndefined();
  });

  it("[MEDIUM #7] restore.ts does not write to localStorage on draft keystrokes", () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const off = restoreView(["chat_a"]);
    setItem.mockClear();

    useUi.getState().setDraft("chat_a", "H");
    useUi.getState().setDraft("chat_a", "He");
    useUi.getState().setDraft("chat_a", "Hel");
    flushRestore();
    expect(setItem).not.toHaveBeenCalled();

    // Persisted field change DOES save (debounced, flushed on demand/unload)
    useUi.getState().setTab("changes");
    flushRestore();
    expect(setItem).toHaveBeenCalledWith(RESTORE_KEY, expect.any(String));

    off();
    setItem.mockRestore();
  });

  it("[MEDIUM #8] TerminalPanel disables Send to agent while busy and surfaces send errors", async () => {
    const store = useTerminals.getState();
    store.addTab({
      id: "term_busy",
      projectId: "proj_a",
      cwd: "/projects/alpha",
      title: "alpha",
      exited: false,
    });
    store.append("term_busy", "error output\n");

    const onSend = vi
      .fn()
      .mockRejectedValueOnce(new CoreError("turn_running", "A turn is already running."));

    const { rerender } = render(
      <TerminalPanel
        client={null}
        projectId="proj_a"
        root="/projects/alpha"
        busy
        onSend={onSend}
      />,
    );

    const sendBtn = screen.getByRole("button", { name: /Send to agent/ });
    expect(sendBtn).toBeDisabled();
    fireEvent.click(sendBtn);
    expect(onSend).not.toHaveBeenCalled();

    // When not busy, clicking calls onSend and surfaces rejection cleanly
    rerender(
      <TerminalPanel
        client={null}
        projectId="proj_a"
        root="/projects/alpha"
        busy={false}
        onSend={onSend}
      />,
    );
    expect(sendBtn).not.toBeDisabled();
    fireEvent.click(sendBtn);
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("alert")).toHaveTextContent("A turn is already running.");
  });

  it("[LOW #9] FilePreview guards against concurrent OS launches and shows Open with default app on non-text files with null content", async () => {
    const client = fixtureClient(twoProjectTimeline(), { speed: 0 });
    vi.spyOn(client, "readFile").mockResolvedValue(null);
    vi.spyOn(client, "fileDiff").mockResolvedValue(null);
    const pendingOpen = deferred<undefined>();
    const defaultAppSpy = vi
      .spyOn(client, "openWithDefaultApp")
      .mockReturnValueOnce(pendingOpen.promise.then(() => undefined));

    render(
      <FilePreview
        client={client}
        projectId="proj_a"
        path="report.pdf"
        showDiff={false}
        onShowDiff={() => {}}
        onClose={() => {}}
      />,
    );

    // Even when readFile returned null, a non-text file still offers Open with default app
    const openBtn = await screen.findByRole("button", { name: "Open with default app" });
    fireEvent.click(openBtn);
    fireEvent.click(openBtn);
    expect(defaultAppSpy).toHaveBeenCalledTimes(1);
    expect(openBtn).toBeDisabled();

    await act(async () => {
      pendingOpen.resolve(undefined);
      await Promise.resolve();
    });
    expect(openBtn).not.toBeDisabled();
  });
});
