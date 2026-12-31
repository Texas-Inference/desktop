import type { ToolCategory } from "../core/types.gen";
import type { ChatLog } from "../stores/events";
import type { AgentInfo, AgentStatus, AgentStep } from "./agents";
import type { AgentRole } from "./roles";
import { baseName } from "./tree";
import { ESCALATE_TOOL, RECOVERY_TOOL, type ToolLabel } from "./tools";

/** Live status drawn on a node. */
export type NodeStatus = AgentStatus;

export interface AgentNodeData {
  kind: "agent";
  agentId: string;
  name: string;
  depth: number;
  role: AgentRole;
  status: AgentStatus;
  action: ToolLabel;
  pendingApprovalId: string | null;
  /** A pending escalation about this agent's work. */
  escalationId: string | null;
  stepCount: number;
}

export interface StepNodeData {
  kind: "step";
  agentId: string;
  /** Chat element to jump to: the first tool call of the group. */
  target: string;
  ids: string[];
  category: ToolCategory;
  label: ToolLabel;
  /** File names for a group of file changes. */
  files: string[];
  status: NodeStatus;
  pendingApprovalId: string | null;
  /** Subagents this step started (a `delegate` step, or a run of them). */
  spawns: string[];
  /** A recovery the agent made on its own, or a question it escalated (spec 9.4). */
  tone?: "recovered" | "escalated";
  /** Subagents whose result returned to this step. */
  returns: string[];
  /** Global step number, 1 for the first step of the chat. */
  order: number;
  /** Time since the chat's first step, "+0:42". */
  time: string;
}

/** The band behind one agent's lane. */
export interface LaneNodeData {
  kind: "lane";
  agentId: string;
  depth: number;
  status: AgentStatus;
}

/** The "Now" line while the chat runs. */
export interface NowNodeData {
  kind: "now";
}

export type GraphNodeData = AgentNodeData | StepNodeData | LaneNodeData | NowNodeData;

export interface Point {
  x: number;
  y: number;
}

export interface GraphEdge {
  id: string;
  source: string;
  target: string;
  /**
   * `return` runs from a finished or failed subagent back to the step in its
   * parent that consumed the result, labeled with the outcome.
   */
  kind: "spawn" | "sequence" | "return";
  live: boolean;
  /** Return edges: "failed: bundle 31 kB over budget". */
  label?: string;
  failed?: boolean;
  /** The orthogonal route, absolute, from the source node's side to the target node's side. */
  points: Point[];
  /** Where the label's left edge and baseline sit, in a reserved band, never over a node. */
  labelAt?: Point;
  /** The node rects the route starts and ends on (the only rects it may touch). */
  fromNode: string;
  toNode: string;
}

const OUTCOME_MAX = 34;

/** A subagent's result in a few words, for the return edge label. */
export function outcomeText(result: string | null): string {
  const text = (result ?? "").trim();
  if (!text) return "";
  const sentence = (text.split(/(?<=[.!?])\s/)[0] ?? text).replace(/[.!?]+$/, "");
  const lower =
    sentence.length > 1 && /[a-z]/.test(sentence.charAt(1))
      ? sentence.charAt(0).toLowerCase() + sentence.slice(1)
      : sentence;
  return lower.length > OUTCOME_MAX ? `${lower.slice(0, OUTCOME_MAX - 1).trimEnd()}…` : lower;
}

/** Categories whose consecutive steps merge into one node. Commands never merge. */
const MERGES: ReadonlySet<ToolCategory> = new Set(["read", "file", "skill", "subagent"]);

export interface GraphNode {
  id: string;
  data: GraphNodeData;
  width: number;
  height: number;
  /** Absolute position of the top-left corner. */
  x: number;
  y: number;
  /** The agent whose lane holds the node. */
  lane: string;
}

export interface WorkflowGraph {
  nodes: GraphNode[];
  edges: GraphEdge[];
  width: number;
  height: number;
}

/*
 * Swimlane timeline (founder, round 3: "it's not clear what order things
 * happened in and there is a lot of overlap"). One horizontal lane per agent,
 * the Lead on top, subagents in spawn order with nested ones under their
 * parent, and time running left to right in columns. A step takes the next
 * column after the previous step of its lane, and never an earlier column than
 * the step before it in the chat, so columns read in time order and parallel
 * steps in different lanes may share one. Edges run in reserved space only:
 * vertical segments in the gutters between columns, return edges along a band
 * above the parent's nodes, labels in that band.
 */
