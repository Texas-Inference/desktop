import { ArrowRight, MessageSquareDashed, OctagonAlert, ShieldAlert } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { AppShell } from "../components/AppShell";
import { ApprovalCard } from "../components/ApprovalCard";
import { ChatHeader } from "../components/ChatHeader";
import { Composer } from "../components/Composer";
import { MessageList } from "../components/MessageList";
import { CodeLayout } from "../components/CodeLayout";
import { CommandActionsContext, type CommandActions } from "../components/commandActions";
import { EscalationCard } from "../components/EscalationCard";
import { openTerminalTab, TerminalPanel } from "../components/TerminalPanel";
import { GraphView } from "../components/GraphView";
import { RightPanel } from "../components/RightPanel";
import { Sidebar } from "../components/Sidebar";
import { ExecutiveDesk } from "../components/ExecutiveDesk";
import { BoardOpsPanel } from "../components/BoardOpsPanel";
import { EvalLabPanel } from "../components/EvalLabPanel";
import { Banners, useOfflineBanner } from "../components/Banners";
import {
  EgressModal,
  EgressPrompt as EgressCard,
  submitEgressAnswer,
} from "../components/EgressPrompt";
import { RunningProcesses } from "../components/RunningProcesses";
import { PlanCreditsBadge } from "../components/PlanCreditsBadge";
import { SettingsModal, type SettingsSection } from "../components/SettingsModal";
import type { CoreClient, InitialState, SkillInfo } from "../core/client";
import { applyEvent, applyUserPrompt } from "../core/dispatch";
import type { ApprovalOption, ChatMeta } from "../core/types.gen";
import { useSmokeReady } from "../hooks/useSmokeReady";
import { autoModeOf } from "../lib/autoMode";
import { relativeTo } from "../lib/commands";
import { useNativeContextMenuGuard } from "../lib/contextMenu";
import { terminalMessage } from "../lib/terminalMessage";
import { useTerminals } from "../stores/terminals";
import { jumpToApproval, revealInChat } from "../lib/jump";
import { useApprovals } from "../stores/approvals";
import { isChatWorking, isEmptyDraftChat, useChats } from "../stores/chats";
import { EMPTY_LOG, useEvents } from "../stores/events";
import { useProjects } from "../stores/projects";
import { pruneAllChats, pruneAllProjects } from "../stores/prune";
import { useReports } from "../stores/reports";
import { useAccountPlan } from "../stores/accountPlan";
import { modeOf, useUi } from "../stores/ui";
import { restoreView } from "../stores/restore";

/** True when more than one chat runs: egress requests then show as a modal (spec 10.2). */
function useManyRunning(): boolean {
  return useChats((s) => Object.values(s.running).filter(Boolean).length > 1);
}

const NO_SKILLS: SkillInfo[] = [];

/** The project's skills for the `/` menu, fetched when the project changes. */
function useSkills(client: CoreClient | null, projectId: string | undefined): SkillInfo[] {
  const [state, setState] = useState<{ projectId: string; list: SkillInfo[] } | null>(null);
  useEffect(() => {
    if (!client || !projectId) return;
    let live = true;
    client
      .listSkills(projectId)
      .then((list) => {
        if (live) setState({ projectId, list });
      })
      .catch(() => {
        if (live) setState({ projectId, list: [] });
      });
    return () => {
      live = false;
    };
  }, [client, projectId]);
  if (!client || !projectId || state?.projectId !== projectId) return NO_SKILLS;
  return state.list;
}

const NO_FILES: string[] = [];

/** On the Work mode graph, a waiting approval shows as one line that opens the full card. */
function ApprovalBar({
  summary,
  count,
  onReview,
  decide = false,
}: {
  summary: string;
  count: number;
  onReview(): void;
  /** An escalation: red-orange "Needs a decision". */
  decide?: boolean;
}) {
  return (
    <div
      role="status"
      aria-label={decide ? "Decision waiting" : "Approval waiting"}
      className={`flex items-center gap-3 rounded-xl border px-3.5 py-2.5 ${decide ? "border-decide-line bg-decide-soft" : "border-amber-line bg-amber-soft"}`}
    >
      {decide ? (
        <OctagonAlert size={15} className="shrink-0 text-decide" />
      ) : (
        <ShieldAlert size={15} className="shrink-0 text-amber" />
      )}
      <div className="flex min-w-0 flex-1 items-baseline text-[12.5px]">
        <span className={`shrink-0 font-medium ${decide ? "text-decide" : "text-ink"}`}>
          {decide
            ? "Needs a decision"
            : count === 1
              ? "Approval needed"
              : `${count} approvals needed`}
        </span>
        <code className="ml-2 truncate font-mono text-[11.5px] text-ink-2">{summary}</code>
      </div>
      <button
        type="button"
        onClick={onReview}
        className={`inline-flex shrink-0 items-center gap-1 rounded-md px-2.5 py-1 text-[12px] font-medium hover:opacity-90 ${decide ? "bg-decide text-white dark:text-[#2a0f06]" : "bg-ink text-canvas"}`}
      >
        {decide ? "Decide" : "Review"}
        <ArrowRight size={12} />
      </button>
    </div>
  );
}

