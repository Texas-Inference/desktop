import type {
  Approval,
  DecidedBy,
  Escalation,
  StopReason,
  ToolCategory,
  ToolStatus,
} from "../core/types.gen";
import { lookupSettled, type EgressRequest, type Settled } from "../stores/approvals";
import type { Usage } from "../stores/chats";
import type { ChatLog, ToolState } from "../stores/events";
import { LEAD, roleOfArgs, type AgentRole } from "./roles";
import { firstLine, instructionsBody, toolLabel, type ToolLabel } from "./tools";

/** Five plain states (docs/research/agent-orchestrator-ui.md, pattern 1). */
export type AgentStatus = "working" | "waiting" | "idle" | "done" | "failed";

/** One step in an agent's own timeline. Consecutive reads collapse into one step. */
export interface AgentStep {
  /** The first tool call id of the step. */
  id: string;
  ids: string[];
  category: ToolCategory;
  label: ToolLabel;
  status: ToolStatus;
  /** A pending approval waits on a call in this step. */
  waiting: boolean;
  startedAt: number;
  endedAt: number | null;
  /** For a `delegate` step: the subagent it started. */
  agentId?: string;
  /** Event order of the step's first call, for return edges. */
  seq: number;
  /** The tool of the step's first call. */
  tool: string;
}

export type ApprovalState = "pending" | "allowed" | "denied";

/** An approval asked by one of the agent's own calls. */
export interface AgentApproval {
  toolCallId: string;
  /** Set while pending, for the jump to the card. */
  approvalId: string | null;
  summary: string;
  state: ApprovalState;
  by: DecidedBy | null;
}

/** One agent in a chat: the main agent or a subagent at any depth. */
export interface AgentInfo {
  /** `main`, or the id of the `delegate` call that started the subagent. */
  id: string;
  parentId: string | null;
  sessionId: string | null;
  name: string;
  /** 0 for the main agent, 1 for its subagents, 2 for theirs. */
  depth: number;
  /** "Lead" for the main agent, else the `Role:` line of the instructions or "Subagent". */
  role: AgentRole;
  /** A pending escalation about this agent's work (spec 9.4). */
  escalationId: string | null;
  /** Event order at which a subagent finished, for return edges. */
  endSeq: number | null;
  status: AgentStatus;
  /** Clock time the agent entered its status. */
  since: number | null;
  /** What the agent is doing, in plain words. */
  action: ToolLabel;
  /** The call in progress, or the last call. */
  current: ToolLabel | null;
  startedAt: number | null;
  endedAt: number | null;
  toolCount: number;
  /** Paths the agent's own file tools changed, in first-change order. */
  files: string[];
  steps: AgentStep[];
  approvals: AgentApproval[];
  /** The approval the agent waits on, if any. */
  pendingApprovalId: string | null;
  /** Context tokens, where the events carry them (the main agent only). */
  tokens: Usage | null;
  /** First line of the subagent's final result. */
  result: string | null;
  /** Direct subagents. */
  childIds: string[];
}

export interface AgentContext {
  chatId?: string | null;
  pending: Approval[];
  /** Pending egress requests. One that names its shell call holds that call's agent. */
  egress?: Array<EgressRequest & { at?: number }>;
  /** Pending escalations. */
  escalations?: Escalation[];
  running: boolean;
  requestedAt?: Record<string, number>;
  settled?: Record<string, Settled>;
  usage?: Usage;
  turnStartedAt?: number;
  lastStop?: StopReason;
}

const live = (t: ToolState) => t.status === "pending" || t.status === "in_progress";

function instructions(tool: ToolState): string {
  return firstLine(instructionsBody(tool.call)) || "Subagent";
}

/** Something an agent waits on: an approval, or a network request its command made. */
interface PendingAsk {
  id: string;
  toolCallId: string;
  sessionId: string;
  kind: Approval["kind"] | "egress";
  summary: string;
  reason: string;
}