export const HEADER_W = 232;
export const INDENT = 16;
export const NODE_W = 172;
export const NODE_H = 56;
export const GUTTER = 38;
export const TRACK_X = HEADER_W + 20;
const BAND_BASE = 14;
const LABEL_ROW = 20;
const LANE_PAD = 14;
const TOP = 8;

export const COL_W = NODE_W + GUTTER;

function stepStatus(s: AgentStep): NodeStatus {
  if (s.waiting) return "waiting";
  if (s.status === "failed") return "failed";
  if (s.status === "completed") return "done";
  return "working";
}

function canMerge(group: AgentStep[] | undefined, step: AgentStep): boolean {
  const last = group?.[group.length - 1];
  if (!last) return false;
  return (
    MERGES.has(step.category) &&
    last.category === step.category &&
    !step.waiting &&
    !last.waiting &&
    // Subagent starts always merge. Other steps merge only once finished, so a
    // live step stands alone with its own verb ("Writing", "Editing").
    (step.category === "subagent" || (step.status === "completed" && last.status === "completed"))
  );
}

function groupLabel(steps: AgentStep[], files: string[], spawns: number): ToolLabel {
  const first = steps[0] as AgentStep;
  if (first.category === "subagent") {
    return spawns === 1 ? { verb: "Started a subagent" } : { verb: `Started ${spawns} subagents` };
  }
  if (steps.length === 1) return first.label;
  const ids = steps.flatMap((s) => s.ids).length;
  switch (first.category) {
    case "read":
      return { verb: `Read ${ids} files` };
    case "skill":
      return { verb: `Loaded ${ids} skills` };
    case "file":
      return files.length > 0
        ? { verb: `Changed ${files.length} ${files.length === 1 ? "file" : "files"}` }
        : { verb: `${ids} file steps` };
    default:
      return first.label;
  }
}

function groupStatus(statuses: NodeStatus[]): NodeStatus {
  if (statuses.includes("waiting")) return "waiting";
  if (statuses.includes("working")) return "working";
  if (statuses.length === 1 && statuses[0] === "failed") return "failed";
  return "done";
}

/** "+0:42", "+12:05", "+1:02:10" since the chat's first step. */
export function relTime(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h > 0 ? `+${h}:${String(m).padStart(2, "0")}:${sec}` : `+${m}:${sec}`;
}

interface Group {
  agent: AgentInfo;
  steps: AgentStep[];
  id: string;
  seq: number;
  startedAt: number;
}

/**
 * The workflow graph of a chat as a swimlane timeline. Consecutive reads, file
 * changes, skill loads, and subagent starts merge into one step node, as the
 * chat collapses reads. Task list updates are left out: the Tasks tab shows them.
 */
