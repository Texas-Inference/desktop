import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  ExternalLink,
  FolderOpen,
  GitBranch,
  Kanban,
  MessageSquare,
  RefreshCw,
  Search,
  ShieldAlert,
  Users,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { CoreClient } from "../core/client";
import type {
  AgentPerformance,
  BoardCard,
  BoardEdge,
  DecisionItem,
  MeetingRoomSnapshot,
  PipStatus,
} from "../core/types.gen";
import { useBoard, type BoardSubTab } from "../stores/board";
import { useProjects } from "../stores/projects";
import { GpuKanbanPanel } from "./GpuKanbanPanel";

const LANES = ["Backlog", "In progress", "In review", "Blocked", "Done"] as const;

export function safeHttpUrl(raw?: string | null): string | null {
  if (!raw) return null;
  try {
    const parsed = new URL(raw.trim());
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.toString();
    }
    return null;
  } catch {
    return null;
  }
}

export function formatPct(n: number): string {
  return Number.isFinite(n) ? `${n.toFixed(1)}%` : "0.0%";
}

function pipBadgeClasses(status: PipStatus): string {
  if (status === "pip_required") {
    return "border-bad/40 bg-bad-soft text-bad";
  }
  if (status === "watch") {
    return "border-amber-line bg-amber-soft text-amber";
  }
  return "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300";
}

function pipLabel(status: PipStatus): string {
  if (status === "pip_required") return "PIP Required";
  if (status === "watch") return "Watch";
  return "Healthy";
}

function laneAccentColor(lane: string): string {
  switch (lane.toLowerCase()) {
    case "done":
      return "#10b981";
    case "in progress":
      return "#3b82f6";
    case "in review":
      return "#f59e0b";
    case "blocked":
      return "#ef4444";
    default:
      return "#6b7280";
  }
}

interface PositionedNode {
  card: BoardCard;
  x: number;
  y: number;
  layer: number;
}

function layoutFlowGraph(
  cards: BoardCard[],
  edges: BoardEdge[],
): { nodes: PositionedNode[]; width: number; height: number } {
  if (cards.length === 0) return { nodes: [], width: 640, height: 220 };
  const byId = new Map(cards.map((c) => [c.cardId, c]));
  const incoming = new Map<string, string[]>();
  for (const c of cards) incoming.set(c.cardId, []);
  for (const e of edges) {
    if (byId.has(e.from) && byId.has(e.to)) {
      incoming.get(e.to)?.push(e.from);
    }
  }

  const memo = new Map<string, number>();
  const computeLayer = (id: string, visiting: Set<string>): number => {
    const cached = memo.get(id);
    if (cached !== undefined) return cached;
    if (visiting.has(id)) return 0;
    visiting.add(id);
    const deps = incoming.get(id) ?? [];
    let maxParent = -1;
    for (const dep of deps) {
      maxParent = Math.max(maxParent, computeLayer(dep, visiting));
    }
    visiting.delete(id);
    const layer = maxParent + 1;
    memo.set(id, layer);
    return layer;
  };

  const columns = new Map<number, BoardCard[]>();
  for (const c of cards) {
    const layer = computeLayer(c.cardId, new Set());
    const col = columns.get(layer) ?? [];
    col.push(c);
    columns.set(layer, col);
  }

  const colWidth = 250;
  const rowHeight = 116;
  const padX = 24;
  const padY = 24;
  const nodes: PositionedNode[] = [];
  let maxLayer = 0;
  let maxRows = 1;

  for (const [layer, colCards] of [...columns.entries()].sort((a, b) => a[0] - b[0])) {
    maxLayer = Math.max(maxLayer, layer);
    maxRows = Math.max(maxRows, colCards.length);
    colCards.forEach((card, idx) => {
      nodes.push({
        card,
        x: padX + layer * colWidth,
        y: padY + idx * rowHeight,
        layer,
      });
    });
  }

  return {
    nodes,
    width: Math.max(640, padX * 2 + (maxLayer + 1) * colWidth),
    height: Math.max(240, padY * 2 + maxRows * rowHeight),
  };
}

