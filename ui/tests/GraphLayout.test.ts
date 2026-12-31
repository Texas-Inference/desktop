// Founder, round 3: "it's not clear what order things happened in and there is a
// lot of overlap." The swimlane layout must never overlap a node or cross one.
import { describe, expect, it } from "vitest";
import { buildAgents } from "../src/lib/agents";
import {
  buildGraph,
  canvasClipLeft,
  filesByCall,
  fitViewport,
  followViewport,
  headerColumnWidth,
  screenRect,
  solidRects,
  visibleRect,
  type Viewport,
  type GraphNode,
  type Point,
  type StepNodeData,
  type WorkflowGraph,
} from "../src/lib/graph";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { useEvents } from "../src/stores/events";
import { replayInto, team } from "./replay";

const CHAT = "chat_team";

async function graph(): Promise<WorkflowGraph> {
  await replayInto(team);
  const log = useEvents.getState().logs[CHAT];
  if (!log) throw new Error("no log");
  const agents = buildAgents(log, {
    pending: useApprovals.getState().queues[CHAT] ?? [],
    egress: useApprovals.getState().egress.filter((e) => e.chatId === CHAT),
    running: useChats.getState().running[CHAT] ?? false,
  });
  return buildGraph(agents, filesByCall(log.tools), { running: true });
}

interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

const rect = (n: GraphNode, inset = 0): Rect => ({
  x: n.x + inset,
  y: n.y + inset,
  w: n.width - 2 * inset,
  h: n.height - 2 * inset,
});