export function buildGraph(
  agents: AgentInfo[],
  filesByCall: Record<string, string[]> = {},
  options: { running?: boolean } = {},
): WorkflowGraph {
  const byId = new Map(agents.map((a) => [a.id, a]));

  // 1. Group each agent's steps.
  const groupsOf = new Map<string, Group[]>();
  for (const agent of agents) {
    const groups: AgentStep[][] = [];
    for (const step of agent.steps) {
      if (step.category === "tasks") continue;
      if (step.category === "subagent" && !(step.agentId && byId.has(step.agentId))) continue;
      const last = groups[groups.length - 1];
      if (last && canMerge(last, step)) last.push(step);
      else groups.push([step]);
    }
    groupsOf.set(
      agent.id,
      groups.map((g) => {
        const first = g[0] as AgentStep;
        return {
          agent,
          steps: g,
          id: `step:${first.id}`,
          seq: first.seq,
          startedAt: first.startedAt,
        };
      }),
    );
  }
  const all = [...groupsOf.values()].flat().sort((a, b) => a.seq - b.seq);
  const orderOf = new Map<string, number>();
  for (let i = 0; i < all.length; i++) {
    orderOf.set((all[i] as Group).id, i + 1);
  }
  const t0 = all[0]?.startedAt ?? 0;

  // 2. Which parent step consumed each finished subagent's result.
  const spawnedBy = new Map<string, Group>();
  for (const g of all) {
    for (const s of g.steps) if (s.agentId) spawnedBy.set(s.agentId, g);
  }
  const consumer = new Map<string, Group>();
  const consumersByTarget = new Map<string, string[]>();
  for (const agent of agents) {
    if (agent.depth === 0 || !agent.parentId) continue;
    if (agent.status !== "done" && agent.status !== "failed") continue;
    const end = agent.endSeq ?? Number.POSITIVE_INFINITY;
    const parent = groupsOf.get(agent.parentId) ?? [];
    const target = parent.find((g) => g.seq > end) ?? spawnedBy.get(agent.id);
    if (target) {
      consumer.set(agent.id, target);
      const list = consumersByTarget.get(target.id) ?? [];
      list.push(agent.id);
      consumersByTarget.set(target.id, list);
    }
  }

  // 3. Columns: time order, one step per lane per column.
  const col = new Map<string, number>();
  const laneLast = new Map<string, number>();
  let globalLast = 0;
  for (const g of all) {
    let c = Math.max(globalLast, (laneLast.get(g.agent.id) ?? -1) + 1);
    const spawner = g.agent.depth > 0 ? spawnedBy.get(g.agent.id) : undefined;
    if (spawner && (groupsOf.get(g.agent.id)?.[0]?.id ?? "") === g.id) {
      c = Math.max(c, (col.get(spawner.id) ?? 0) + 1);
    }
    const returningChildren = consumersByTarget.get(g.id);
    if (returningChildren) {
      for (const childId of returningChildren) {
        const lastChild = groupsOf.get(childId)?.at(-1);
        if (lastChild && col.has(lastChild.id)) c = Math.max(c, (col.get(lastChild.id) ?? 0) + 1);
      }
    }
    col.set(g.id, c);
    laneLast.set(g.agent.id, c);
    globalLast = c;
  }
  const columns = all.length ? Math.max(...col.values()) + 1 : 1;

  // 4. Label rows in each lane's band, for the return edges that land there.
  const returnsInto = new Map<string, string[]>();
  for (const [childId, target] of consumer) {
    const list = returnsInto.get(target.agent.id) ?? [];
    list.push(childId);
    returnsInto.set(target.agent.id, list);
  }

  // 5. Lanes and nodes.
  const nodes: GraphNode[] = [];
  const laneTop = new Map<string, number>();
  const bandRows = new Map<string, number>();
  const nodeOf = new Map<string, GraphNode>();
  const width = TRACK_X + columns * COL_W + GUTTER;
  let y = TOP;
  for (const agent of agents) {
    const rows = returnsInto.get(agent.id)?.length ?? 0;
    const band = BAND_BASE + rows * LABEL_ROW;
    const height = band + NODE_H + LANE_PAD;
    laneTop.set(agent.id, y);
    bandRows.set(agent.id, rows);
    nodes.push({
      id: `lane:${agent.id}`,
      lane: agent.id,
      data: { kind: "lane", agentId: agent.id, depth: agent.depth, status: agent.status },
      x: 0,
      y,
      width,
      height,
    });
    const nodeY = y + band;
    const groups = groupsOf.get(agent.id) ?? [];
    const header: GraphNode = {
      id: `agent:${agent.id}`,
      lane: agent.id,
      data: {
        kind: "agent",
        agentId: agent.id,
        name: agent.name,
        depth: agent.depth,
        role: agent.role,
        status: agent.status,
        action: agent.action,
        pendingApprovalId: agent.pendingApprovalId,
        escalationId: agent.escalationId,
        stepCount: groups.length,
      },
      x: 8 + agent.depth * INDENT,
      y: nodeY,
      width: HEADER_W - 16 - agent.depth * INDENT,
      height: NODE_H,
    };
    nodes.push(header);
    nodeOf.set(header.id, header);

    for (const g of groups) {
      const first = g.steps[0] as AgentStep;
      const ids = g.steps.flatMap((s) => s.ids);
      const spawns = first.category === "subagent" ? g.steps.map((s) => s.agentId as string) : [];
      const files: string[] = [];
      if (first.category === "file") {
        for (const id of ids)
          for (const f of filesByCall[id] ?? []) if (!files.includes(f)) files.push(f);
      }
      const shown =
        g.steps.length > 1 && files.length > 0
          ? files
              .slice(0, 2)
              .map(baseName)
              .concat(files.length > 2 ? [`+${files.length - 2}`] : [])
          : [];
      const status =
        first.category === "subagent"
          ? groupStatus(spawns.map((s) => byId.get(s)?.status ?? "done"))
          : groupStatus(g.steps.map(stepStatus));
      const node: GraphNode = {
        id: g.id,
        lane: agent.id,
        data: {
          kind: "step",
          agentId: agent.id,
          target: first.id,
          ids,
          category: first.category,
          label: groupLabel(g.steps, files, spawns.length),
          files: shown,
          // A subagent start is never the waiting node: the subagent's own step is.
          status: first.category === "subagent" && status === "waiting" ? "working" : status,
          pendingApprovalId:
            first.category !== "subagent" && status === "waiting" ? agent.pendingApprovalId : null,
          spawns,
          tone:
            first.tool === RECOVERY_TOOL
              ? "recovered"
              : first.tool === ESCALATE_TOOL
                ? "escalated"
                : undefined,
          returns: [],
          order: orderOf.get(g.id) ?? 1,
          time: relTime(g.startedAt - t0),
        },
        x: TRACK_X + (col.get(g.id) ?? 0) * COL_W,
        y: nodeY,
        width: NODE_W,
        height: NODE_H,
      };
      nodes.push(node);
      nodeOf.set(node.id, node);
    }
    y += height;
  }

  // 6. Edges, routed in the gutters and bands.
  const edges: GraphEdge[] = [];
  const mid = (n: GraphNode) => n.y + n.height / 2;
  const gutterAfter = (n: GraphNode) => n.x + n.width + GUTTER / 2;
  for (const agent of agents) {
    const groups = groupsOf.get(agent.id) ?? [];
    for (let i = 1; i < groups.length; i++) {
      const a = nodeOf.get((groups[i - 1] as Group).id) as GraphNode;
      const b = nodeOf.get((groups[i] as Group).id) as GraphNode;
      const bData = b.data as StepNodeData;
      edges.push({
        id: `seq:${a.id}->${b.id}`,
        source: a.id,
        target: b.id,
        kind: "sequence",
        live: bData.status === "working",
        points: [
          { x: a.x + a.width, y: mid(a) },
          { x: b.x, y: mid(b) },
        ],
        fromNode: a.id,
        toNode: b.id,
      });
    }
  }
  const spawnOrder = all.flatMap((g) =>
    g.steps.flatMap((st) =>
      st.agentId && byId.has(st.agentId) ? [byId.get(st.agentId) as AgentInfo] : [],
    ),
  );
  for (const agent of spawnOrder) {
    const spawner = spawnedBy.get(agent.id);
    if (!spawner) continue;
    const from = nodeOf.get(spawner.id) as GraphNode;
    const firstGroup = groupsOf.get(agent.id)?.[0];
    const to = nodeOf.get(firstGroup ? firstGroup.id : `agent:${agent.id}`) as GraphNode;
    const gx = gutterAfter(from);
    const ty = mid(to);
    const points = firstGroup
      ? [
          { x: from.x + from.width, y: mid(from) },
          { x: gx, y: mid(from) },
          { x: gx, y: ty },
          { x: to.x, y: ty },
        ]
      : [
          { x: from.x + from.width, y: mid(from) },
          { x: gx, y: mid(from) },
          { x: gx, y: to.y - 4 },
        ];
    edges.push({
      id: `spawn:${spawner.id}->${agent.id}`,
      source: spawner.id,
      target: `agent:${agent.id}`,
      kind: "spawn",
      live: agent.status === "working" || agent.status === "waiting",
      points,
      fromNode: from.id,
      toNode: to.id,
    });
  }
  const usedRows = new Map<string, number>();
  for (const agent of agents) {
    const target = consumer.get(agent.id);
    if (!target) continue;
    const lastGroup = groupsOf.get(agent.id)?.at(-1);
    const from = nodeOf.get(lastGroup ? lastGroup.id : `agent:${agent.id}`) as GraphNode;
    const to = nodeOf.get(target.id) as GraphNode;
    const parentLane = target.agent.id;
    const row = usedRows.get(parentLane) ?? 0;
    usedRows.set(parentLane, row + 1);
    // The band row's line, above the parent's nodes. Row 0 sits nearest the nodes.
    const bandY =
      (laneTop.get(parentLane) ?? 0) +
      BAND_BASE +
      ((bandRows.get(parentLane) ?? 1) - row) * LABEL_ROW -
      8;
    const gx = gutterAfter(from);
    const tx = to.x + to.width / 2 + (row % 2 === 0 ? 14 : -14);
    const failed = agent.status === "failed";
    const outcome = outcomeText(agent.result);
    edges.push({
      id: `return:${agent.id}->${target.id}`,
      source: `agent:${agent.id}`,
      target: target.id,
      kind: "return",
      live: false,
      failed,
      label: `${failed ? "failed" : "done"}${outcome ? `: ${outcome}` : ""}`,
      points: [
        { x: from.x + from.width, y: mid(from) },
        { x: gx, y: mid(from) },
        { x: gx, y: bandY },
        { x: tx, y: bandY },
        { x: tx, y: to.y },
      ],
      labelAt: { x: Math.min(gx, tx) + 8, y: bandY - 4 },
      fromNode: from.id,
      toNode: to.id,
    });
    (to.data as StepNodeData).returns.push(agent.id);
  }

  let height = y + TOP;
  if (options.running && all.length > 0) {
    const lastCol = Math.max(...col.values());
    nodes.push({
      id: "now",
      lane: "",
      data: { kind: "now" },
      x: TRACK_X + lastCol * COL_W + NODE_W + GUTTER / 2 - 1,
      y: 0,
      width: 2,
      height,
    });
  }
  height = Math.max(height, TOP * 2);
  return { nodes, edges, width, height };
}