function changedFiles(calls: ToolState[]): string[] {
  const files: string[] = [];
  for (const t of calls) {
    if (t.call.category !== "file" || t.status !== "completed") continue;
    for (const loc of t.locations ?? []) {
      if (!loc.path.endsWith("/") && !files.includes(loc.path)) files.push(loc.path);
    }
  }
  return files;
}

function readTargets(steps: ToolState[]): ToolLabel {
  const n = steps.length;
  return { verb: `Read ${n} ${n === 1 ? "file" : "files"}` };
}

/** The agent's own steps, reads collapsed as in the chat (spec 9.1). */
export function stepsOf(
  calls: ToolState[],
  waitingIds: Set<string>,
  /** Calls held by an approval card (not by a network request): they have not started. */
  approvalIds: Set<string> = waitingIds,
): AgentStep[] {
  const steps: AgentStep[] = [];
  let reads: ToolState[] = [];
  const flush = () => {
    if (reads.length === 0) return;
    const first = reads[0] as ToolState;
    const anyLive = reads.some(live);
    const ends = reads.map((t) => t.endedAt).filter((e): e is number => e !== undefined);
    steps.push({
      id: first.call.id,
      ids: reads.map((t) => t.call.id),
      category: "read",
      label: reads.length === 1 ? toolLabel(first.call, first.status) : readTargets(reads),
      status: anyLive
        ? "in_progress"
        : reads.some((t) => t.status === "failed")
          ? "failed"
          : "completed",
      waiting: reads.some((t) => waitingIds.has(t.call.id)),
      startedAt: first.startedAt,
      endedAt: anyLive || ends.length === 0 ? null : Math.max(...ends),
      seq: first.seq,
      tool: first.call.tool,
    });
    reads = [];
  };
  for (const t of calls) {
    if (t.call.category === "read" && !waitingIds.has(t.call.id)) {
      reads.push(t);
      continue;
    }
    flush();
    const label = toolLabel(t.call, t.status, t.result);
    const waits = waitingIds.has(t.call.id);
    steps.push({
      id: t.call.id,
      ids: [t.call.id],
      category: t.call.category,
      // A call held for approval has not started: say what it asks for.
      label:
        approvalIds.has(t.call.id) && t.call.category === "command"
          ? { ...label, verb: "Asks to run" }
          : label,
      status: t.status,
      waiting: waits,
      startedAt: t.startedAt,
      endedAt: t.endedAt ?? null,
      agentId: t.call.category === "subagent" ? t.call.id : undefined,
      seq: t.seq,
      tool: t.call.tool,
    });
  }
  flush();
  return steps;
}

const ASK_VERB: Partial<Record<Approval["kind"] | "egress", string>> = {
  shell: "Asks to run",
  outside_write: "Asks to write",
  sensitive_write: "Asks to write",
  egress: "Asks for network access to",
};

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/**
 * Builds the agent roster from the chat's tool calls and approvals: the main
 * agent first, then each subagent under its parent, depth first. No extra
 * events: the nesting comes from `parentId` and `subagentSessionId`.
 */