/** Command cards get the project root for the `cd` prefix, and the failed-command actions. */
function CommandActionsProvider({
  client,
  chatId,
  children,
}: {
  client: CoreClient | null;
  chatId: string | null;
  children: ReactNode;
}) {
  const projectId = useChats((s) => (chatId ? s.chats[chatId]?.projectId : undefined));
  const root = useProjects((s) => s.projects.find((p) => p.id === projectId)?.root ?? null);
  const busy = useChats((s) => isChatWorking(s, chatId));
  const value = useMemo<CommandActions>(
    () => ({
      root,
      busy,
      rerun: (_tool, full) => {
        if (chatId) {
          void client
            ?.sendPrompt(chatId, `Run the failed command again and tell me the result: \`${full}\``)
            .catch(() => {});
        }
      },
      // Open in Terminal opens an in-app terminal tab at that folder (round 3).
      openTerminal: (dir) => {
        if (projectId && root && relativeTo(root, dir) !== null) {
          void openTerminalTab(client, projectId, dir);
        }
      },
      openExternal: (dir) => {
        const rel = root ? relativeTo(root, dir) : null;
        if (projectId && rel !== null) void client?.openTerminal(projectId, rel);
      },
    }),
    [client, chatId, projectId, root, busy],
  );
  return <CommandActionsContext.Provider value={value}>{children}</CommandActionsContext.Provider>;
}

/** Deduplicates the initial auto-created draft chat per client across StrictMode remounts. */
const bootAutoChat = new WeakMap<CoreClient, Promise<ChatMeta | null>>();

/** Loads the initial state (reusing Root's fetch when provided), then starts the event feed. */
function useBoot(client: CoreClient | null, initialState?: InitialState | null) {
  useEffect(() => {
    if (!client) return;
    let cancelled = false;
    let off: (() => void) | null = null;
    let offRestore: (() => void) | null = null;
    void (async () => {
      const state = initialState ?? (await client.initialState());
      if (cancelled) return;
      const projectIds = state.projects.map((p) => p.id);
      const chatIds = state.chats.map((c) => c.id);
      useProjects.getState().setProjects(state.projects);
      useChats.getState().setChats(state.chats);
      pruneAllProjects(projectIds);
      pruneAllChats(chatIds);
      if (state.activeChatId && !useChats.getState().selectedChatId) {
        useChats.getState().select(state.activeChatId);
      }
      // Reopening the app brings back the open chat, the view, and the panels.
      offRestore = restoreView(chatIds);
      // Subscribe before appStatus so live harness_status events are never missed or overwritten.
      let sawLiveHarness = false;
      off = client.subscribe({
        event: (ev) => {
          if (ev.type === "harness_status") sawLiveHarness = true;
          applyEvent(ev);
        },
        userPrompt: applyUserPrompt,
      });
      // Seed harness status from appStatus (upgrading null or "starting" unless a live event arrived).
      void client
        .appStatus()
        .then((status) => {
          if (cancelled || sawLiveHarness) return;
          const current = useChats.getState().harness;
          if (current === null || current.state === "starting") {
            useChats.getState().setHarness(status.harness, "");
          }
        })
        .catch(() => {});
      // Auto-open the most recent chat or create one ready-to-type draft chat on launch.
      if (!useChats.getState().selectedChatId) {
        if (state.chats.length > 0) {
          const newest = [...state.chats].sort((a, b) => b.updated.localeCompare(a.updated))[0];
          if (newest) useChats.getState().select(newest.id);
        } else if (state.projects.length > 0) {
          const targetProject = state.projects.find((p) => !p.missing) ?? state.projects[0];
          if (targetProject) {
            let pending = bootAutoChat.get(client);
            if (!pending) {
              pending = client.createChat(targetProject.id).catch(() => {
                bootAutoChat.delete(client);
                return null;
              });
              bootAutoChat.set(client, pending);
            }
            const created = await pending;
            if (cancelled) return;
            if (created) {
              useChats.getState().upsert(created);
              if (!useChats.getState().selectedChatId) {
                useChats.getState().select(created.id);
              }
            }
          }
        }
      }
      void client
        .listReports()
        .then((reports) => {
          if (!cancelled) useReports.getState().setReports(reports);
        })
        .catch(() => {});
    })();
    return () => {
      cancelled = true;
      off?.();
      offRestore?.();
    };
  }, [client, initialState]);
}