/** Node rects that must never overlap or be crossed: lane headers and steps. */
export function solidRects(g: WorkflowGraph): GraphNode[] {
  return g.nodes.filter((n) => n.data.kind === "agent" || n.data.kind === "step");
}

/** Paths each completed file call changed, for the "Changed N files" groups. */
export function filesByCall(tools: ChatLog["tools"]): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const [id, t] of Object.entries(tools)) {
    if (t.call.category !== "file" || t.status !== "completed") continue;
    out[id] = (t.locations ?? []).map((l) => l.path).filter((p) => !p.endsWith("/"));
  }
  return out;
}

/** A React Flow viewport: screen = world * zoom + (x, y). */
export interface Viewport {
  x: number;
  y: number;
  zoom: number;
}

export interface ScreenRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** On-screen width of the pinned lane-header column at a zoom level. */
export function headerColumnWidth(zoom: number): number {
  return (TRACK_X - 8) * zoom;
}

/**
 * Where the canvas is clipped on the left, in screen pixels: at the header
 * column's right edge, so no step or edge ever renders under the headers.
 */
export function canvasClipLeft(zoom: number): number {
  return headerColumnWidth(zoom);
}

/** A node's rect on screen under a viewport. */
export function screenRect(n: GraphNode, vp: Viewport): ScreenRect {
  return {
    x: n.x * vp.zoom + vp.x,
    y: n.y * vp.zoom + vp.y,
    width: n.width * vp.zoom,
    height: n.height * vp.zoom,
  };
}