export function buildAgents(
  log: ChatLog,
  pendingOrCtx: Approval[] | AgentContext,
  runningArg?: boolean,
): AgentInfo[] {
  const ctx: AgentContext = Array.isArray(pendingOrCtx)
    ? { pending: pendingOrCtx, running: runningArg ?? false }
    : pendingOrCtx;
  const { running, settled = {}, egress = [], escalations = [] } = ctx;
  let requestedAt = ctx.requestedAt ?? {};
  const top = log.items
    .filter((i) => i.kind === "tool")
    .map((i) => log.tools[i.id])
    .filter((t): t is ToolState => !!t);
  if (top.length === 0 && !running) return [];

  const pending: PendingAsk[] = ctx.pending.map((a) => ({
    id: a.id,
    toolCallId: a.toolCallId,
    sessionId: a.sessionId,
    kind: a.kind,
    summary: a.summary,
    reason: a.reason,
  }));
  for (const e of egress) {
    const tool = e.toolCallId ? log.tools[e.toolCallId] : undefined;
    if (!tool) continue;
    pending.push({
      id: e.requestId,
      toolCallId: tool.call.id,
      sessionId: tool.call.sessionId,
      kind: "egress",
      summary: e.host,
      reason: `Network access to ${e.host}`,
    });
    requestedAt = { ...requestedAt, [e.requestId]: e.at ?? 0 };
  }
  const escalationFor = (sessionId: string | null) =>
    sessionId ? (escalations.find((x) => x.agent.sessionId === sessionId)?.id ?? null) : null;
  const pendingByCall = new Map(pending.map((a) => [a.toolCallId, a]));
  const waitingIds = new Set(pending.map((a) => a.toolCallId));
  const approvalIds = new Set(ctx.pending.map((a) => a.toolCallId));
  const out: AgentInfo[] = [];

  const approvalsOf = (calls: ToolState[]): AgentApproval[] => {
    const list: AgentApproval[] = [];
    for (const t of calls) {
      const p = pendingByCall.get(t.call.id);
      if (p) {
        list.push({
          toolCallId: t.call.id,
          approvalId: p.id,
          summary: p.summary,
          state: "pending",
          by: null,
        });
        continue;
      }
      const s = lookupSettled(settled, t.call.id, ctx.chatId);
      if (!s) continue;
      list.push({
        toolCallId: t.call.id,
        approvalId: null,
        summary: toolLabel(t.call, t.status, t.result).target ?? s.reason,
        state: s.decision === "deny" || s.decision === "cancelled" ? "denied" : "allowed",
        by: s.by,
      });
    }
    return list;
  };

  const pendingFor = (sessionId: string | null, calls: ToolState[]): PendingAsk | undefined =>
    pending.find((a) => calls.some((t) => t.call.id === a.toolCallId)) ??
    (sessionId ? pending.find((a) => a.sessionId === sessionId) : undefined);

  const actionFor = (
    status: AgentStatus,
    calls: ToolState[],
    waitingOn: PendingAsk | undefined,
    result: string | null,
  ): ToolLabel => {
    if (status === "waiting" && waitingOn) {
      const verb = ASK_VERB[waitingOn.kind];
      return verb
        ? { verb, target: waitingOn.summary }
        : { verb: "Needs your approval:", stat: waitingOn.reason };
    }
    if (status === "done")
      return result ? { verb: "Finished:", stat: result } : { verb: "Finished" };
    if (status === "failed") return result ? { verb: "Failed:", stat: result } : { verb: "Failed" };
    if (status === "idle") return { verb: "Ready for the next prompt" };
    const own = [...calls].reverse().find((t) => live(t) && t.call.category !== "subagent");
    if (own) return toolLabel(own.call, own.status, own.result);
    const subs = calls.filter((t) => t.call.category === "subagent" && live(t)).length;
    if (subs > 0) return { verb: `Waiting on ${plural(subs, "subagent", "subagents")}` };
    return { verb: "Thinking" };
  };

  const describe = (calls: ToolState[]) => {
    const active = [...calls].reverse().find(live);
    const last = active ?? calls[calls.length - 1];
    return {
      current: last ? toolLabel(last.call, last.status, last.result) : null,
      files: changedFiles(calls),
      toolCount: calls.length,
      steps: stepsOf(calls, waitingIds, approvalIds),
      approvals: approvalsOf(calls),
      childIds: calls.filter((t) => t.call.category === "subagent").map((t) => t.call.id),
    };
  };

  // Main agent.
  const mainSession = top[0]?.call.sessionId ?? null;
  const mainWait = pendingFor(mainSession, top);
  const lastEnd = Math.max(0, ...top.map((t) => t.endedAt ?? 0)) || null;
  let mainStatus: AgentStatus;
  if (mainWait) mainStatus = "waiting";
  else if (running) mainStatus = "working";
  else if (ctx.lastStop === "interrupted" || ctx.lastStop === "stalled") mainStatus = "failed";
  else mainStatus = "idle";
  const mainSince =
    mainStatus === "waiting"
      ? (requestedAt[mainWait?.id ?? ""] ?? null)
      : mainStatus === "working"
        ? (ctx.turnStartedAt ?? top[0]?.startedAt ?? null)
        : lastEnd;
  out.push({
    id: "main",
    parentId: null,
    sessionId: mainSession,
    name: "Main agent",
    depth: 0,
    role: LEAD,
    escalationId: escalationFor(mainSession),
    endSeq: null,
    status: mainStatus,
    since: mainSince,
    action: actionFor(
      mainStatus,
      top,
      mainWait,
      mainStatus === "failed" ? "The turn stopped before it finished" : null,
    ),
    ...describe(top),
    pendingApprovalId: mainWait?.id ?? null,
    tokens: ctx.usage ?? null,
    result: null,
    startedAt: ctx.turnStartedAt ?? top[0]?.startedAt ?? null,
    endedAt: running ? null : lastEnd,
  });

  const walk = (calls: ToolState[], depth: number, parentId: string) => {
    for (const d of calls) {
      if (d.call.category !== "subagent") continue;
      const children = d.children.map((id) => log.tools[id]).filter((t): t is ToolState => !!t);
      const session = d.subagentSessionId ?? null;
      const wait = live(d) ? pendingFor(session, children) : undefined;
      let status: AgentStatus;
      if (d.status === "failed") status = "failed";
      else if (d.status === "completed") status = "done";
      else status = wait ? "waiting" : "working";
      const result = d.result ? firstLine(d.result.text) : null;
      const since =
        status === "waiting"
          ? (requestedAt[wait?.id ?? ""] ?? d.startedAt)
          : status === "working"
            ? d.startedAt
            : (d.endedAt ?? null);
      out.push({
        id: d.call.id,
        parentId,
        sessionId: session,
        name: instructions(d),
        depth,
        role: roleOfArgs(d.call.args),
        escalationId: escalationFor(session),
        endSeq: d.endSeq ?? null,
        status,
        since,
        action: actionFor(status, children, wait, result),
        ...describe(children),
        pendingApprovalId: wait?.id ?? null,
        tokens: null,
        result,
        startedAt: d.startedAt,
        endedAt: d.endedAt ?? null,
      });
      walk(children, depth + 1, d.call.id);
    }
  };
  walk(top, 1, "main");
  return out;
}