function ChatView({
  client,
  mode = "work",
  focusSignal = 0,
  onBannerAction,
  onOpenPlanSettings,
}: {
  client: CoreClient | null;
  mode?: "work" | "code";
  focusSignal?: number;
  onBannerAction?(run: "settings" | "diagnostics" | "compact"): void;
  onOpenPlanSettings?(): void;
}) {
  const accountPlan = useAccountPlan((s) => s.snapshot);
  const manyRunning = useManyRunning();
  const chatId = useChats((s) => s.selectedChatId);
  const chat = useChats((s) => (chatId ? s.chats[chatId] : undefined));
  const usage = useChats((s) => (chatId ? s.usage[chatId] : undefined));
  const running = useChats((s) => isChatWorking(s, chatId));
  const upsert = useChats((s) => s.upsert);
  const project = useProjects((s) => s.projects.find((p) => p.id === chat?.projectId));
  const log = useEvents((s) => (chatId ? s.logs[chatId] : undefined)) ?? EMPTY_LOG;
  const queue = useApprovals((s) => (chatId ? s.queues[chatId] : undefined));
  const settled = useApprovals((s) => s.settled);
  const panelOpen = useUi((s) => s.panelOpen);
  const openPanel = useUi((s) => s.openPanel);
  const closePanel = useUi((s) => s.closePanel);
  const chatPane = useUi((s) => s.chatPane);
  const setChatPane = useUi((s) => s.setChatPane);
  const focused = useUi((s) => s.focusedApproval);
  const allEgress = useApprovals((s) => s.egress);
  const allEscalations = useApprovals((s) => s.escalations);
  const dropEgress = useApprovals((s) => s.dropEgress);
  // With several chats running, egress requests show as a modal instead (spec 10.2).
  const egress = useMemo(
    () => (manyRunning ? [] : allEgress.filter((e) => e.chatId === chatId)),
    [allEgress, chatId, manyRunning],
  );
  const escalations = useMemo(
    () => allEscalations.filter((e) => e.chatId === chatId),
    [allEscalations, chatId],
  );
  const setProjectDefault = useProjects((s) => s.setAutoModeDefault);
  const terminalOpen = useTerminals((s) => s.open);
  const terminalMax = useTerminals((s) => s.maximized);
  const terminalTabs = useTerminals((s) => s.tabs);
  const hasTerminal = terminalTabs.some((t) => t.projectId === chat?.projectId);
  // Code mode starts with one terminal in the project folder.
  const started = useRef<Record<string, boolean>>({});
  useEffect(() => {
    const pid = chat?.projectId;
    const root = project?.root;
    if (mode !== "code" || !pid || !root || started.current[pid] || hasTerminal) return;
    started.current[pid] = true;
    void openTerminalTab(client, pid, root);
  }, [mode, chat?.projectId, project?.root, hasTerminal, client]);
  const showTerminal = terminalOpen && hasTerminal;
  const hideChat = showTerminal && terminalMax;

  const waitingSessions = useMemo(() => new Set((queue ?? []).map((a) => a.sessionId)), [queue]);
  // A jump from the roster or the graph shows that approval, otherwise the oldest one.
  const focusedIndex = queue && focused ? queue.findIndex((a) => a.id === focused) : -1;
  const index = focusedIndex >= 0 ? focusedIndex : 0;
  const current = queue?.[index];
  // The jump target ("approval-card"): a focused egress request, else the approval card, else the first egress request.
  const focusedEgress = egress.find((e) => e.requestId === focused);
  // Work mode's graph, and Code mode's narrow chat, show escalations and network
  // requests as one line each. Code mode opens the full card the user picked.
  const workGraph = mode === "work" && chatPane === "graph";
  // With the terminal open the chat is short too, so pinned requests fold to one line each.
  const asBar = (id: string) => workGraph || ((mode === "code" || showTerminal) && focused !== id);
  const egressTarget =
    focusedEgress?.requestId ?? (current ? null : (egress[0]?.requestId ?? null));
  const onAnswer = useCallback(
    (option: ApprovalOption) => {
      if (chatId && current && client) return client.answerApproval(chatId, current.id, option.id);
    },
    [client, chatId, current],
  );
  const openLink = useCallback((url: string) => void client?.openLink(url), [client]);
  const skills = useSkills(client, chat?.projectId);
  const files = useProjects((s) => (chat ? s.trees[chat.projectId] : undefined)) ?? NO_FILES;
  const renameSeqRef = useRef<Record<string, number>>({});
  const [renameError, setRenameError] = useState<{ chatId: string; message: string } | null>(null);

  if (!chatId || !chat) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-3 text-ink-3">
        <MessageSquareDashed size={28} strokeWidth={1.5} />
        <p className="text-[13px]">No chat selected</p>
      </div>
    );
  }

  return (
    <>
      <ChatHeader
        key={chat.id}
        chat={chat}
        projectName={project?.name ?? ""}
        usage={usage}
        running={running}
        panelOpen={panelOpen}
        renameError={renameError?.chatId === chat.id ? renameError.message : null}
        onRename={(title) => {
          const target = chat;
          if (!client) {
            upsert({ ...target, title });
            return;
          }
          const seq = (renameSeqRef.current[target.id] ?? 0) + 1;
          renameSeqRef.current[target.id] = seq;
          setRenameError((cur) => (cur?.chatId === target.id ? null : cur));
          void client
            .renameChat(target.id, title)
            .then(() => {
              if (renameSeqRef.current[target.id] !== seq) return;
              const latest = useChats.getState().chats[target.id];
              if (!latest) return;
              useChats.getState().upsert({ ...latest, title });
            })
            .catch((err: unknown) => {
              if (renameSeqRef.current[target.id] !== seq) return;
              setRenameError({
                chatId: target.id,
                message: err instanceof Error ? err.message : String(err),
              });
            });
        }}
        onCompact={() => client?.compactChat(chatId)}
        onTogglePanel={() => (panelOpen ? closePanel(chatId) : openPanel())}
        pane={mode === "work" ? chatPane : undefined}
        onPane={mode === "work" ? setChatPane : undefined}
        showPanelToggle={mode === "work"}
        autoMode={autoModeOf(chat, project)}
        processes={
          <RunningProcesses
            key={chatId}
            chatId={chatId}
            onStop={(pid) => client?.stopProcess(chatId, pid)}
          />
        }
        planSummary={<PlanCreditsBadge snapshot={accountPlan} onClick={onOpenPlanSettings} />}
        terminalOpen={showTerminal}
        onToggleTerminal={() => {
          const t = useTerminals.getState();
          if (showTerminal) t.setOpen(false);
          else if (hasTerminal) t.setOpen(true);
          else if (project) void openTerminalTab(client, project.id, project.root);
        }}
      />
      <Banners
        onAction={(run) => onBannerAction?.(run)}
        onSpendPause={(resume) => void client?.answerSpendPause(resume)}
      />
      {hideChat ? null : mode === "work" && chatPane === "graph" ? (
        <GraphView key={chatId} chatId={chatId} />
      ) : (
        <MessageList
          log={log}
          settled={settled}
          waitingSessions={waitingSessions}
          onOpenLink={openLink}
          chatId={chatId}
        />
      )}
      {!hideChat && (
        <div
          className={`shrink-0 ${showTerminal ? "pb-3" : "pb-5"} ${mode === "code" ? "px-5" : "px-6"}`}
        >
          <div
            className={`mx-auto flex flex-col gap-3 ${mode === "code" ? "max-w-[820px]" : "max-w-[760px]"}`}
          >
            {escalations
              .filter((x) => asBar(x.escalation.id))
              .map((x) => (
                <ApprovalBar
                  key={x.escalation.id}
                  decide
                  summary={x.escalation.title}
                  count={1}
                  onReview={() => {
                    useUi.getState().focusApproval(x.escalation.id);
                    revealInChat({ kind: "escalation", id: x.escalation.id });
                  }}
                />
              ))}
            {current && queue && mode === "work" && chatPane === "graph" && (
              <ApprovalBar
                summary={current.summary}
                count={queue.length}
                onReview={() => jumpToApproval(current.id)}
              />
            )}
            {egress
              .filter((e) => asBar(e.requestId) && !(workGraph && current))
              .map((e) => (
                <ApprovalBar
                  key={e.requestId}
                  summary={`Network access to ${e.host}`}
                  count={1}
                  onReview={() => jumpToApproval(e.requestId)}
                />
              ))}
            {escalations
              .filter((x) => !asBar(x.escalation.id))
              .map((x) => (
                <EscalationCard
                  key={x.escalation.id}
                  compact
                  escalation={x.escalation}
                  root={project?.root ?? null}
                  onAnswer={(kind, text) =>
                    client?.answerEscalation(chatId, x.escalation.id, kind, text)
                  }
                />
              ))}
            {egress
              .filter((e) => !asBar(e.requestId))
              .map((e) => (
                <div
                  key={e.requestId}
                  id={e.requestId === egressTarget ? "approval-card" : undefined}
                  className="rounded-xl"
                >
                  <EgressCard
                    {...e}
                    cwd={
                      (e.toolCallId ? log.tools[e.toolCallId]?.call.workingDir : undefined) ??
                      project?.root
                    }
                    onAnswer={(a) => submitEgressAnswer(client, e.requestId, a, dropEgress)}
                  />
                </div>
              ))}
            {current && queue && !(mode === "work" && chatPane === "graph") && (
              <div id={focusedEgress ? undefined : "approval-card"} className="rounded-xl">
                <ApprovalCard
                  approval={current}
                  position={index + 1}
                  queueLength={queue.length}
                  onAnswer={onAnswer}
                />
              </div>
            )}
            <Composer
              chatId={chatId}
              projectId={chat.projectId}
              client={client}
              running={running}
              focusSignal={focusSignal}
              onSend={(text) => {
                if (!client) return;
                return client.sendPrompt(chatId, text).catch((err: unknown) => {
                  useChats.getState().setRunning(chatId, false, "interrupted");
                  throw err;
                });
              }}
              onStop={() => void client?.cancelTurn(chatId)}
              autoMode={autoModeOf(chat, project)}
              onAutoMode={(on) => {
                void client?.setAutoMode(chatId, on);
                // The core remembers the last choice as the project's default for new chats.
                setProjectDefault(chat.projectId, on);
              }}
              minRows={mode === "code" ? 4 : 2}
              maxRows={12}
              skills={skills}
              files={files}
            />
          </div>
        </div>
      )}
      {showTerminal && (
        <TerminalPanel
          client={client}
          projectId={chat.projectId}
          root={project?.root ?? null}
          busy={running}
          onSend={(text, cwd) => client?.sendPrompt(chatId, terminalMessage(text, cwd))}
        />
      )}
    </>
  );
}