function KanbanTab({
  cards,
  agentFilter,
  searchQuery,
  onAgentFilter,
  onSearchQuery,
  onOpenLink,
}: {
  cards: BoardCard[];
  agentFilter: string;
  searchQuery: string;
  onAgentFilter(v: string): void;
  onSearchQuery(v: string): void;
  onOpenLink(url: string): void;
}) {
  const agents = useMemo(
    () => [...new Set(cards.map((c) => c.agent))].sort((a, b) => a.localeCompare(b)),
    [cards],
  );

  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return cards.filter((card) => {
      if (agentFilter !== "all" && card.agent !== agentFilter) return false;
      if (!q) return true;
      return (
        card.cardId.toLowerCase().includes(q) ||
        card.title.toLowerCase().includes(q) ||
        card.agent.toLowerCase().includes(q) ||
        card.kind.toLowerCase().includes(q)
      );
    });
  }, [cards, agentFilter, searchQuery]);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-[200px] flex-1">
          <Search
            size={13}
            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-ink-3"
          />
          <input
            type="search"
            value={searchQuery}
            onChange={(e) => onSearchQuery(e.target.value)}
            placeholder="Filter cards by ID, title, or agent..."
            aria-label="Filter cards"
            className="w-full rounded-md border border-line bg-surface py-1.5 pr-2.5 pl-8 text-[12px] text-ink placeholder:text-ink-3 focus:border-accent focus:outline-none"
          />
        </div>
        <select
          aria-label="Filter by agent"
          value={agentFilter}
          onChange={(e) => onAgentFilter(e.target.value)}
          className="rounded-md border border-line bg-surface px-2.5 py-1.5 text-[12px] text-ink focus:border-accent focus:outline-none"
        >
          <option value="all">All agents ({cards.length})</option>
          {agents.map((a) => (
            <option key={a} value={a}>
              {a}
            </option>
          ))}
        </select>
      </div>

      <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-x-auto pb-2 md:grid-cols-5">
        {LANES.map((lane) => {
          const laneCards = filtered.filter((c) => c.lane.toLowerCase() === lane.toLowerCase());
          return (
            <section
              key={lane}
              aria-label={`Lane ${lane}`}
              className="flex min-w-[200px] flex-col rounded-xl border border-line bg-raised/50 p-2.5"
            >
              <header className="mb-2 flex items-center justify-between px-1">
                <span className="text-[12px] font-semibold text-ink">{lane}</span>
                <span className="rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium text-ink-3 tabular-nums">
                  {laneCards.length}
                </span>
              </header>
              <div className="flex flex-1 flex-col gap-2 overflow-y-auto">
                {laneCards.length === 0 ? (
                  <p className="px-1 py-4 text-center text-[11.5px] text-ink-3">No cards</p>
                ) : (
                  laneCards.map((card) => (
                    <article
                      key={card.cardId}
                      className="rounded-lg border border-line bg-surface p-2.5 shadow-xs"
                    >
                      <div className="mb-1 flex items-center justify-between gap-1">
                        <span className="font-mono text-[11px] font-semibold text-accent">
                          {card.cardId}
                        </span>
                        <div className="flex items-center gap-1">
                          {card.rework > 0 && (
                            <span
                              title="Rework cycles"
                              className="rounded-full border border-amber-line bg-amber-soft px-1.5 py-0.5 text-[10px] font-semibold text-amber"
                            >
                              rework {card.rework}
                            </span>
                          )}
                          {card.needsDecision && (
                            <span className="rounded-full bg-decide px-1.5 py-0.5 text-[10px] font-semibold text-white dark:text-[#2a0f06]">
                              Decision
                            </span>
                          )}
                        </div>
                      </div>
                      <h4 className="mb-1.5 text-[12.5px] leading-snug font-medium text-ink">
                        {card.title}
                      </h4>
                      <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-ink-2">
                        <span className="rounded bg-raised px-1.5 py-0.5">{card.agent}</span>
                        <span className="rounded bg-raised px-1.5 py-0.5 text-ink-3">
                          {card.review}
                        </span>
                        {(() => {
                          const safePr = safeHttpUrl(card.pr);
                          return safePr ? (
                            <button
                              type="button"
                              onClick={() => onOpenLink(safePr)}
                              className="inline-flex items-center gap-0.5 rounded bg-raised px-1.5 py-0.5 text-accent hover:underline"
                            >
                              PR
                              <ExternalLink size={10} />
                            </button>
                          ) : null;
                        })()}
                      </div>
                      {card.dependsOn.length > 0 && (
                        <p className="mt-1.5 text-[10.5px] text-ink-3">
                          Depends on: {card.dependsOn.join(", ")}
                        </p>
                      )}
                    </article>
                  ))
                )}
              </div>
            </section>
          );
        })}
      </div>
    </div>
  );
}

