import {
  BaseEdge,
  Controls,
  EdgeLabelRenderer,
  Handle,
  Position,
  ReactFlow,
  useReactFlow,
  useViewport,
  useViewportStore,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/base.css";
import { ArrowRight, Maximize2, OctagonAlert, Radio, Scan, Wrench } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { useAgents } from "../hooks/useAgents";
import {
  buildGraph,
  canvasClipLeft,
  filesByCall,
  fitViewport,
  followViewport,
  headerColumnWidth,
  type WorkflowGraph,
  type GraphNode,
  type AgentNodeData,
  type GraphEdge,
  type GraphNodeData,
  type LaneNodeData,
  type Point,
  type StepNodeData,
} from "../lib/graph";
import { jumpToApproval, revealInChat } from "../lib/jump";
import { useUi } from "../stores/ui";
import { ActionLine, STATUS_TEXT, STATUS_TONE, StatusGlyph } from "./AgentsPanel";
import { RoleChip, ROLE_ICON } from "./RoleChip";
import { CATEGORY_ICON } from "./ToolCallCard";

type FlowNode = Node<GraphNodeData & Record<string, unknown>>;
type FlowEdge = Edge<{ edge: GraphEdge } & Record<string, unknown>>;

/** React Flow needs a handle on each end. Routes come from the layout, so the handles are invisible. */
const HANDLE = "!h-px !w-px !min-w-0 !min-h-0 !border-0 !bg-transparent !opacity-0";

function Handles() {
  return (
    <>
      <Handle type="target" position={Position.Left} className={HANDLE} isConnectable={false} />
      <Handle type="source" position={Position.Right} className={HANDLE} isConnectable={false} />
    </>
  );
}

const HEADER_FRAME: Record<AgentNodeData["status"], string> = {
  waiting: "border-amber-line",
  working: "border-accent/45",
  idle: "border-line-strong",
  done: "border-line-strong",
  failed: "border-bad/45",
};

/** The lane header: who the agent is and how it is doing. */
function AgentHeader({ d }: { d: AgentNodeData }) {
  const Icon = ROLE_ICON[d.role];
  return (
    <div
      data-node-kind="agent"
      data-agent-node={d.agentId}
      data-status={d.status}
      title={`${d.name}\n${[d.action.verb, d.action.target, d.action.stat].filter(Boolean).join(" ")}`}
      className={`flex h-full w-full flex-col justify-center gap-1 rounded-lg border bg-surface px-2.5 shadow-[0_1px_2px_rgb(40_30_10/6%)] ${HEADER_FRAME[d.status]}`}
    >
      <div className="flex min-w-0 items-center gap-1.5">
        <span
          className={`flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-[5px] ${d.depth === 0 ? "bg-ink text-canvas" : "bg-accent-soft text-accent"}`}
        >
          <Icon size={10.5} />
        </span>
        <span className="min-w-0 flex-1 truncate text-[12px] font-semibold tracking-[-0.01em] text-ink">
          {d.name}
        </span>
        <StatusGlyph status={d.status} size={12} />
      </div>
      <div className="flex min-w-0 items-center gap-1.5 text-[10.5px]">
        <RoleChip role={d.role} size="sm" />
        {d.escalationId ? (
          <span className="inline-flex items-center gap-0.5 truncate font-semibold text-decide">
            <OctagonAlert size={9.5} aria-hidden />
            Decision
          </span>
        ) : (
          <span className={`truncate font-medium ${STATUS_TONE[d.status]}`}>
            {STATUS_TEXT[d.status]}
          </span>
        )}
      </div>
    </div>
  );
}

const STEP_STYLE: Record<StepNodeData["status"], string> = {
  waiting: "border-amber-line bg-amber-soft amber-ring",
  working: "border-accent/55 bg-surface",
  done: "border-line bg-surface",
  failed: "border-bad/45 bg-bad-soft",
  idle: "border-line bg-surface",
};

const TONE_STYLE = {
  recovered: "border-ok/40 bg-ok-soft",
  escalated: "border-decide-line bg-decide-soft",
} as const;

/** One step on its lane: its number in the chat, its time, and what it did. */
function StepNode({ data }: NodeProps<FlowNode>) {
  const d = data as StepNodeData;
  const Icon =
    d.tone === "recovered"
      ? Wrench
      : d.tone === "escalated"
        ? OctagonAlert
        : CATEGORY_ICON[d.category];
  const waiting = d.status === "waiting";
  const title = [d.label.verb, d.label.target, d.label.stat, d.files.join(", ")]
    .filter(Boolean)
    .join(" ");
  return (
    <div
      data-node-kind="step"
      data-step-node={d.target}
      data-status={d.status}
      data-waiting={waiting || undefined}
      data-tone={d.tone}
      data-order={d.order}
      data-returns={d.returns.length > 0 ? d.returns.join(" ") : undefined}
      title={title}
      className={`flex h-full w-full flex-col justify-center gap-[3px] rounded-lg border px-2 ${d.tone && !waiting ? TONE_STYLE[d.tone] : STEP_STYLE[d.status]}`}
    >
      <Handles />
      <div className="flex items-center gap-1.5 text-[10px] tabular-nums">
        <span
          aria-label={`Step ${d.order}`}
          className={`inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-[4px] px-[3px] font-mono text-[9.5px] font-semibold ${
            waiting ? "bg-amber-line text-[#2a1c05]" : "bg-ink/85 text-canvas"
          }`}
        >
          {d.order}
        </span>
        <span className="font-mono text-ink-3">{d.time}</span>
        <span className="flex-1" />
        {waiting ? (
          <button
            type="button"
            className="nodrag nopan inline-flex shrink-0 items-center gap-0.5 rounded-md bg-ink px-1.5 py-px text-[10px] font-medium text-canvas hover:opacity-90"
            onClick={(e) => {
              e.stopPropagation();
              if (d.pendingApprovalId) jumpToApproval(d.pendingApprovalId);
            }}
          >
            Review
            <ArrowRight size={9} />
          </button>
        ) : (
          <StatusGlyph status={d.status} size={11} />
        )}
      </div>
      <div className="flex min-w-0 items-center gap-1.5">
        <Icon
          size={11}
          className={`shrink-0 ${
            waiting
              ? "text-amber"
              : d.tone === "recovered"
                ? "text-ok"
                : d.tone === "escalated"
                  ? "text-decide"
                  : "text-ink-3"
          }`}
        />
        <ActionLine
          action={d.files.length > 0 ? { ...d.label, stat: d.files.join(", ") } : d.label}
          className={`min-w-0 flex-1 text-[11.5px] ${waiting ? "text-ink" : "text-ink-2"}`}
        />
      </div>
    </div>
  );
}

/** The band behind a lane, with a rail for nested lanes. */
function LaneNode({ data }: NodeProps<FlowNode>) {
  const d = data as LaneNodeData;
  return (
    <div
      data-node-kind="lane"
      data-lane={d.agentId}
      className={`relative h-full w-full border-b border-line/80 ${d.depth % 2 === 0 ? "bg-surface/40" : "bg-sunken/50"}`}
    >
      <Handles />
      {d.depth > 0 && (
        <span
          aria-hidden
          className="absolute top-0 bottom-0 w-px bg-line-strong/70"
          style={{ left: d.depth * 16 - 2 }}
        />
      )}
    </div>
  );
}

/** The present moment while the chat runs. */
function NowNode() {
  return (
    <div data-node-kind="now" className="relative h-full w-full">
      <Handles />
      <span className="absolute inset-y-0 left-0 w-[2px] bg-accent/70" />
      <span className="absolute top-1 left-1/2 -translate-x-1/2 rounded-full bg-accent px-1.5 text-[9.5px] leading-[15px] font-semibold tracking-wide text-accent-ink uppercase">
        Now
      </span>
    </div>
  );
}

const nodeTypes = { step: StepNode, lane: LaneNode, now: NowNode };

/**
 * Lane headers stay pinned on the left while the timeline pans sideways, so a
 * lane never loses its name. They follow the vertical pan and the zoom.
 */
function LaneHeaders({
  headers,
  onPick,
}: {
  headers: GraphNode[];
  onPick(d: AgentNodeData): void;
}) {
  const { y: ty, zoom } = useViewport();
  return (
    <div
      aria-label="Agents"
      className="pointer-events-none absolute inset-y-0 left-0 z-[5] border-r border-line bg-canvas shadow-[4px_0_12px_-8px_rgb(40_30_10/25%)]"
      style={{ width: headerColumnWidth(zoom) }}
    >
      <div
        className="absolute top-0 left-0 origin-top-left"
        style={{ transform: `translate(0px, ${ty}px) scale(${zoom})` }}
      >
        {headers.map((n) => (
          <button
            key={n.id}
            type="button"
            onClick={() => onPick(n.data as AgentNodeData)}
            className="pointer-events-auto absolute text-left"
            style={{ left: n.x, top: n.y, width: n.width, height: n.height }}
          >
            <AgentHeader d={n.data as AgentNodeData} />
          </button>
        ))}
      </div>
    </div>
  );
}

/** An orthogonal path through the points, with small rounded corners. */
export function routePath(points: Point[], r = 6): string {
  if (points.length === 0) return "";
  const p0 = points[0] as Point;
  let d = `M ${p0.x} ${p0.y}`;
  for (let i = 1; i < points.length; i++) {
    const p = points[i] as Point;
    const prev = points[i - 1] as Point;
    const next = points[i + 1];
    if (!next) {
      d += ` L ${p.x} ${p.y}`;
      break;
    }
    const inLen = Math.hypot(p.x - prev.x, p.y - prev.y);
    const outLen = Math.hypot(next.x - p.x, next.y - p.y);
    const k = Math.min(r, inLen / 2, outLen / 2);
    const ax = p.x - (Math.sign(p.x - prev.x) * k || 0);
    const ay = p.y - (Math.sign(p.y - prev.y) * k || 0);
    const bx = p.x + (Math.sign(next.x - p.x) * k || 0);
    const by = p.y + (Math.sign(next.y - p.y) * k || 0);
    d += ` L ${ax} ${ay} Q ${p.x} ${p.y} ${bx} ${by}`;
  }
  return d;
}

function RoutedEdge({ data, markerEnd }: EdgeProps<FlowEdge>) {
  const e = data?.edge;
  if (!e) return null;
  return (
    <>
      <BaseEdge path={routePath(e.points)} markerEnd={markerEnd} />
      {e.label && e.labelAt && (
        <EdgeLabelRenderer>
          <span
            data-edge-label={e.id}
            className={`nodrag nopan pointer-events-none absolute rounded-[4px] border px-1.5 text-[10px] leading-[15px] font-semibold whitespace-nowrap ${
              e.failed
                ? "border-bad/40 bg-bad-soft text-bad"
                : "border-line-strong bg-surface text-ink-2"
            }`}
            style={{ transform: `translate(${e.labelAt.x}px, ${e.labelAt.y - 15}px)` }}
          >
            {e.label}
          </span>
        </EdgeLabelRenderer>
      )}
    </>
  );
}

const edgeTypes = { routed: RoutedEdge };

/**
 * The view: the whole run (fit) when the graph opens, and again as steps
 * arrive until the user pans or zooms. After that the user's view stays put,
 * unless Follow is on, which slides sideways to keep the Now line in sight.
 */
function ViewController({
  graph,
  shape,
  moved,
  follow,
}: {
  graph: WorkflowGraph;
  shape: string;
  moved: boolean;
  follow: boolean;
}) {
  const { setViewport, getViewport } = useReactFlow();
  const vw = useViewportStore((s) => s.width);
  const vh = useViewportStore((s) => s.height);
  useEffect(() => {
    if (vw <= 0 || vh <= 0) return;
    if (!moved) {
      void setViewport(fitViewport(graph, vw, vh));
    } else if (follow) {
      const next = followViewport(graph, getViewport(), vw);
      void setViewport(next);
    }
    // shape changes when steps arrive, and the size when panels open.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shape, vw, vh, moved, follow]);
  return null;
}

/** Clips the canvas at the header column's right edge, at every zoom. */
function CanvasClip({ scope }: { scope: string }) {
  const { zoom } = useViewport();
  return (
    <style>{`[data-graph="${scope}"] .react-flow__renderer{clip-path:inset(0 0 0 ${canvasClipLeft(zoom)}px)}`}</style>
  );
}

function ViewButtons({
  graph,
  follow,
  onFit,
  onFollow,
}: {
  graph: WorkflowGraph;
  follow: boolean;
  onFit(): void;
  onFollow(on: boolean): void;
}) {
  const { setViewport } = useReactFlow();
  const vw = useViewportStore((s) => s.width);
  const vh = useViewportStore((s) => s.height);
  const btn =
    "inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11.5px] font-medium shadow-[0_1px_2px_rgb(40_30_10/8%)]";
  return (
    <div className="absolute right-2 bottom-[76px] z-10 flex flex-col items-end gap-1.5">
      <button
        type="button"
        role="switch"
        aria-checked={follow}
        aria-label="Follow"
        title="Keep the Now line in view as new steps arrive"
        onClick={() => onFollow(!follow)}
        className={`${btn} ${follow ? "border-accent/50 bg-accent-soft text-accent" : "border-line-strong bg-surface text-ink hover:border-ink-3"}`}
      >
        <Radio size={12} />
        Follow
      </button>
      <button
        type="button"
        onClick={() => {
          onFit();
          void setViewport(fitViewport(graph, vw, vh));
        }}
        className={`${btn} border-line-strong bg-surface text-ink hover:border-ink-3`}
      >
        <Scan size={12} />
        Fit
      </button>
    </div>
  );
}

export interface GraphViewProps {
  chatId: string | null;
  /** Code mode's right column: a narrow graph with a Pop out button. */
  onPopOut?(): void;
  /** Hide the legend, for narrow columns. */
  compact?: boolean;
}

/**
 * The workflow graph of a chat as a swimlane timeline (spec 10.6): one lane
 * per agent, steps numbered in time order with their time since the start,
 * spawn edges down to the child lane, return edges up to the step that
 * consumed the result, every route in gutters and bands so nothing crosses a
 * node. Click a node to jump to it in the chat. Drag to pan, scroll to zoom.
 */
export function GraphView({ chatId, onPopOut, compact = false }: GraphViewProps) {
  const { agents, log, running } = useAgents(chatId);
  const selectAgent = useUi((s) => s.selectAgent);
  const graph = useMemo(
    () => buildGraph(agents, filesByCall(log.tools), { running }),
    [agents, log.tools, running],
  );

  const headers = useMemo(() => graph.nodes.filter((n) => n.data.kind === "agent"), [graph]);
  // The user moved the view (pan or zoom): stop fitting, and Follow starts off.
  const [moved, setMoved] = useState(false);
  const [follow, setFollow] = useState(false);
  const scope = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const nodes: FlowNode[] = useMemo(
    () =>
      graph.nodes
        .filter((n) => n.data.kind !== "agent")
        .map((n) => ({
          id: n.id,
          type: n.data.kind,
          position: { x: n.x, y: n.y },
          data: n.data as FlowNode["data"],
          width: n.width,
          height: n.height,
          style: { width: n.width, height: n.height },
          draggable: false,
          connectable: false,
          selectable: n.data.kind === "step",
          focusable: n.data.kind === "step" || n.data.kind === "agent",
          zIndex: n.data.kind === "lane" ? -1 : n.data.kind === "now" ? 4 : 1,
        })),
    [graph],
  );
  const edges: FlowEdge[] = useMemo(
    () =>
      graph.edges.map((e) => ({
        id: e.id,
        source: e.fromNode,
        target: e.toNode,
        type: "routed",
        data: { edge: e },
        animated: e.kind === "spawn" && e.live,
        className:
          e.kind === "spawn"
            ? "edge-spawn"
            : e.kind === "return"
              ? e.failed
                ? "edge-return edge-return-failed"
                : "edge-return"
              : "edge-seq",
        markerEnd:
          e.kind === "sequence"
            ? undefined
            : {
                type: "arrowclosed" as const,
                width: 12,
                height: 12,
                color:
                  e.kind === "spawn" ? "var(--accent)" : e.failed ? "var(--bad)" : "var(--ink-3)",
              },
        selectable: false,
        focusable: false,
        zIndex: 2,
      })),
    [graph],
  );
  const shape = useMemo(() => graph.nodes.map((n) => n.id).join("|"), [graph]);

  if (agents.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center text-[12.5px] text-ink-3">
        No steps in this chat yet.
      </div>
    );
  }

  return (
    <div className="ti-graph flex min-h-0 flex-1 flex-col">
      {!compact && <Legend onPopOut={onPopOut} />}
      <div
        className="relative min-h-0 flex-1"
        aria-label="Workflow graph"
        role="region"
        data-graph={scope}
      >
        <ReactFlow
          nodes={nodes}
          edges={edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          minZoom={0.15}
          maxZoom={1.6}
          nodesDraggable={false}
          nodesConnectable={false}
          elementsSelectable
          panOnDrag
          zoomOnScroll={false}
          panOnScroll
          zoomOnPinch
          zoomOnDoubleClick={false}
          proOptions={{ hideAttribution: true }}
          onMoveStart={(event) => {
            // Programmatic moves (fit, follow) have no event.
            if (!event) return;
            setMoved(true);
            setFollow(false);
          }}
          onNodeClick={(_, node) => {
            const d = node.data as GraphNodeData;
            if (d.kind === "lane" || d.kind === "now") return;
            selectAgent(d.agentId);
            if (d.kind === "agent") revealInChat({ kind: "agent", id: d.agentId });
            else revealInChat({ kind: "tool", id: d.target });
          }}
        >
          <Controls
            showInteractive={false}
            showFitView={false}
            position="bottom-right"
            onZoomIn={() => setMoved(true)}
            onZoomOut={() => setMoved(true)}
          />
          <ViewButtons
            graph={graph}
            follow={follow}
            onFit={() => {
              setMoved(false);
              setFollow(false);
            }}
            onFollow={(on) => {
              setMoved(true);
              setFollow(on);
            }}
          />
          <ViewController graph={graph} shape={shape} moved={moved} follow={follow} />
          <CanvasClip scope={scope} />
          <LaneHeaders
            headers={headers}
            onPick={(d) => {
              selectAgent(d.agentId);
              revealInChat({ kind: "agent", id: d.agentId });
            }}
          />
        </ReactFlow>
        {compact && onPopOut && (
          <button
            type="button"
            onClick={onPopOut}
            className="absolute top-2 left-2 z-10 inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11.5px] font-medium text-ink hover:border-ink-3"
          >
            <Maximize2 size={12} />
            Pop out
          </button>
        )}
      </div>
    </div>
  );
}

function Legend({ onPopOut }: { onPopOut?(): void }) {
  return (
    <div className="flex h-8 shrink-0 items-center gap-3.5 border-b border-line bg-sunken/60 px-4 text-[10.5px] text-ink-3">
      <span className="flex items-center gap-1.5">
        <span className="inline-flex h-[13px] min-w-[13px] items-center justify-center rounded-[3px] bg-ink/85 px-[2px] font-mono text-[9px] font-semibold text-canvas">
          1
        </span>
        step order
      </span>
      <span className="font-mono">+0:42 since start</span>
      <span className="flex items-center gap-1.5">
        <span className="h-0 w-4 border-t border-dashed border-accent" />
        started a subagent
      </span>
      <span className="flex items-center gap-1.5">
        <span className="h-0 w-4 border-t-2 border-bad/70" />
        reported back
      </span>
      <span className="flex items-center gap-1.5">
        <span className="h-2 w-2 rounded-full bg-amber-line" />
        waiting for you
      </span>
      <span className="ml-auto hidden xl:inline">
        Drag or scroll to move, pinch to zoom, click a step to open it
      </span>
      {onPopOut && (
        <button
          type="button"
          onClick={onPopOut}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium text-ink-2 hover:bg-raised hover:text-ink"
        >
          <Maximize2 size={11} />
          Pop out
        </button>
      )}
    </div>
  );
}