function overlaps(a: Rect, b: Rect): boolean {
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

/** True when the axis-aligned segment p-q passes through the open interior of r. */
function crosses(p: Point, q: Point, r: Rect): boolean {
  const minX = Math.min(p.x, q.x);
  const maxX = Math.max(p.x, q.x);
  const minY = Math.min(p.y, q.y);
  const maxY = Math.max(p.y, q.y);
  return minX < r.x + r.w && maxX > r.x && minY < r.y + r.h && maxY > r.y;
}

describe("swimlane layout on the team run", () => {
  it("never lets two node rects intersect", async () => {
    const g = await graph();
    const rects = solidRects(g);
    expect(rects.length).toBeGreaterThan(15);
    const hits: string[] = [];
    for (let i = 0; i < rects.length; i++) {
      for (let j = i + 1; j < rects.length; j++) {
        const a = rects[i] as GraphNode;
        const b = rects[j] as GraphNode;
        if (overlaps(rect(a), rect(b))) hits.push(`${a.id} x ${b.id}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("routes every edge orthogonally without passing through a node", async () => {
    const g = await graph();
    const rects = solidRects(g);
    const hits: string[] = [];
    for (const e of g.edges) {
      expect(e.points.length, e.id).toBeGreaterThanOrEqual(2);
      for (let i = 1; i < e.points.length; i++) {
        const p = e.points[i - 1] as Point;
        const q = e.points[i] as Point;
        expect(p.x === q.x || p.y === q.y, `${e.id} segment ${i} is orthogonal`).toBe(true);
        for (const n of rects) {
          // An edge may touch the border of its own two nodes, never their inside.
          const own = n.id === e.fromNode || n.id === e.toNode;
          if (crosses(p, q, rect(n, own ? 1 : 0))) hits.push(`${e.id} through ${n.id}`);
        }
      }
    }
    expect(hits).toEqual([]);
  });

  it("keeps edge labels in the bands, off every node and off each other", async () => {
    const g = await graph();
    const labels = g.edges
      .filter((e) => e.label && e.labelAt)
      .map((e) => ({
        id: e.id,
        r: {
          x: e.labelAt?.x ?? 0,
          y: (e.labelAt?.y ?? 0) - 15,
          w: (e.label?.length ?? 0) * 6.4 + 14,
          h: 15,
        },
      }));
    expect(labels.length).toBe(2);
    for (const l of labels) {
      for (const n of solidRects(g))
        expect(overlaps(l.r, rect(n)), `${l.id} over ${n.id}`).toBe(false);
    }
    expect(overlaps((labels[0] as { r: Rect }).r, (labels[1] as { r: Rect }).r)).toBe(false);
  });

  it("numbers steps in time order and reads left to right in that order", async () => {
    const g = await graph();
    const steps = g.nodes
      .filter((n) => n.data.kind === "step")
      .sort((a, b) => (a.data as StepNodeData).order - (b.data as StepNodeData).order);
    expect(steps.map((n) => (n.data as StepNodeData).order)).toEqual(steps.map((_, i) => i + 1));
    for (let i = 1; i < steps.length; i++) {
      expect((steps[i] as GraphNode).x).toBeGreaterThanOrEqual((steps[i - 1] as GraphNode).x);
    }
    expect((steps[0]?.data as StepNodeData).time).toBe("+0:00");
    expect((steps.at(-1)?.data as StepNodeData).time).toMatch(/^\+\d+:\d\d$/);
  });

  it("puts the Lead on top and each subagent lane below its parent, nested ones indented", async () => {
    const g = await graph();
    const head = (id: string) => g.nodes.find((n) => n.id === `agent:${id}`) as GraphNode;
    expect(head("main").y).toBeLessThan(head("d_api").y);
    expect(head("d_ui").y).toBeLessThan(head("u_del").y);
    expect(head("u_del").x).toBeGreaterThan(head("d_ui").x);
    expect(g.nodes.some((n) => n.data.kind === "now")).toBe(true);
  });

  it("sends spawn edges down and return edges up", async () => {
    const g = await graph();
    for (const e of g.edges.filter((x) => x.kind === "spawn")) {
      expect((e.points.at(-1) as Point).y, e.id).toBeGreaterThan((e.points[0] as Point).y);
    }
    for (const e of g.edges.filter((x) => x.kind === "return")) {
      expect((e.points.at(-1) as Point).y, e.id).toBeLessThan((e.points[0] as Point).y);
    }
  });

  // Follow-up to round 3: the graph opens on the whole run, and no step ever
  // renders under the pinned header column, after fit or after a pan.
  const VW = 1140;
  const VH = 760;
  const steps = (g: WorkflowGraph) =>
    g.nodes.filter((n) => n.data.kind === "step" || n.data.kind === "now");

  function assertClearOfHeaders(g: WorkflowGraph, vp: Viewport) {
    const header = headerColumnWidth(vp.zoom);
    const under: string[] = [];
    for (const n of steps(g)) {
      const r = visibleRect(n, vp);
      if (r && r.x < header) under.push(`${n.id} at ${Math.round(r.x)} < ${Math.round(header)}`);
    }
    expect(under).toEqual([]);
  }

  it("opens on the whole run: every step on screen and right of the header column", async () => {
    const g = await graph();
    const vp = fitViewport(g, VW, VH);
    const header = headerColumnWidth(vp.zoom);
    for (const n of steps(g)) {
      const r = screenRect(n, vp);
      expect(r.x, n.id).toBeGreaterThanOrEqual(header);
      expect(r.x + r.width, n.id).toBeLessThanOrEqual(VW);
      expect(r.y + r.height, n.id).toBeLessThanOrEqual(VH);
    }
    assertClearOfHeaders(g, vp);
  });

  it("never draws a node under the header column after a pan, at any zoom", async () => {
    const g = await graph();
    for (const zoom of [0.4, 0.75, 1, 1.4]) {
      for (const dx of [-120, -480, -900]) {
        const vp = { ...fitViewport(g, VW, VH), zoom };
        const panned = { ...vp, x: vp.x + dx };
        // At least one step would sit under the headers without the clip.
        if (dx === -900) {
          expect(steps(g).some((n) => screenRect(n, panned).x < headerColumnWidth(zoom))).toBe(
            true,
          );
        }
        assertClearOfHeaders(g, panned);
      }
    }
    expect(canvasClipLeft(1)).toBeGreaterThanOrEqual(headerColumnWidth(1));
  });

  it("Follow slides the view to keep the Now line visible and leaves the zoom alone", async () => {
    const g = await graph();
    const start = { x: 400, y: 12, zoom: 0.9 };
    const next = followViewport(g, start, VW);
    expect(next.zoom).toBe(0.9);
    const now = g.nodes.find((n) => n.data.kind === "now") as GraphNode;
    const x = screenRect(now, next).x;
    expect(x).toBeGreaterThanOrEqual(headerColumnWidth(0.9));
    expect(x).toBeLessThanOrEqual(VW);
  });
});