/** The part of a node's screen rect that is drawn: the canvas is clipped at `canvasClipLeft`. */
export function visibleRect(n: GraphNode, vp: Viewport): ScreenRect | null {
  const r = screenRect(n, vp);
  const left = Math.max(r.x, canvasClipLeft(vp.zoom));
  const right = r.x + r.width;
  return right <= left ? null : { ...r, x: left, width: right - left };
}

const FIT_PAD = 12;

/**
 * The whole run in view: every lane and every step, column 0 right of the
 * header column. Zooms out as far as needed, never in past 1.
 */
export function fitViewport(g: WorkflowGraph, vw: number, vh: number): Viewport {
  const zoom = Math.max(
    0.05,
    Math.min(1, (vw - 2 * FIT_PAD) / g.width, (vh - 2 * FIT_PAD) / g.height),
  );
  const spare = vw - g.width * zoom;
  return { x: Math.max(FIT_PAD, spare / 2), y: FIT_PAD, zoom };
}

/** Keeps the zoom and moves sideways so the Now line (or the last step) is on screen. */
export function followViewport(g: WorkflowGraph, vp: Viewport, vw: number): Viewport {
  const now = g.nodes.find((n) => n.data.kind === "now");
  const steps = g.nodes.filter((n) => n.data.kind === "step");
  const edge = now ? now.x : Math.max(0, ...steps.map((n) => n.x + n.width));
  const screenX = edge * vp.zoom + vp.x;
  if (screenX >= canvasClipLeft(vp.zoom) + 40 && screenX <= vw - 60) return vp;
  return { ...vp, x: vw - 80 - edge * vp.zoom };
}