function FlowGraphTab({ cards, edges }: { cards: BoardCard[]; edges: BoardEdge[] }) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const { nodes, width, height } = useMemo(() => layoutFlowGraph(cards, edges), [cards, edges]);
  const nodeMap = useMemo(() => new Map(nodes.map((n) => [n.card.cardId, n])), [nodes]);
  const selected = selectedId ? nodeMap.get(selectedId)?.card : (nodes[0]?.card ?? null);

  if (cards.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center rounded-xl border border-line bg-surface p-8 text-[13px] text-ink-3">
        Load a workspace board with Markdown cards to view the dependency flow graph.
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex-1 overflow-auto rounded-xl border border-line bg-surface p-2">
        <svg
          role="img"
          aria-label="Card dependency workflow graph"
          width={width}
          height={height}
          className="block"
        >
          <defs>
            <marker
              id="board-flow-arrow"
              markerWidth="8"
              markerHeight="8"
              refX="7"
              refY="4"
              orient="auto"
            >
              <path d="M0,0 L8,4 L0,8 Z" fill="currentColor" className="text-ink-3" />
            </marker>
          </defs>
          {edges.map((edge) => {
            const from = nodeMap.get(edge.from);
            const to = nodeMap.get(edge.to);
            if (!from || !to) return null;
            const x1 = from.x + 206;
            const y1 = from.y + 42;
            const x2 = to.x;
            const y2 = to.y + 42;
            const midX = (x1 + x2) / 2;
            return (
              <path
                key={`${edge.from}->${edge.to}`}
                d={`M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`}
                fill="none"
                stroke="currentColor"
                strokeWidth="1.6"
                markerEnd="url(#board-flow-arrow)"
                className="text-ink-3/70"
              />
            );
          })}
          {nodes.map(({ card, x, y }) => {
            const isSelected = selected?.cardId === card.cardId;
            const accent = laneAccentColor(card.lane);
            return (
              <g
                key={card.cardId}
                transform={`translate(${x}, ${y})`}
                onClick={() => setSelectedId(card.cardId)}
                className="cursor-pointer"
              >
                <rect
                  width="206"
                  height="84"
                  rx="10"
                  fill="var(--surface, #ffffff)"
                  stroke={isSelected ? accent : "var(--line, #d4d4d8)"}
                  strokeWidth={isSelected ? 2 : 1}
                />
                <rect width="5" height="84" rx="2" fill={accent} />
                <text
                  x="14"
                  y="21"
                  fontSize="11"
                  fontWeight="700"
                  fill={accent}
                  fontFamily="monospace"
                >
                  {card.cardId}
                </text>
                <text x="194" y="21" fontSize="10" textAnchor="end" fill="var(--ink-3, #71717a)">
                  {card.lane}
                </text>
                <text x="14" y="42" fontSize="12" fontWeight="600" fill="var(--ink, #18181b)">
                  {card.title.length > 24 ? `${card.title.slice(0, 23)}...` : card.title}
                </text>
                <text x="14" y="64" fontSize="11" fill="var(--ink-2, #52525b)">
                  {card.agent}
                </text>
                {card.rework > 0 && (
                  <text x="194" y="64" fontSize="10" textAnchor="end" fill="#d97706">
                    rework {card.rework}
                  </text>
                )}
              </g>
            );
          })}
        </svg>
      </div>

      {selected && (
        <div className="rounded-xl border border-line bg-surface p-3 text-[12px]">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <span className="font-mono font-semibold text-accent">{selected.cardId}</span>{" "}
              <span className="font-semibold text-ink">{selected.title}</span>
            </div>
            <span className="text-ink-3">
              {selected.agent} · {selected.lane} · {selected.review}
            </span>
          </div>
          {selected.doneTest && (
            <p className="mt-1.5 text-ink-2">
              <strong className="text-ink">Done test:</strong> {selected.doneTest}
            </p>
          )}
        </div>
      )}
    </div>
  );
}

