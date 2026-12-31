import {
  ArrowRight,
  Check,
  CircleAlert,
  Clock3,
  Coins,
  FileText,
  Filter,
  OctagonAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { useMemo, useState, type ReactNode } from "react";
import type { Approval, Escalation, StopReason } from "../core/types.gen";
import { useAgents } from "../hooks/useAgents";
import { useNow } from "../hooks/useNow";
import {
  buildAgents,
  formatElapsed,
  formatTokens,
  summarizeTeam,
  type AgentInfo,
  type AgentStatus,
  type AgentStep,
  type TeamSummary,
} from "../lib/agents";
import { jumpToApproval, revealInChat, scrollToTarget } from "../lib/jump";
import type { AgentRole } from "../lib/roles";
import type { ToolLabel } from "../lib/tools";
import { baseName } from "../lib/tree";
import type { Settled } from "../stores/approvals";
import type { Usage } from "../stores/chats";
import type { ChatLog } from "../stores/events";
import { useUi } from "../stores/ui";
import { RoleChip } from "./RoleChip";
import { CATEGORY_ICON } from "./ToolCallCard";
import { Spinner } from "./ui";

export const STATUS_TEXT: Record<AgentStatus, string> = {
  working: "Working",
  waiting: "Waiting for you",
  idle: "Idle",
  done: "Done",
  failed: "Failed",
};

/** Text color per state. Amber is only for "waiting for you". */
export const STATUS_TONE: Record<AgentStatus, string> = {
  working: "text-accent",
  waiting: "text-amber",
  idle: "text-ink-3",
  done: "text-ok",
  failed: "text-bad",
};

/** Scrolls the chat to an agent's group and flashes it. */
export function scrollToAgent(id: string): void {
  scrollToTarget({ kind: "agent", id });
}

/** The state glyph: spinner, amber dot, hollow dot, check, or cross. */
export function StatusGlyph({ status, size = 14 }: { status: AgentStatus; size?: number }) {
  const box = { width: size, height: size };
  switch (status) {
    case "working":
      return <Spinner size={size - 2} className="text-accent" />;
    case "waiting":
      return (
        <span style={box} className="flex shrink-0 items-center justify-center" aria-hidden>
          <span className="amber-dot h-2 w-2 rounded-full bg-amber-line" />
        </span>
      );
    case "idle":
      return (
        <span style={box} className="flex shrink-0 items-center justify-center" aria-hidden>
          <span className="h-2 w-2 rounded-full border-[1.5px] border-ink-3" />
        </span>
      );
    case "done":
      return <Check size={size - 1} strokeWidth={2.4} className="shrink-0 text-ok" aria-hidden />;
    case "failed":
      return <X size={size - 1} strokeWidth={2.4} className="shrink-0 text-bad" aria-hidden />;
  }
}

/** The state in a word or two, for the roster's right column. */
export function stateWord(a: AgentInfo): string {
  return STATUS_TEXT[a.status];
}

/** How long the agent has been in its state, or how long it ran. */
export function stateClock(a: AgentInfo, now: number): string {
  if (a.status === "done" || a.status === "failed") {
    if (a.startedAt === null || a.endedAt === null) return "";
    const d = formatElapsed(a.endedAt - a.startedAt);
    return a.status === "done" ? `in ${d}` : `after ${d}`;
  }
  return a.since === null ? "" : `for ${formatElapsed(now - a.since)}`;
}

export function ActionLine({ action, className = "" }: { action: ToolLabel; className?: string }) {
  return (
    <span className={`flex min-w-0 items-baseline gap-1.5 ${className}`}>
      <span className="shrink-0">{action.verb}</span>
      {action.target && (
        <code className="min-w-0 truncate font-mono text-[11px] text-ink">{action.target}</code>
      )}
      {action.stat && <span className="min-w-0 truncate">{action.stat}</span>}
    </span>
  );
}

function TeamHeader({ s, now }: { s: TeamSummary; now: number }) {
  const elapsed = s.startedAt !== null ? formatElapsed((s.endedAt ?? now) - s.startedAt) : "0s";
  const parts: Array<{ key: AgentStatus; n: number; bar: string }> = [
    { key: "waiting", n: s.waiting, bar: "bg-amber-line" },
    { key: "working", n: s.working, bar: "bg-accent" },
    { key: "idle", n: s.idle, bar: "bg-line-strong" },
    { key: "done", n: s.done, bar: "bg-ok" },
    { key: "failed", n: s.failed, bar: "bg-bad" },
  ];
  return (
    <section aria-label="Team" className="border-b border-line px-4 pt-3 pb-3">
      <div className="flex items-baseline gap-2">
        <span
          className="text-[13px] font-semibold tracking-[-0.01em] text-ink"
          data-testid="team-total"
        >
          {s.total} {s.total === 1 ? "agent" : "agents"}
        </span>
        <span className="flex-1" />
        <span className="inline-flex items-center gap-1 text-[11.5px] text-ink-3 tabular-nums">
          <Clock3 size={11} />
          <span data-testid="team-elapsed">{elapsed}</span>
        </span>
      </div>
      <div className="mt-2 flex h-1.5 gap-[2px] overflow-hidden rounded-full bg-raised" aria-hidden>
        {parts
          .filter((p) => p.n > 0)
          .map((p) => (
            <span key={p.key} className={p.bar} style={{ flexGrow: p.n }} />
          ))}
      </div>
      <dl className="mt-2 flex flex-wrap gap-x-3.5 gap-y-1 text-[11.5px] tabular-nums">
        {parts.map((p) => (
          <div
            key={p.key}
            className={`flex items-baseline gap-1 ${p.n === 0 ? "text-ink-3/70" : STATUS_TONE[p.key]}`}
          >
            <dd className="font-semibold" data-testid={`team-${p.key}`}>
              {p.n}
            </dd>
            <dt className={p.n === 0 ? "" : "text-ink-2"}>{STATUS_TEXT[p.key].toLowerCase()}</dt>
          </div>
        ))}
      </dl>
    </section>
  );
}

/** Waiting agents first, each one click from its approval (pattern 2). */
/** Scrolls to an escalation's decision card in the chat. */
export function jumpToEscalation(id: string): void {
  useUi.getState().focusApproval(id);
  revealInChat({ kind: "escalation", id });
}

function NeedsYou({
  agents,
  escalations = [],
  now,
}: {
  agents: AgentInfo[];
  escalations?: Escalation[];
  now: number;
}) {
  if (agents.length === 0 && escalations.length === 0) return null;
  return (
    <section
      aria-label="Needs you"
      className="border-b border-amber-line/50 bg-amber-soft/70 px-3 py-2.5"
    >
      <h3 className="mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-semibold tracking-[0.06em] text-amber uppercase">
        <CircleAlert size={12} />
        Needs you
      </h3>
      <ul className="space-y-1.5">
        {escalations.map((x) => (
          <li
            key={x.id}
            data-escalation={x.id}
            className="flex items-center gap-2.5 rounded-lg border border-decide-line bg-surface px-2.5 py-2"
          >
            <OctagonAlert size={14} className="shrink-0 text-decide" />
            <div className="min-w-0 flex-1">
              <p className="text-[11px] font-semibold text-decide">Needs a decision</p>
              <p className="line-clamp-2 text-[12.5px] leading-[1.35] font-medium text-ink">
                {x.title}
              </p>
            </div>
            <button
              type="button"
              onClick={() => jumpToEscalation(x.id)}
              className="inline-flex shrink-0 items-center gap-1 rounded-md bg-decide px-2.5 py-1 text-[11.5px] font-medium text-white dark:text-[#2a0f06] transition hover:opacity-90"
            >
              Decide
              <ArrowRight size={11} />
            </button>
          </li>
        ))}
        {agents.map((a) => (
          <li
            key={a.id}
            className="flex items-center gap-2.5 rounded-lg border border-amber-line/70 bg-surface px-2.5 py-2"
          >
            <div className="min-w-0 flex-1">
              <p className="line-clamp-2 text-[12.5px] leading-[1.35] font-medium text-ink">
                {a.name}
              </p>
              <ActionLine action={a.action} className="mt-0.5 text-[11.5px] text-ink-2" />
            </div>
            <span className="shrink-0 text-[11px] text-amber tabular-nums">
              {a.since !== null ? formatElapsed(now - a.since) : ""}
            </span>
            <button
              type="button"
              onClick={() => a.pendingApprovalId && jumpToApproval(a.pendingApprovalId)}
              className="inline-flex shrink-0 items-center gap-1 rounded-md bg-ink px-2.5 py-1 text-[11.5px] font-medium text-canvas transition hover:opacity-90"
            >
              Review
              <ArrowRight size={11} />
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

function stepDuration(s: AgentStep, now: number): string {
  return formatElapsed((s.endedAt ?? now) - s.startedAt);
}

const STEP_DOT: Record<string, string> = {
  waiting: "bg-amber-line ring-amber-line/40",
  failed: "bg-bad ring-bad/25",
  completed: "bg-ok ring-ok/20",
  live: "bg-accent ring-accent/25",
};

function Timeline({ steps, now }: { steps: AgentStep[]; now: number }) {
  const [all, setAll] = useState(false);
  const shown = all ? steps : steps.slice(-6);
  const hidden = steps.length - shown.length;
  if (steps.length === 0) return <p className="text-[11.5px] text-ink-3">No steps yet.</p>;
  return (
    <div>
      {hidden > 0 && (
        <button
          type="button"
          onClick={() => setAll(true)}
          className="mb-1 ml-[18px] text-[11px] text-ink-3 underline-offset-2 hover:text-ink hover:underline"
        >
          Show {hidden} earlier {hidden === 1 ? "step" : "steps"}
        </button>
      )}
      <ol aria-label="Steps" className="relative">
        <span aria-hidden className="absolute top-2 bottom-2 left-[5px] w-px bg-line-strong/70" />
        {shown.map((s) => {
          const key = s.waiting
            ? "waiting"
            : s.status === "failed"
              ? "failed"
              : s.status === "completed"
                ? "completed"
                : "live";
          const Icon = CATEGORY_ICON[s.category];
          return (
            <li
              key={s.id}
              className="relative flex items-center gap-2 py-[3px] pl-[18px] text-[11.5px]"
            >
              <span
                aria-hidden
                className={`absolute left-[2px] h-[7px] w-[7px] rounded-full ring-2 ${STEP_DOT[key]}`}
              />
              <Icon size={11} className="shrink-0 text-ink-3" />
              <button
                type="button"
                onClick={() => revealInChat({ kind: "tool", id: s.id })}
                className={`flex min-w-0 flex-1 items-baseline gap-1.5 text-left hover:text-ink ${s.waiting ? "text-amber" : "text-ink-2"}`}
              >
                <ActionLine action={s.label} />
              </button>
              <span className="shrink-0 text-[10.5px] text-ink-3 tabular-nums">
                {s.waiting ? "waiting" : stepDuration(s, now)}
              </span>
            </li>
          );
        })}
      </ol>
    </div>
  );
}

function Section({
  title,
  icon,
  children,
}: {
  title: string;
  icon: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="pt-2.5">
      <h4 className="mb-1 flex items-center gap-1.5 text-[10.5px] font-semibold tracking-[0.07em] text-ink-3 uppercase">
        {icon}
        {title}
      </h4>
      {children}
    </div>
  );
}

function Details({ a, now }: { a: AgentInfo; now: number }) {
  const mine = a.approvals.filter((x) => x.by !== "policy");
  const auto = a.approvals.length - mine.length;
  return (
    <div className="mt-1 border-t border-line px-3 pb-3" data-testid={`details-${a.id}`}>
      <Section title="Steps" icon={<Clock3 size={10.5} />}>
        <Timeline steps={a.steps} now={now} />
      </Section>
      {a.files.length > 0 && (
        <Section title={`Files changed (${a.files.length})`} icon={<FileText size={10.5} />}>
          <ul className="flex flex-wrap gap-1">
            {a.files.map((f) => (
              <li
                key={f}
                title={f}
                className="rounded bg-raised px-1.5 py-px font-mono text-[10.5px] text-ink-2"
              >
                {baseName(f)}
              </li>
            ))}
          </ul>
        </Section>
      )}
      {(mine.length > 0 || auto > 0) && (
        <Section title="Approvals" icon={<ShieldCheck size={10.5} />}>
          <ul className="space-y-0.5 text-[11.5px]">
            {mine.map((x) => (
              <li key={x.toolCallId} className="flex min-w-0 items-baseline gap-1.5">
                <span
                  className={`shrink-0 ${x.state === "pending" ? "font-medium text-amber" : x.state === "denied" ? "text-bad" : "text-ink-2"}`}
                >
                  {x.state === "pending"
                    ? "Waiting:"
                    : x.state === "denied"
                      ? "Denied:"
                      : "Allowed:"}
                </span>
                <code className="min-w-0 truncate font-mono text-[10.5px] text-ink">
                  {x.summary}
                </code>
              </li>
            ))}
            {auto > 0 && <li className="text-ink-3">{auto} auto-approved by policy</li>}
          </ul>
        </Section>
      )}
      {a.tokens && (
        <Section title="Tokens" icon={<Coins size={10.5} />}>
          <div className="flex items-center gap-2 text-[11.5px] text-ink-2 tabular-nums">
            <span>
              Context {formatTokens(a.tokens.used)} of {formatTokens(a.tokens.size)}
            </span>
            <span className="h-1 flex-1 overflow-hidden rounded-full bg-raised">
              <span
                className="block h-full rounded-full bg-ink-3"
                style={{
                  width: `${Math.min(100, (a.tokens.used / Math.max(1, a.tokens.size)) * 100)}%`,
                }}
              />
            </span>
          </div>
          <p className="mt-0.5 text-[10.5px] text-ink-3">
            Subagents report no token use of their own yet.
          </p>
        </Section>
      )}
    </div>
  );
}

function AgentRow({
  a,
  now,
  selected,
  compact,
  flat = false,
  onSelect,
}: {
  a: AgentInfo;
  now: number;
  selected: boolean;
  compact: boolean;
  /** A role filter is on: rows lose their nesting. */
  flat?: boolean;
  onSelect(): void;
}) {
  const files = a.files.map(baseName);
  const quiet = a.status === "done" || a.status === "idle";
  const depth = flat ? 0 : a.depth;
  return (
    <li className="relative" style={{ paddingLeft: `${depth * 14}px` }} data-role-row={a.role}>
      {depth > 0 && (
        <span
          aria-hidden
          className="absolute top-0 h-[22px] w-[9px] rounded-bl-md border-b border-l border-line-strong"
          style={{ left: `${depth * 14 - 9}px` }}
        />
      )}
      <div
        className={`overflow-hidden rounded-lg border transition ${
          a.status === "waiting"
            ? "border-amber-line bg-surface"
            : selected
              ? "border-line-strong bg-surface shadow-[0_1px_2px_rgb(40_30_10/6%)]"
              : "border-transparent hover:border-line hover:bg-surface/70"
        }`}
      >
        <button
          type="button"
          data-agent={a.id}
          aria-expanded={compact ? undefined : selected}
          onClick={() => {
            onSelect();
            scrollToAgent(a.id);
          }}
          className={`flex w-full items-start gap-2.5 px-3 text-left ${compact ? "py-1.5" : "py-2"}`}
        >
          <span className="mt-[2px]">
            <StatusGlyph status={a.status} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="flex items-start gap-3">
              <span className="min-w-0 flex-1">
                <span className={`flex items-center gap-1.5 ${compact ? "" : "mb-0.5"}`}>
                  <RoleChip role={a.role} size="sm" />
                  {a.escalationId && (
                    <span className="inline-flex items-center gap-1 rounded-full bg-decide px-1.5 text-[10px] leading-[16px] font-semibold whitespace-nowrap text-white dark:text-[#2a0f06]">
                      <OctagonAlert size={9.5} aria-hidden />
                      Needs a decision
                    </span>
                  )}
                </span>
                <span
                  className={`block text-[12.5px] leading-[1.35] font-medium ${compact ? "truncate" : "line-clamp-2"} ${quiet ? "text-ink-2" : "text-ink"}`}
                  title={a.name}
                >
                  {a.name}
                </span>
              </span>
              <span
                className={`flex shrink-0 items-end text-[11px] leading-[1.35] tabular-nums ${compact ? "flex-row gap-1" : "flex-col"} ${STATUS_TONE[a.status]}`}
              >
                <span className="font-medium">{stateWord(a)}</span>
                <span className="text-[10.5px] opacity-80">{stateClock(a, now)}</span>
              </span>
            </span>
            <ActionLine
              action={a.action}
              className={`${compact ? "-mt-0.5" : "mt-1"} text-[11.5px] text-ink-2`}
            />
            <span
              className={`mt-1 items-center gap-1.5 text-[10.5px] text-ink-3 tabular-nums ${compact ? "hidden" : "flex"}`}
            >
              <span className="shrink-0 whitespace-nowrap">
                {a.toolCount} {a.toolCount === 1 ? "tool call" : "tool calls"}
              </span>
              {files.length > 0 && (
                <>
                  <span aria-hidden>·</span>
                  <span className="truncate font-mono">
                    {files.slice(0, 2).join(", ")}
                    {files.length > 2 ? ` +${files.length - 2}` : ""}
                  </span>
                </>
              )}
              {a.tokens && (
                <>
                  <span aria-hidden>·</span>
                  <span className="shrink-0">{formatTokens(a.tokens.used)} tokens</span>
                </>
              )}
            </span>
          </span>
        </button>
        {selected && !compact && <Details a={a} now={now} />}
      </div>
    </li>
  );
}

export interface AgentsPanelProps {
  chatId?: string | null;
  log: ChatLog;
  pending: Approval[];
  running: boolean;
  requestedAt?: Record<string, number>;
  settled?: Record<string, Settled>;
  usage?: Usage;
  turnStartedAt?: number;
  lastStop?: StopReason;
}

/** The default selection: a waiting agent, else a working subagent, else the main agent. */
export function defaultAgent(agents: AgentInfo[]): string | null {
  return (
    agents.find((a) => a.status === "waiting")?.id ??
    agents.find((a) => a.status === "working" && a.depth > 0)?.id ??
    agents[0]?.id ??
    null
  );
}

/** Agents tab v2 (spec 10.6): team header, Needs you, then the roster nested by parent. */
/** Roles present in the team, with how many agents hold each, Lead first. */
export function rolesIn(agents: AgentInfo[]): Array<{ role: AgentRole; count: number }> {
  const counts = new Map<AgentRole, number>();
  for (const a of agents) counts.set(a.role, (counts.get(a.role) ?? 0) + 1);
  return [...counts.entries()].map(([role, count]) => ({ role, count }));
}

/** Filters the roster to one role. "All" shows the whole team, nested. */
function RoleFilter({
  agents,
  value,
  onChange,
}: {
  agents: AgentInfo[];
  value: AgentRole | null;
  onChange(role: AgentRole | null): void;
}) {
  const roles = rolesIn(agents);
  if (roles.length < 2) return null;
  const chip = (on: boolean) =>
    `inline-flex items-center gap-1 rounded-full border px-2 py-px text-[11px] font-medium whitespace-nowrap transition ${
      on
        ? "border-ink bg-ink text-canvas"
        : "border-line-strong bg-surface text-ink-2 hover:border-ink-3 hover:text-ink"
    }`;
  return (
    <div
      role="radiogroup"
      aria-label="Filter by role"
      className="flex flex-wrap items-center gap-1 border-b border-line px-3 py-2"
    >
      <Filter size={11} className="mr-0.5 text-ink-3" aria-hidden />
      <button
        type="button"
        role="radio"
        aria-checked={value === null}
        onClick={() => onChange(null)}
        className={chip(value === null)}
      >
        All roles
      </button>
      {roles.map(({ role, count }) => (
        <button
          key={role}
          type="button"
          role="radio"
          aria-checked={value === role}
          onClick={() => onChange(value === role ? null : role)}
          className={chip(value === role)}
        >
          {role}
          <span className="tabular-nums opacity-60">{count}</span>
        </button>
      ))}
    </div>
  );
}

export function AgentRoster({
  agents,
  summary,
  escalations = [],
  compact = false,
}: {
  agents: AgentInfo[];
  summary: TeamSummary;
  escalations?: Escalation[];
  /** Code mode keeps the roster always visible, so rows stay one block each with no details. */
  compact?: boolean;
}) {
  const now = useNow(1000);
  const chosen = useUi((s) => s.selectedAgent);
  const selectAgent = useUi((s) => s.selectAgent);
  const [roleFilter, setRoleFilter] = useState<AgentRole | null>(null);
  const role = roleFilter && agents.some((a) => a.role === roleFilter) ? roleFilter : null;
  const shown = role ? agents.filter((a) => a.role === role) : agents;
  const selected = chosen && agents.some((a) => a.id === chosen) ? chosen : defaultAgent(agents);
  if (agents.length === 0) {
    return (
      <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">No agents in this chat yet.</p>
    );
  }
  return (
    <div className="flex flex-col">
      <TeamHeader s={summary} now={now} />
      <NeedsYou
        agents={agents.filter((a) => a.status === "waiting")}
        escalations={escalations}
        now={now}
      />
      {!compact && <RoleFilter agents={agents} value={role} onChange={setRoleFilter} />}
      <ul aria-label="Agents" className="space-y-1 px-2 py-2.5">
        {shown.map((a) => (
          <AgentRow
            key={a.id}
            a={a}
            now={now}
            selected={selected === a.id}
            compact={compact}
            flat={role !== null}
            onSelect={() => selectAgent(a.id)}
          />
        ))}
      </ul>
    </div>
  );
}

/** The roster from explicit props (tests and previews). */
export function AgentsPanel({ log, pending, running, ...rest }: AgentsPanelProps) {
  const team = useMemo(() => {
    const agents = buildAgents(log, { pending, running, ...rest });
    return { agents, summary: summarizeTeam(agents, running) };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    log,
    pending,
    running,
    rest.chatId,
    rest.requestedAt,
    rest.settled,
    rest.usage,
    rest.turnStartedAt,
    rest.lastStop,
  ]);
  return <AgentRoster agents={team.agents} summary={team.summary} />;
}

/** The roster of a chat, from the shared stores. */
export function ChatAgents({ chatId }: { chatId: string | null }) {
  const { agents, summary, escalations } = useAgents(chatId);
  return <AgentRoster agents={agents} summary={summary} escalations={escalations} />;
}