/** The team header: how many agents, and how many in each state. */
export interface TeamSummary {
  total: number;
  working: number;
  waiting: number;
  idle: number;
  done: number;
  failed: number;
  startedAt: number | null;
  endedAt: number | null;
}

export function summarizeTeam(agents: AgentInfo[], running: boolean): TeamSummary {
  const count = (s: AgentStatus) => agents.filter((a) => a.status === s).length;
  const starts = agents.map((a) => a.startedAt).filter((t): t is number => t !== null);
  const ends = agents.map((a) => a.endedAt).filter((t): t is number => t !== null);
  return {
    total: agents.length,
    working: count("working"),
    waiting: count("waiting"),
    idle: count("idle"),
    done: count("done"),
    failed: count("failed"),
    startedAt: starts.length ? Math.min(...starts) : null,
    endedAt: running || ends.length === 0 ? null : Math.max(...ends),
  };
}

/** "Main agent" or "Subagent: <first line of instructions>" for a session. */
export function agentLabel(log: ChatLog | undefined, sessionId: string): string {
  const id = log?.subagents[sessionId];
  const tool = id ? log?.tools[id] : undefined;
  return tool ? `Subagent: ${instructions(tool)}` : "Main agent";
}

/** The role of the agent behind a session: "Lead" for the main agent. */
export function agentRoleOf(log: ChatLog | undefined, sessionId: string): AgentRole {
  const id = log?.subagents[sessionId];
  const tool = id ? log?.tools[id] : undefined;
  return tool ? roleOfArgs(tool.call.args) : LEAD;
}

export function formatElapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}

/** "51.9k" for a token count. */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  return `${(n / 1000).toFixed(n < 100_000 ? 1 : 0)}k`;
}