/** Several chats running: the oldest egress request as a small modal. */
function EgressModalHost({ client }: { client: CoreClient | null }) {
  const many = useManyRunning();
  const all = useApprovals((s) => s.egress);
  const dropEgress = useApprovals((s) => s.dropEgress);
  const chats = useChats((s) => s.chats);
  const projects = useProjects((s) => s.projects);
  const logs = useEvents((s) => s.logs);
  const [hidden, setHidden] = useState<Record<string, boolean>>({});
  const visible = all.filter((e) => !hidden[e.requestId]);
  const e = visible[0];
  if (!many || !e) return null;
  const root = projects.find((p) => p.id === chats[e.chatId]?.projectId)?.root;
  return (
    <EgressModal
      {...e}
      count={visible.length}
      chatTitle={chats[e.chatId]?.title}
      cwd={
        (e.toolCallId ? logs[e.chatId]?.tools[e.toolCallId]?.call.workingDir : undefined) ?? root
      }
      onClose={() => setHidden((h) => ({ ...h, [e.requestId]: true }))}
      onAnswer={(a) => submitEgressAnswer(client, e.requestId, a, dropEgress)}
    />
  );
}

export function Main({
  client = null,
  initialState = null,
}: {
  client?: CoreClient | null;
  initialState?: InitialState | null;
}) {
  useNativeContextMenuGuard();
  useSmokeReady();
  useBoot(client, initialState);
  useOfflineBanner();
  const [settings, setSettings] = useState<SettingsSection | null>(null);
  const [projectError, setProjectError] = useState<string | null>(null);
  const [addingProject, setAddingProject] = useState(false);
  const [defaultProjectsFolder, setDefaultProjectsFolder] = useState("");
  const [attestationEpoch, setAttestationEpoch] = useState(0);
  const [accountEpoch, setAccountEpoch] = useState(0);
  const endpointFingerprintRef = useRef<string | null>(null);
  const [composerFocusSeq, setComposerFocusSeq] = useState(0);
  const addingProjectRef = useRef(false);
  const creatingChatRef = useRef(false);
  const deletingChatsRef = useRef<Set<string>>(new Set());
  const focusComposer = useCallback(() => setComposerFocusSeq((n) => n + 1), []);

  useEffect(() => {
    if (!client) return;
    let live = true;
    void client
      .appStatus()
      .then((status) => {
        if (!live) return;
        if (status.projectsFolder) setDefaultProjectsFolder(status.projectsFolder);
        const fp = `${status.localEndpoint?.trim() || "cloud"}|${status.apiKeySet ? "1" : "0"}`;
        if (endpointFingerprintRef.current === null) {
          endpointFingerprintRef.current = fp;
        } else if (endpointFingerprintRef.current !== fp) {
          endpointFingerprintRef.current = fp;
          setAttestationEpoch((n) => n + 1);
        }
        if (status.apiKeySet && !status.localEndpoint) {
          void useAccountPlan.getState().refresh(client);
        } else {
          useAccountPlan.getState().clear();
        }
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [client, accountEpoch]);
  const panelOpen = useUi((s) => s.panelOpen);
  const chatId = useChats((s) => s.selectedChatId);
  const projectId = useChats((s) => (chatId ? s.chats[chatId]?.projectId : undefined)) ?? null;
  const select = useChats((s) => s.select);
  const selectPath = useUi((s) => s.selectPath);
  const focusApproval = useUi((s) => s.focusApproval);
  const selectAgent = useUi((s) => s.selectAgent);
  const view = useUi((s) => s.view);
  const setView = useUi((s) => s.setView);
  const mode = useUi((s) => modeOf(s.modes, projectId));
  const loadingTrees = useRef<Set<string>>(new Set());

  const ensureTree = useCallback(
    (pid: string) => {
      if (!client || !pid) return;
      if (useProjects.getState().trees[pid] !== undefined || loadingTrees.current.has(pid)) return;
      loadingTrees.current.add(pid);
      void client
        .listTree(pid)
        .then((paths) => {
          useProjects.getState().setTree(pid, paths);
        })
        .catch(() => {})
        .finally(() => {
          loadingTrees.current.delete(pid);
        });
    },
    [client],
  );

  // Lazy-load the active project's tree when selected.
  useEffect(() => {
    if (projectId) ensureTree(projectId);
  }, [projectId, ensureTree]);

  // Lazy-load the selected chat's history on demand.
  useEffect(() => {
    if (client && chatId) void client.loadChat?.(chatId).catch(() => {});
  }, [client, chatId]);

  const openChat = (id: string) => {
    select(id);
    selectPath(null);
    focusApproval(null);
    selectAgent(null);
    setView("chat");
  };

  const projects = useProjects((s) => s.projects);
  const onVerifyAttestation = useMemo(() => {
    const verify = client?.verifyAttestation;
    return verify ? () => verify.call(client) : undefined;
  }, [client]);
  const onBannerAction = (run: "settings" | "diagnostics" | "compact") => {
    if (run === "settings") setSettings("account");
    else if (run === "diagnostics") void client?.exportDiagnostics().catch(() => {});
    else if (chatId) void client?.compactChat(chatId).catch(() => {});
  };
  const sidebar = (
    <Sidebar
      onSelectChat={openChat}
      onRenameChat={async (targetChatId, title) => {
        const latest = useChats.getState().chats[targetChatId];
        if (!latest) return;
        if (!client) {
          useChats.getState().upsert({ ...latest, title });
          return;
        }
        try {
          await client.renameChat(targetChatId, title);
          const cur = useChats.getState().chats[targetChatId];
          if (cur) useChats.getState().upsert({ ...cur, title });
        } catch {
          // Keep existing title if core refuses rename.
        }
      }}
      onToggleArchiveChat={async (targetChatId, archived) => {
        const existing = useChats.getState().chats[targetChatId];
        useUi.getState().setChatArchived(targetChatId, archived);
        if (!archived || useChats.getState().selectedChatId !== targetChatId) return;
        const archivedMap = useUi.getState().archivedChats;
        const remaining = Object.values(useChats.getState().chats).filter(
          (c) => c.id !== targetChatId && !archivedMap[c.id],
        );
        const sameProject = remaining
          .filter((c) => c.projectId === existing?.projectId)
          .sort((a, b) => b.updated.localeCompare(a.updated));
        const allSorted = [...remaining].sort((a, b) => b.updated.localeCompare(a.updated));
        const next = sameProject[0] ?? allSorted[0];
        if (next) {
          openChat(next.id);
        } else if (client && !creatingChatRef.current) {
          const allProjects = useProjects.getState().projects;
          const fallbackProject =
            allProjects.find((p) => p.id === existing?.projectId && !p.missing) ??
            allProjects.find((p) => !p.missing) ??
            allProjects[0];
          if (fallbackProject) {
            creatingChatRef.current = true;
            try {
              const fresh = await client.createChat(fallbackProject.id);
              useChats.getState().upsert(fresh);
              openChat(fresh.id);
              focusComposer();
            } catch {
              // Leave state intact if core fails.
            } finally {
              creatingChatRef.current = false;
            }
          }
        }
      }}
      onDeleteChat={async (targetChatId) => {
        if (!client || deletingChatsRef.current.has(targetChatId)) return;
        const existing = useChats.getState().chats[targetChatId];
        if (!existing) return;
        deletingChatsRef.current.add(targetChatId);
        try {
          await client.deleteChat(targetChatId);
          const currentChats = useChats.getState().chats;
          const wasSelected = useChats.getState().selectedChatId === targetChatId;
          const remaining = Object.values(currentChats).filter((c) => c.id !== targetChatId);
          pruneAllChats(remaining.map((c) => c.id));
          if (wasSelected || !useChats.getState().selectedChatId) {
            const sameProject = remaining
              .filter((c) => c.projectId === existing.projectId)
              .sort((a, b) => b.updated.localeCompare(a.updated));
            const allSorted = [...remaining].sort((a, b) => b.updated.localeCompare(a.updated));
            const next = sameProject[0] ?? allSorted[0];
            if (next) {
              openChat(next.id);
            } else {
              const allProjects = useProjects.getState().projects;
              const fallbackProject =
                allProjects.find((p) => p.id === existing.projectId && !p.missing) ??
                allProjects.find((p) => !p.missing) ??
                allProjects[0];
              if (fallbackProject && !creatingChatRef.current) {
                creatingChatRef.current = true;
                try {
                  const fresh = await client.createChat(fallbackProject.id);
                  useChats.getState().upsert(fresh);
                  openChat(fresh.id);
                  focusComposer();
                } finally {
                  creatingChatRef.current = false;
                }
              }
            }
          }
        } catch {
          // Keep current state intact if the core refuses deletion.
        } finally {
          deletingChatsRef.current.delete(targetChatId);
        }
      }}
      onExpandProject={ensureTree}
      onOpenDesk={() => setView("desk")}
      deskActive={view === "desk"}
      onOpenBoard={() => setView("board")}
      boardActive={view === "board"}
      onOpenEvalLab={() => setView("eval-lab")}
      evalLabActive={view === "eval-lab"}
      onOpenSettings={() => setSettings("agent")}
      onVerifyAttestation={onVerifyAttestation}
      attestationEndpointKey={`${accountEpoch}:${attestationEpoch}`}
      addingProject={addingProject}
      projectError={projectError}
      onNewChat={() => {
        const chatState = useChats.getState();
        const activeId = chatState.selectedChatId;
        const activeChat = activeId ? chatState.chats[activeId] : undefined;
        if (activeId && activeChat) {
          const activeRunning = isChatWorking(chatState, activeId);
          const activeEmpty = isEmptyDraftChat(
            activeChat,
            useEvents.getState().logs[activeId],
            activeRunning,
          );
          if (activeEmpty) {
            setView("chat");
            focusComposer();
            return;
          }
        }
        const target = projectId ?? projects[0]?.id;
        if (!target || !client || creatingChatRef.current) return;
        creatingChatRef.current = true;
        void client
          .createChat(target)
          .then((chat) => {
            useChats.getState().upsert(chat);
            openChat(chat.id);
            focusComposer();
          })
          .catch(() => {})
          .finally(() => {
            creatingChatRef.current = false;
          });
      }}
      onAddProject={() => {
        if (!client || addingProjectRef.current) return;
        addingProjectRef.current = true;
        setAddingProject(true);
        setProjectError(null);
        void client
          .pickFolder()
          .then((folder) => (folder ? client.openProject(folder) : null))
          .then(async (project) => {
            if (!project) return;
            const current = useProjects.getState().projects;
            useProjects
              .getState()
              .setProjects([...current.filter((p) => p.id !== project.id), project]);
            const [paths, projectChats] = await Promise.all([
              client.listTree(project.id),
              client.listChats(project.id),
            ]);
            useProjects.getState().setTree(project.id, paths);
            for (const c of projectChats) useChats.getState().upsert(c);
            if (!useChats.getState().selectedChatId) {
              if (projectChats.length > 0) {
                const newest = [...projectChats].sort((a, b) =>
                  b.updated.localeCompare(a.updated),
                )[0];
                if (newest) openChat(newest.id);
              } else {
                const fresh = await client.createChat(project.id);
                useChats.getState().upsert(fresh);
                openChat(fresh.id);
                focusComposer();
              }
            }
          })
          .catch((err: unknown) => {
            const code =
              err && typeof err === "object" && "code" in err
                ? String((err as { code: unknown }).code)
                : null;
            if (code === "cancelled") return;
            setProjectError(err instanceof Error ? err.message : String(err));
          })
          .finally(() => {
            addingProjectRef.current = false;
            setAddingProject(false);
          });
      }}
      defaultProjectsFolder={defaultProjectsFolder}
      onPickParentFolder={client ? () => client.pickFolder() : undefined}
      onCreateProject={
        client
          ? async (parentFolder, name) => {
              setProjectError(null);
              try {
                const project = await client.createProject(parentFolder, name);
                const current = useProjects.getState().projects;
                useProjects
                  .getState()
                  .setProjects([...current.filter((p) => p.id !== project.id), project]);
                const [paths, projectChats] = await Promise.all([
                  client.listTree(project.id),
                  client.listChats(project.id),
                ]);
                useProjects.getState().setTree(project.id, paths);
                for (const c of projectChats) useChats.getState().upsert(c);
                if (projectChats.length > 0) {
                  const newest = [...projectChats].sort((a, b) =>
                    b.updated.localeCompare(a.updated),
                  )[0];
                  if (newest) openChat(newest.id);
                } else {
                  const fresh = await client.createChat(project.id);
                  useChats.getState().upsert(fresh);
                  openChat(fresh.id);
                  focusComposer();
                }
              } catch (err: unknown) {
                setProjectError(err instanceof Error ? err.message : String(err));
                throw err;
              }
            }
          : undefined
      }
      onLocateProject={async (targetProjectId) => {
        if (!client) return;
        const folder = await client.pickFolder();
        if (!folder) return;
        const updated = await client.locateProject(targetProjectId, folder);
        const current = useProjects.getState().projects;
        useProjects.getState().setProjects(current.map((p) => (p.id === updated.id ? updated : p)));
        const [paths, projectChats] = await Promise.all([
          client.listTree(updated.id),
          client.listChats(updated.id),
        ]);
        useProjects.getState().setTree(updated.id, paths);
        for (const c of projectChats) useChats.getState().upsert(c);
      }}
    />
  );
  const overlays = (
    <>
      <EgressModalHost client={client} />
      {settings && client && (
        <SettingsModal
          client={client}
          initial={settings}
          onClose={() => setSettings(null)}
          onAccountChanged={() => setAccountEpoch((n) => n + 1)}
          onRunBatchTask={async (task) => {
            const target = projectId ?? projects[0]?.id;
            if (!target) return;
            setSettings(null);
            try {
              const created = await client.createChat(target);
              useChats.getState().upsert(created);
              openChat(created.id);
              await client.sendPrompt(created.id, task.prompt);
            } catch {
              // Keep UI stable if core refuses chat creation or send.
            }
          }}
        />
      )}
    </>
  );

  if (mode === "code" && view === "chat") {
    return (
      <CommandActionsProvider client={client} chatId={chatId}>
        <CodeLayout
          client={client}
          sidebar={sidebar}
          chat={
            <ChatView
              client={client}
              mode="code"
              focusSignal={composerFocusSeq}
              onBannerAction={onBannerAction}
              onOpenPlanSettings={() => setSettings("plan")}
            />
          }
          chatId={chatId}
          projectId={projectId}
        />
        {overlays}
      </CommandActionsProvider>
    );
  }

  return (
    <CommandActionsProvider client={client} chatId={chatId}>
      <AppShell
        sidebar={sidebar}
        chat={
          view === "desk" ? (
            <>
              <Banners
                onAction={onBannerAction}
                onSpendPause={(resume) => void client?.answerSpendPause(resume)}
              />
              <ExecutiveDesk client={client} onOpenChat={openChat} />
            </>
          ) : view === "board" ? (
            <>
              <Banners
                onAction={onBannerAction}
                onSpendPause={(resume) => void client?.answerSpendPause(resume)}
              />
              <BoardOpsPanel client={client} />
            </>
          ) : view === "eval-lab" ? (
            <>
              <Banners
                onAction={onBannerAction}
                onSpendPause={(resume) => void client?.answerSpendPause(resume)}
              />
              <EvalLabPanel client={client} />
            </>
          ) : (
            <ChatView
              client={client}
              focusSignal={composerFocusSeq}
              onBannerAction={onBannerAction}
              onOpenPlanSettings={() => setSettings("plan")}
            />
          )
        }
        rightPanel={
          panelOpen && view === "chat" ? (
            <RightPanel client={client} projectId={projectId} chatId={chatId} />
          ) : null
        }
      />
      {overlays}
    </CommandActionsProvider>
  );
}