function TeamScorecardTab({
  agents,
  onOpenMeetingModal,
}: {
  agents: AgentPerformance[];
  onOpenMeetingModal(defaultParticipants: string[]): void;
}) {
  if (agents.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center rounded-xl border border-line bg-surface p-8 text-[13px] text-ink-3">
        No agents discovered yet. Point the board at a workspace containing cards or a roster.
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto">
      <div className="flex items-center justify-between">
        <p className="text-[12px] text-ink-2">
          Deterministic PIP threshold: PIP Required at 40%+ rework or 2+ changes requested (min 2
          cards); Watch at 20%+ rework or 1 changes requested.
        </p>
        <button
          type="button"
          onClick={() => onOpenMeetingModal(agents.slice(0, 3).map((a) => a.agent))}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90"
        >
          <MessageSquare size={13} />
          Call Bounded Meeting
        </button>
      </div>

      <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
        {agents.map((a) => (
          <article
            key={a.agent}
            className="flex flex-col gap-2.5 rounded-xl border border-line bg-surface p-3.5"
          >
            <div className="flex items-start justify-between gap-2">
              <div>
                <h3 className="text-[14px] font-semibold text-ink">{a.agent}</h3>
                <p className="text-[11.5px] text-ink-3">
                  {a.totalCards} cards · {a.doneCards} done · {a.inProgress} in progress
                </p>
              </div>
              <span
                className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-semibold ${pipBadgeClasses(a.pipStatus)}`}
              >
                {a.pipStatus === "pip_required" ? (
                  <ShieldAlert size={11} />
                ) : a.pipStatus === "watch" ? (
                  <AlertTriangle size={11} />
                ) : (
                  <CheckCircle2 size={11} />
                )}
                {pipLabel(a.pipStatus)}
              </span>
            </div>

            {a.pipReason && (
              <p className="rounded-md border border-line bg-raised px-2.5 py-1.5 text-[11.5px] text-ink-2">
                {a.pipReason}
              </p>
            )}

            <div className="grid grid-cols-4 gap-2 rounded-lg bg-raised/60 p-2 text-center">
              <div>
                <div className="text-[10.5px] text-ink-3">Pass rate</div>
                <div className="text-[13px] font-semibold text-ink tabular-nums">
                  {formatPct(a.passRatePct)}
                </div>
              </div>
              <div>
                <div className="text-[10.5px] text-ink-3">Rework rate</div>
                <div className="text-[13px] font-semibold text-ink tabular-nums">
                  {formatPct(a.reworkRatePct)}
                </div>
              </div>
              <div>
                <div className="text-[10.5px] text-ink-3">Rework sum</div>
                <div className="text-[13px] font-semibold text-ink tabular-nums">
                  {a.totalRework}
                </div>
              </div>
              <div>
                <div className="text-[10.5px] text-ink-3">Changes req</div>
                <div className="text-[13px] font-semibold text-ink tabular-nums">
                  {a.changesRequestedCount}
                </div>
              </div>
            </div>

            {a.boundSkills.length > 0 && (
              <div className="flex flex-wrap items-center gap-1">
                <span className="text-[11px] font-medium text-ink-3">Skills:</span>
                {a.boundSkills.map((skill) => (
                  <span
                    key={skill}
                    className="rounded bg-raised px-1.5 py-0.5 font-mono text-[10.5px] text-ink-2"
                  >
                    {skill}
                  </span>
                ))}
              </div>
            )}

            {a.knowledgePaths.length > 0 && (
              <div className="flex flex-wrap items-center gap-1">
                <span className="text-[11px] font-medium text-ink-3">Knowledge:</span>
                {a.knowledgePaths.map((kp) => (
                  <span
                    key={kp}
                    className="rounded bg-raised px-1.5 py-0.5 font-mono text-[10.5px] text-ink-3"
                  >
                    {kp}
                  </span>
                ))}
              </div>
            )}

            <div className="mt-auto flex justify-end pt-1">
              <button
                type="button"
                onClick={() => onOpenMeetingModal([a.agent])}
                className="rounded-md border border-line bg-surface px-2.5 py-1 text-[11.5px] font-medium text-ink hover:bg-raised"
              >
                Call Bounded Meeting
              </button>
            </div>
          </article>
        ))}
      </div>
    </div>
  );
}

function DecisionsAndMeetingsTab({
  decisions,
  meetings,
  selectedRoomId,
  busyCardId,
  onSelectRoom,
  onDecide,
}: {
  decisions: DecisionItem[];
  meetings: MeetingRoomSnapshot[];
  selectedRoomId: string | null;
  busyCardId: string | null;
  onSelectRoom(roomId: string): void;
  onDecide(cardId: string, choice: "Approve" | "Reject" | "Defer", note: string): void;
}) {
  const [notes, setNotes] = useState<Record<string, string>>({});
  const activeRoom = meetings.find((m) => m.roomId === selectedRoomId) ?? meetings[0] ?? null;

  return (
    <div className="grid min-h-0 flex-1 grid-cols-1 gap-4 overflow-y-auto lg:grid-cols-2">
      <section className="flex flex-col gap-2.5">
        <header className="flex items-center justify-between">
          <h3 className="text-[13px] font-semibold text-ink">
            Pending Decisions ({decisions.length})
          </h3>
        </header>
        {decisions.length === 0 ? (
          <div className="rounded-xl border border-line bg-surface p-5 text-[12.5px] text-ink-3">
            No cards currently flagged with <code>needs_decision</code> or <code>needs_owner</code>.
          </div>
        ) : (
          decisions.map((item) => {
            const busy = busyCardId === item.cardId;
            const note = notes[item.cardId] ?? "";
            return (
              <article
                key={item.cardId}
                className="rounded-xl border border-decide-line bg-surface p-3.5"
              >
                <div className="mb-1 flex items-center justify-between gap-2">
                  <span className="font-mono text-[11.5px] font-semibold text-decide">
                    {item.cardId}
                  </span>
                  <span className="rounded bg-raised px-1.5 py-0.5 font-mono text-[10.5px] text-ink-3">
                    {item.sourceKey}
                  </span>
                </div>
                <h4 className="text-[13px] font-semibold text-ink">{item.title}</h4>
                <p className="mt-0.5 text-[11.5px] text-ink-3">
                  {item.agent} · {item.lane}
                </p>
                <p className="mt-2 text-[12px] text-ink-2">{item.summary}</p>
                {item.doneTest && (
                  <p className="mt-1.5 text-[11.5px] text-ink-3">
                    <strong className="text-ink-2">Done test:</strong> {item.doneTest}
                  </p>
                )}
                <input
                  type="text"
                  value={note}
                  disabled={busy}
                  onChange={(e) => setNotes((prev) => ({ ...prev, [item.cardId]: e.target.value }))}
                  placeholder="Optional decision note (appended to ## Log)..."
                  aria-label={`Decision note for ${item.cardId}`}
                  className="mt-2.5 w-full rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12px] text-ink placeholder:text-ink-3 focus:border-accent focus:outline-none"
                />
                <div className="mt-2.5 flex flex-wrap gap-2">
                  {(["Approve", "Reject", "Defer"] as const).map((choice) => (
                    <button
                      key={choice}
                      type="button"
                      disabled={busy}
                      onClick={() => onDecide(item.cardId, choice, note)}
                      className={`rounded-md px-3 py-1 text-[12px] font-medium transition disabled:opacity-50 ${
                        choice === "Approve"
                          ? "bg-ink text-canvas hover:opacity-90"
                          : choice === "Reject"
                            ? "border border-bad/40 bg-bad-soft text-bad hover:opacity-90"
                            : "border border-line bg-raised text-ink hover:bg-surface"
                      }`}
                    >
                      {choice}
                    </button>
                  ))}
                </div>
              </article>
            );
          })
        )}
      </section>

      <section className="flex flex-col gap-2.5">
        <header className="flex items-center justify-between">
          <h3 className="text-[13px] font-semibold text-ink">
            Bounded Meeting Rooms ({meetings.length})
          </h3>
        </header>
        {meetings.length === 0 ? (
          <div className="rounded-xl border border-line bg-surface p-5 text-[12.5px] text-ink-3">
            No meeting room folders found yet. Call a bounded meeting from the Team tab.
          </div>
        ) : (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap gap-1.5">
              {meetings.map((room) => {
                const selected = room.roomId === activeRoom?.roomId;
                return (
                  <button
                    key={room.roomId}
                    type="button"
                    onClick={() => onSelectRoom(room.roomId)}
                    className={`rounded-md border px-2.5 py-1 text-[11.5px] font-medium transition ${
                      selected
                        ? "border-accent bg-surface text-ink"
                        : "border-line bg-raised text-ink-2 hover:text-ink"
                    }`}
                  >
                    {room.roomId}
                  </button>
                );
              })}
            </div>

            {activeRoom && (
              <div className="flex flex-col gap-3 rounded-xl border border-line bg-surface p-3.5 text-[12px]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h4 className="text-[13.5px] font-semibold text-ink">{activeRoom.roomId}</h4>
                    <p className="font-mono text-[11px] text-ink-3">{activeRoom.dirRel}</p>
                  </div>
                  <span className="rounded-full bg-raised px-2 py-0.5 text-[11px] text-ink-2">
                    {activeRoom.views.length} views · {activeRoom.messageCount} messages
                  </span>
                </div>

                {activeRoom.participants.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    <span className="text-[11px] text-ink-3">Participants:</span>
                    {activeRoom.participants.map((p) => (
                      <span key={p} className="rounded bg-raised px-1.5 py-0.5 text-[11px]">
                        {p}
                      </span>
                    ))}
                  </div>
                )}

                {activeRoom.briefContent && (
                  <div className="rounded-lg border border-line bg-raised/50 p-2.5">
                    <div className="mb-1 text-[11.5px] font-semibold text-ink">
                      {activeRoom.briefTitle ?? "Brief"}
                    </div>
                    <pre className="max-h-40 overflow-y-auto font-sans text-[11.5px] whitespace-pre-wrap text-ink-2">
                      {activeRoom.briefContent}
                    </pre>
                  </div>
                )}

                {activeRoom.views.length > 0 && (
                  <div className="flex flex-col gap-1.5">
                    <div className="text-[11.5px] font-semibold text-ink">Round Views</div>
                    {activeRoom.views.map((v) => (
                      <div
                        key={v.fileRel}
                        className="rounded-lg border border-line bg-canvas p-2.5"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-semibold text-ink">{v.agent}</span>
                          <div className="flex items-center gap-1.5 text-[11px]">
                            {v.verdict && (
                              <span className="rounded bg-raised px-1.5 py-0.5 font-medium text-accent">
                                {v.verdict}
                              </span>
                            )}
                            <span
                              className={
                                v.wordCount > 150 ? "font-semibold text-bad" : "text-ink-3"
                              }
                            >
                              {v.wordCount} / 150 words
                            </span>
                          </div>
                        </div>
                        <p className="mt-1 text-[11.5px] text-ink-2">{v.excerpt}</p>
                      </div>
                    ))}
                  </div>
                )}

                {activeRoom.messages.length > 0 && (
                  <div className="flex flex-col gap-1.5">
                    <div className="text-[11.5px] font-semibold text-ink">Cross-Replies</div>
                    {activeRoom.messages.map((m) => (
                      <div
                        key={m.fileRel}
                        className="rounded-lg border border-line bg-canvas p-2 text-[11.5px]"
                      >
                        <div className="font-medium text-ink">
                          {m.from} → {m.to}
                        </div>
                        <p className="mt-0.5 text-ink-2">{m.excerpt}</p>
                      </div>
                    ))}
                  </div>
                )}

                {activeRoom.openQuestions.length > 0 && (
                  <div>
                    <div className="mb-1 text-[11.5px] font-semibold text-ink">Open Questions</div>
                    <ul className="list-disc space-y-0.5 pl-4 text-[11.5px] text-ink-2">
                      {activeRoom.openQuestions.map((q) => (
                        <li key={q}>{q}</li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </section>
    </div>
  );
}

function CallMeetingModal({
  knownAgents,
  initialParticipants,
  creating,
  onClose,
  onSubmit,
}: {
  knownAgents: string[];
  initialParticipants: string[];
  creating: boolean;
  onClose(): void;
  onSubmit(topic: string, participants: string[], agenda: string): void;
}) {
  const [topic, setTopic] = useState("");
  const [agenda, setAgenda] = useState("");
  const [selected, setSelected] = useState<string[]>(initialParticipants);
  const [customParticipant, setCustomParticipant] = useState("");

  const allChoices = useMemo(
    () => [...new Set([...knownAgents, ...selected])].sort((a, b) => a.localeCompare(b)),
    [knownAgents, selected],
  );

  const toggle = (name: string) => {
    setSelected((prev) => {
      if (prev.includes(name)) return prev.filter((p) => p !== name);
      if (prev.length >= 6) return prev;
      return [...prev, name];
    });
  };

  const addCustom = () => {
    const trimmed = customParticipant.trim();
    if (!trimmed || selected.includes(trimmed) || selected.length >= 6) return;
    setSelected((prev) => [...prev, trimmed]);
    setCustomParticipant("");
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Call Bounded Meeting"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4"
    >
      <div className="w-full max-w-lg rounded-xl border border-line bg-surface p-4 shadow-xl">
        <div className="mb-3 flex items-center justify-between">
          <h3 className="text-[14px] font-semibold text-ink">Call Bounded Meeting</h3>
          <button
            type="button"
            aria-label="Close modal"
            onClick={onClose}
            className="rounded p-1 text-ink-3 hover:bg-raised hover:text-ink"
          >
            <X size={15} />
          </button>
        </div>
        <p className="mb-3 text-[11.5px] text-ink-3">
          Creates a file-backed room with <code>agenda.md</code>, <code>views/</code>, and{" "}
          <code>messages/</code>. Enforces a 150-word cap per round, charter-only commentary, and at
          most 6 participants.
        </p>

        <div className="flex flex-col gap-3">
          <label className="flex flex-col gap-1 text-[12px] font-medium text-ink">
            Topic
            <input
              type="text"
              value={topic}
              onChange={(e) => setTopic(e.target.value)}
              placeholder="e.g. Pricing model review"
              className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] font-normal text-ink focus:border-accent focus:outline-none"
            />
          </label>

          <div className="flex flex-col gap-1.5 text-[12px] font-medium text-ink">
            <span>Participants ({selected.length} / 6)</span>
            <div className="flex flex-wrap gap-1.5">
              {allChoices.map((agent) => {
                const checked = selected.includes(agent);
                return (
                  <button
                    key={agent}
                    type="button"
                    onClick={() => toggle(agent)}
                    className={`rounded-md border px-2 py-1 text-[11.5px] font-medium transition ${
                      checked
                        ? "border-accent bg-accent/10 text-ink"
                        : "border-line bg-raised text-ink-3 hover:text-ink"
                    }`}
                  >
                    {agent}
                  </button>
                );
              })}
            </div>
            <div className="mt-1 flex gap-1.5">
              <input
                type="text"
                value={customParticipant}
                onChange={(e) => setCustomParticipant(e.target.value)}
                placeholder="Add participant..."
                className="flex-1 rounded-md border border-line bg-canvas px-2.5 py-1 text-[12px] font-normal text-ink focus:border-accent focus:outline-none"
              />
              <button
                type="button"
                onClick={addCustom}
                className="rounded-md border border-line bg-raised px-2.5 py-1 text-[11.5px] font-medium text-ink hover:bg-surface"
              >
                Add
              </button>
            </div>
          </div>

          <label className="flex flex-col gap-1 text-[12px] font-medium text-ink">
            Agenda
            <textarea
              rows={3}
              value={agenda}
              onChange={(e) => setAgenda(e.target.value)}
              placeholder="State the concrete question, primary sources to verify, and decision needed."
              className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] font-normal text-ink focus:border-accent focus:outline-none"
            />
          </label>
        </div>

        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border border-line bg-raised px-3 py-1.5 text-[12px] font-medium text-ink hover:bg-surface"
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={creating || !topic.trim() || selected.length === 0}
            onClick={() => onSubmit(topic.trim(), selected, agenda.trim())}
            className="rounded-md bg-ink px-3.5 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90 disabled:opacity-50"
          >
            {creating ? "Creating..." : "Create Bounded Room"}
          </button>
        </div>
      </div>
    </div>
  );
}

export function BoardOpsPanel({ client }: { client: CoreClient | null }) {
  const projects = useProjects((s) => s.projects);
  const root = useBoard((s) => s.root);
  const snapshot = useBoard((s) => s.snapshot);
  const loading = useBoard((s) => s.loading);
  const busyCardId = useBoard((s) => s.busyCardId);
  const creatingMeeting = useBoard((s) => s.creatingMeeting);
  const error = useBoard((s) => s.error);
  const activeTab = useBoard((s) => s.activeTab);
  const agentFilter = useBoard((s) => s.agentFilter);
  const searchQuery = useBoard((s) => s.searchQuery);
  const selectedRoomId = useBoard((s) => s.selectedRoomId);

  const setRoot = useBoard((s) => s.setRoot);
  const setActiveTab = useBoard((s) => s.setActiveTab);
  const setAgentFilter = useBoard((s) => s.setAgentFilter);
  const setSearchQuery = useBoard((s) => s.setSearchQuery);
  const selectRoom = useBoard((s) => s.selectRoom);
  const loadSnapshot = useBoard((s) => s.loadSnapshot);
  const recordDecision = useBoard((s) => s.recordDecision);
  const callMeeting = useBoard((s) => s.callMeeting);

  const [draftRoot, setDraftRoot] = useState<string | null>(null);
  const [meetingModalParticipants, setMeetingModalParticipants] = useState<string[] | null>(null);
  const lastAutoRootRef = useRef<string | null>(null);
  const displayedRoot = draftRoot ?? root;

  // Auto-load once per root (or fall back to first registered project); never retry infinitely on error.
  useEffect(() => {
    if (!client || loading || error) return;
    if (root) {
      if (!snapshot && lastAutoRootRef.current !== root) {
        lastAutoRootRef.current = root;
        void loadSnapshot(client, root);
      }
      return;
    }
    const fallbackRoot = projects[0]?.root;
    if (fallbackRoot && lastAutoRootRef.current !== fallbackRoot) {
      lastAutoRootRef.current = fallbackRoot;
      setRoot(fallbackRoot);
      void loadSnapshot(client, fallbackRoot);
    }
  }, [client, root, snapshot, loading, error, projects, setRoot, loadSnapshot]);

  const handleBrowse = async () => {
    if (!client) return;
    const picked = await client.pickFolder();
    if (!picked) return;
    setDraftRoot(null);
    lastAutoRootRef.current = picked;
    void loadSnapshot(client, picked);
  };

  const handleLoad = () => {
    if (!client) return;
    const target = displayedRoot.trim();
    if (!target) return;
    setDraftRoot(null);
    lastAutoRootRef.current = target;
    void loadSnapshot(client, target);
  };

  const tabs: Array<{ id: BoardSubTab; label: string; Icon: typeof Kanban; badge?: number }> = [
    { id: "kanban", label: "Kanban Board", Icon: Kanban, badge: snapshot?.cards.length },
    { id: "flow", label: "Flow Graph", Icon: GitBranch, badge: snapshot?.edges.length },
    { id: "team", label: "Team & PIP Scorecard", Icon: Users, badge: snapshot?.agents.length },
    {
      id: "decisions",
      label: "Decisions & Meetings",
      Icon: MessageSquare,
      badge: snapshot?.decisions.length,
    },
    {
      id: "gpu-queue",
      label: "GPU Queue",
      Icon: Cpu,
    },
  ];

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-canvas p-4">
      <header className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div>
          <h1 className="text-[16px] font-semibold tracking-[-0.01em] text-ink">
            Live Board & Team Ops
          </h1>
          <p className="text-[12px] text-ink-3">
            {snapshot?.boardDir
              ? `Reading ${snapshot.boardDir} · ${snapshot.cards.length} cards`
              : "Point at any local workspace or Obsidian vault folder"}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <input
            type="text"
            value={displayedRoot}
            onChange={(e) => setDraftRoot(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") handleLoad();
            }}
            placeholder="/path/to/workspace-or-vault"
            aria-label="Workspace folder path"
            className="w-64 rounded-md border border-line bg-surface px-2.5 py-1.5 font-mono text-[11.5px] text-ink placeholder:text-ink-3 focus:border-accent focus:outline-none"
          />
          <button
            type="button"
            onClick={() => void handleBrowse()}
            className="inline-flex items-center gap-1 rounded-md border border-line bg-surface px-2.5 py-1.5 text-[12px] font-medium text-ink hover:bg-raised"
          >
            <FolderOpen size={13} />
            Browse
          </button>
          <button
            type="button"
            disabled={loading || !displayedRoot.trim()}
            onClick={handleLoad}
            className="inline-flex items-center gap-1 rounded-md bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas hover:opacity-90 disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
            Load
          </button>
        </div>
      </header>

      {error && (
        <div
          role="alert"
          className="mb-3 rounded-lg border border-bad/30 bg-bad-soft px-3 py-2 text-[12px] text-bad"
        >
          {error}
        </div>
      )}

      <nav
        role="tablist"
        aria-label="Board operations tabs"
        className="mb-3 flex flex-wrap gap-1 border-b border-line pb-2"
      >
        {tabs.map(({ id, label, Icon, badge }) => {
          const active = activeTab === id;
          return (
            <button
              key={id}
              role="tab"
              type="button"
              aria-selected={active}
              onClick={() => setActiveTab(id)}
              className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[12px] font-medium transition ${
                active
                  ? "bg-surface text-ink shadow-[0_0_0_1px_var(--line)]"
                  : "text-ink-3 hover:bg-raised hover:text-ink"
              }`}
            >
              <Icon size={13} className={active ? "text-accent" : ""} />
              {label}
              {badge !== undefined && (
                <span className="rounded-full bg-raised px-1.5 py-0.2 text-[10.5px] tabular-nums text-ink-2">
                  {badge}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      <div className="flex min-h-0 flex-1 flex-col">
        {activeTab === "kanban" && (
          <KanbanTab
            cards={snapshot?.cards ?? []}
            agentFilter={agentFilter}
            searchQuery={searchQuery}
            onAgentFilter={setAgentFilter}
            onSearchQuery={setSearchQuery}
            onOpenLink={(url) => {
              const safe = safeHttpUrl(url);
              if (safe) void client?.openLink(safe);
            }}
          />
        )}
        {activeTab === "flow" && (
          <FlowGraphTab cards={snapshot?.cards ?? []} edges={snapshot?.edges ?? []} />
        )}
        {activeTab === "team" && (
          <TeamScorecardTab
            agents={snapshot?.agents ?? []}
            onOpenMeetingModal={(participants) => setMeetingModalParticipants(participants)}
          />
        )}
        {activeTab === "decisions" && (
          <DecisionsAndMeetingsTab
            decisions={snapshot?.decisions ?? []}
            meetings={snapshot?.meetings ?? []}
            selectedRoomId={selectedRoomId}
            busyCardId={busyCardId}
            onSelectRoom={selectRoom}
            onDecide={(cardId, choice, note) => {
              if (!client) return;
              void recordDecision(client, cardId, choice, note);
            }}
          />
        )}
        {activeTab === "gpu-queue" && (
          <div className="min-h-0 flex-1 overflow-y-auto pb-4">
            <GpuKanbanPanel />
          </div>
        )}
      </div>

      {meetingModalParticipants !== null && (
        <CallMeetingModal
          knownAgents={(snapshot?.agents ?? []).map((a) => a.agent)}
          initialParticipants={meetingModalParticipants}
          creating={creatingMeeting}
          onClose={() => setMeetingModalParticipants(null)}
          onSubmit={(topic, participants, agenda) => {
            if (!client) return;
            void callMeeting(client, topic, participants, agenda).then((room) => {
              if (room) setMeetingModalParticipants(null);
            });
          }}
        />
      )}
    </div>
  );
}
