import {
  ArrowUpRight,
  CheckCircle2,
  Copy,
  Hourglass,
  LampDesk,
  OctagonAlert,
  RefreshCw,
  ShieldAlert,
  Sparkles,
} from "lucide-react";
import { useMemo, useState, type ReactNode } from "react";
import type { CoreClient } from "../core/client";
import type { ApprovalOption, MorningDigest } from "../core/types.gen";
import { useNow } from "../hooks/useNow";
import { agentLabel, agentRoleOf } from "../lib/agents";
import type { AgentRole } from "../lib/roles";
import { currentStep, formatWait, stalledText, waitingItems, type WaitItem } from "../lib/waiting";
import { useApprovals } from "../stores/approvals";
import { useChats } from "../stores/chats";
import { useEvents } from "../stores/events";
import { useProjects } from "../stores/projects";
import { useUi, type DeskTab } from "../stores/ui";
import { ApprovalCard } from "./ApprovalCard";
import { EgressPrompt as EgressCard, SpendPause, submitEgressAnswer } from "./EgressPrompt";
import { EscalationCard } from "./EscalationCard";
import { RoleChip } from "./RoleChip";
import {
  DeskAgents,
  DeskImprovements,
  DeskPeriod,
  DeskUpdates,
  formatProbationCountdown,
  GlanceStrip,
} from "./desk/DeskTabs";
import { Spinner } from "./ui";

/** Every pending item across all projects and chats, subagents included. */
export function useWaitingItems(): WaitItem[] {
  const queues = useApprovals((s) => s.queues);
  const requestedAt = useApprovals((s) => s.requestedAt);
  const egress = useApprovals((s) => s.egress);
  const spendPause = useApprovals((s) => s.spendPause);
  const escalations = useApprovals((s) => s.escalations);
  return useMemo(
    () => waitingItems(queues, requestedAt, egress, spendPause, escalations),
    [queues, requestedAt, egress, spendPause, escalations],
  );
}

function Meta({ children }: { children: ReactNode }) {
  return (
    <div className="mb-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-[12px] text-ink-3">
      {children}
    </div>
  );
}

function Sep() {
  return <span className="text-line-strong">/</span>;
}

/** The egress card is the real EgressPrompt (spec 10.2), with "Allow once". */
export { EgressPrompt as EgressCard } from "./EgressPrompt";

export interface WaitingViewProps {
  client: CoreClient | null;
  onOpenChat(chatId: string): void;
}

/**
 * The Desk's Needs you list (spec 10.5): every approval, egress request, and spend
 * pause across all projects and chats, oldest first, answerable in place.
 * Below it, every chat with a live turn and what it is doing now.
 */
/** Needs you and Running: the old "Waiting for you" list, with the same rules (spec 10.5). */
export function NeedsYouAndRunning({ client, onOpenChat }: WaitingViewProps) {
  const items = useWaitingItems();
  const now = useNow(1000);
  const chats = useChats((s) => s.chats);
  const running = useChats((s) => s.running);
  const lastEvent = useChats((s) => s.lastEvent);
  const logs = useEvents((s) => s.logs);
  const projects = useProjects((s) => s.projects);
  const dropEgress = useApprovals((s) => s.dropEgress);
  const setSpendPause = useApprovals((s) => s.setSpendPause);

  const projectOf = (chatId: string) => projects.find((p) => p.id === chats[chatId]?.projectId);
  const projectName = (chatId: string) => projectOf(chatId)?.name ?? "";
  const live = Object.values(chats)
    .filter((c) => running[c.id])
    .sort((a, b) => (lastEvent[a.id] ?? 0) - (lastEvent[b.id] ?? 0));

  const chatLink = (chatId: string) => (
    <button
      type="button"
      onClick={() => onOpenChat(chatId)}
      className="inline-flex items-center gap-0.5 font-medium text-ink hover:text-accent"
    >
      {chats[chatId]?.title ?? chatId}
      <ArrowUpRight size={12} />
    </button>
  );

  return (
    <>
      <section aria-label="Needs you">
        <header className="mb-3 flex items-center gap-2">
          <h2 className="text-[14px] font-semibold tracking-[-0.01em]">Needs you</h2>
          <span
            data-testid="needs-count"
            className="rounded-full bg-amber-soft px-2 text-[12px] font-semibold text-amber tabular-nums"
          >
            {items.length}
          </span>
          <span className="ml-auto text-[12px] text-ink-3">Oldest first</span>
        </header>

        {items.length === 0 && (
          <p className="rounded-xl border border-dashed border-line-strong px-4 py-8 text-center text-[13px] text-ink-3">
            Nothing is waiting on you.
          </p>
        )}

        <ol className="space-y-6" aria-label="Waiting items">
          {items.map((item) => (
            <li key={item.key} className="anim-rise">
              {item.kind === "approval" && (
                <>
                  <Meta>
                    <span>{projectName(item.chatId)}</span>
                    <Sep />
                    {chatLink(item.chatId)}
                    <Sep />
                    <RoleChip
                      role={agentRoleOf(logs[item.chatId], item.approval.sessionId)}
                      size="sm"
                    />
                    <span data-agent-label="" className="max-w-[260px] truncate">
                      {agentLabel(logs[item.chatId], item.approval.sessionId)}
                    </span>
                    <span className="ml-auto inline-flex items-center gap-1 tabular-nums">
                      <Hourglass size={11} />
                      Waiting {formatWait(now - item.at)}
                    </span>
                  </Meta>
                  <ApprovalCard
                    approval={item.approval}
                    position={item.position}
                    queueLength={item.queueLength}
                    root={projectOf(item.chatId)?.root ?? null}
                    scope="card"
                    onAnswer={(option: ApprovalOption) =>
                      client?.answerApproval(item.chatId, item.approval.id, option.id)
                    }
                  />
                </>
              )}
              {item.kind === "egress" && (
                <>
                  <Meta>
                    <span>{projectName(item.chatId)}</span>
                    <Sep />
                    {chatLink(item.chatId)}
                    <span className="ml-auto inline-flex items-center gap-1 tabular-nums">
                      <Hourglass size={11} />
                      Waiting {formatWait(now - item.at)}
                    </span>
                  </Meta>
                  <EgressCard
                    {...item.request}
                    cwd={
                      (item.request.toolCallId
                        ? logs[item.chatId]?.tools[item.request.toolCallId]?.call.workingDir
                        : undefined) ?? projectOf(item.chatId)?.root
                    }
                    onAnswer={(a) =>
                      submitEgressAnswer(client, item.request.requestId, a, dropEgress)
                    }
                  />
                </>
              )}
              {item.kind === "escalation" && (
                <>
                  <Meta>
                    <span className="inline-flex items-center gap-1 font-semibold text-decide">
                      <OctagonAlert size={12} />
                      Decision
                    </span>
                    <Sep />
                    <span>{projectName(item.chatId)}</span>
                    <Sep />
                    {chatLink(item.chatId)}
                    <Sep />
                    <RoleChip role={item.item.escalation.agent.role as AgentRole} size="sm" />
                    <span
                      data-agent-label=""
                      className="max-w-[260px] truncate"
                      title={agentLabel(logs[item.chatId], item.item.escalation.agent.sessionId)}
                    >
                      {agentLabel(logs[item.chatId], item.item.escalation.agent.sessionId)}
                    </span>
                    <span className="ml-auto inline-flex items-center gap-1 tabular-nums">
                      <Hourglass size={11} />
                      Waiting {formatWait(now - item.at)}
                    </span>
                  </Meta>
                  <EscalationCard
                    escalation={item.item.escalation}
                    root={projectOf(item.chatId)?.root ?? null}
                    onAnswer={(kind, text) =>
                      client?.answerEscalation(item.chatId, item.item.escalation.id, kind, text)
                    }
                  />
                </>
              )}
              {item.kind === "spend" && (
                <>
                  <Meta>
                    <span>All projects</span>
                    <span className="ml-auto inline-flex items-center gap-1 tabular-nums">
                      <Hourglass size={11} />
                      Waiting {formatWait(now - item.at)}
                    </span>
                  </Meta>
                  <SpendPause
                    requests={item.pause.requests}
                    window={item.pause.window}
                    onAnswer={(resume) => {
                      void client?.answerSpendPause(resume);
                      setSpendPause(null);
                    }}
                  />
                </>
              )}
            </li>
          ))}
        </ol>
      </section>

      <section className="mt-10" aria-label="Running">
        <h2 className="label-caps mb-2.5">Running</h2>
        {live.length === 0 ? (
          <p className="text-[12.5px] text-ink-3">No chat has a live turn.</p>
        ) : (
          <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface">
            {live.map((c) => {
              const waiting = items.some((i) => i.kind !== "spend" && i.chatId === c.id);
              // A chat blocked on the user is waiting, not stalled.
              const stalled = waiting ? null : stalledText(now, lastEvent[c.id]);
              return (
                <li key={c.id}>
                  <button
                    type="button"
                    onClick={() => onOpenChat(c.id)}
                    className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-sunken"
                  >
                    <Spinner size={12} className={stalled ? "text-amber" : "text-accent"} />
                    <span className="w-40 shrink-0 truncate text-[12.5px] font-medium text-ink">
                      {c.title}
                    </span>
                    <span className="w-24 shrink-0 truncate text-[11.5px] text-ink-3">
                      {projectName(c.id)}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-ink-2">
                      {currentStep(logs[c.id])}
                    </span>
                    {stalled ? (
                      <span className="shrink-0 rounded-full bg-amber-soft px-2 py-px text-[11px] font-medium text-amber">
                        {stalled}
                      </span>
                    ) : waiting ? (
                      <span className="shrink-0 text-[11px] text-amber">Waiting for you</span>
                    ) : null}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </>
  );
}

const DESK_TABS: Array<{ id: DeskTab; label: string }> = [
  { id: "home", label: "Home" },
  { id: "morning", label: "Morning Digest" },
  { id: "today", label: "Today" },
  { id: "week", label: "This week" },
  { id: "agents", label: "Agents" },
  { id: "improvements", label: "Improvements" },
  { id: "updates", label: "Updates" },
];

/**
 * 5-Minute Morning Executive Surface (RFC-1 Section 6.5, Ticket L5).
 * Displays all 5 deterministic morning cards: Verified Ships, Blocked Escalations,
 * 24h Quota Curve, Probation Decisions, and Ship-Receipt Drafts (`pending_review`).
 */
export function MorningDigestView({
  client = null,
  initialDigest = null,
  nowMs,
}: {
  client?: CoreClient | null;
  initialDigest?: MorningDigest | null;
  nowMs?: number;
}) {
  const [renderedAtMs] = useState(() => Date.now());
  const effectiveNowMs = nowMs ?? renderedAtMs;
  const [loadedDigest, setLoadedDigest] = useState<MorningDigest | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const digest = loadedDigest ?? initialDigest;

  const refresh = async () => {
    if (!client || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await client.morningDigestGet();
      setLoadedDigest(res.digest);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const copyDraft = async (id: string, text: string) => {
    try {
      await navigator.clipboard?.writeText(text);
    } catch {
      // Clipboard may be unavailable in headless environments.
    }
    setCopiedId(id);
    window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
  };

  if (!digest) {
    return (
      <section aria-label="Morning Digest" className="space-y-4">
        <div className="rounded-xl border border-dashed border-line-strong px-6 py-10 text-center">
          <p className="text-[14px] font-semibold text-ink">5-Minute Morning Digest</p>
          <p className="mt-1 text-[12.5px] text-ink-3">
            Deterministic overnight rollup of verified ships, escalations, 24h quota curve,
            probation rules, and pending ship-receipt drafts.
          </p>
          {error && (
            <p role="alert" className="mt-2 text-[12px] text-bad">
              {error}
            </p>
          )}
          {client && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void refresh()}
              className="mt-4 inline-flex items-center gap-1.5 rounded-lg bg-ink px-3.5 py-1.5 text-[12px] font-medium text-canvas disabled:opacity-50"
            >
              <RefreshCw size={12} />
              {busy ? "Loading digest..." : "Load Morning Digest"}
            </button>
          )}
        </div>
      </section>
    );
  }

  const dailyPct = Number.isFinite(digest.quota.dailyPct) ? digest.quota.dailyPct : 0;
  const weeklyPct = Number.isFinite(digest.quota.weeklyPct) ? digest.quota.weeklyPct : 0;
  const monthlyPct = Number.isFinite(digest.quota.monthlyPct) ? digest.quota.monthlyPct : 0;
  const spendUsd = Number.isFinite(digest.quota.unbudgetedSpendUsdCents)
    ? (digest.quota.unbudgetedSpendUsdCents / 100).toFixed(2)
    : "0.00";
  const totalFrontier = digest.quota.curve24h.reduce(
    (sum, p) => sum + (Number.isFinite(p.frontierStages) ? p.frontierStages : 0),
    0,
  );
  const totalLocal = digest.quota.curve24h.reduce(
    (sum, p) => sum + (Number.isFinite(p.localStages) ? p.localStages : 0),
    0,
  );
  const total429 = digest.quota.curve24h.reduce(
    (sum, p) => sum + (Number.isFinite(p.throttled429) ? p.throttled429 : 0),
    0,
  );

  return (
    <div aria-label="Morning Digest" className="space-y-5">
      <header className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface px-4 py-3">
        <div>
          <p className="text-[13.5px] font-semibold text-ink">Morning Digest · {digest.date}</p>
          <p className="mt-0.5 text-[12px] text-ink-2">{digest.narrative}</p>
        </div>
        {client && (
          <button
            type="button"
            disabled={busy}
            onClick={() => void refresh()}
            className="inline-flex items-center gap-1 rounded-lg border border-line-strong bg-canvas px-2.5 py-1 text-[12px] font-medium hover:border-ink-3 disabled:opacity-50"
          >
            <RefreshCw size={11} />
            Refresh
          </button>
        )}
      </header>
      {error && (
        <p role="alert" className="text-[12px] text-bad">
          {error}
        </p>
      )}

      {/* Card 1: Verified Ships */}
      <section
        aria-label="Verified Ships"
        className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
      >
        <div className="flex items-center justify-between">
          <h2 className="inline-flex items-center gap-1.5 text-[13px] font-semibold text-ink">
            <CheckCircle2 size={14} className="text-ok" />
            Verified Ships ({digest.verifiedShips.length})
          </h2>
          <span className="text-[11px] text-ink-3">Diff + revert ready</span>
        </div>
        {digest.verifiedShips.length === 0 ? (
          <p className="mt-2 text-[12px] text-ink-3">No verified ships recorded for this day.</p>
        ) : (
          <ul className="mt-3 space-y-2">
            {digest.verifiedShips.map((ship) => (
              <li
                key={`${ship.projectId}-${ship.itemId}`}
                className="flex flex-wrap items-baseline justify-between gap-2 rounded-lg border border-line bg-canvas px-3 py-2"
              >
                <div>
                  <span className="text-[12.5px] font-medium text-ink">{ship.title}</span>
                  <p className="text-[11.5px] text-ink-2">{ship.summary}</p>
                </div>
                {ship.commitSha && (
                  <code className="rounded bg-raised px-1.5 py-0.5 font-mono text-[11px] text-ink-2">
                    {ship.commitSha}
                  </code>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      {/* Card 2: Blocked Escalations */}
      <section
        aria-label="Blocked Escalations"
        className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
      >
        <h2 className="inline-flex items-center gap-1.5 text-[13px] font-semibold text-ink">
          <ShieldAlert size={14} className="text-amber" />
          Blocked Escalations ({digest.blockedEscalations.length})
        </h2>
        {digest.blockedEscalations.length === 0 ? (
          <p className="mt-2 text-[12px] text-ink-3">Zero blocked escalations overnight.</p>
        ) : (
          <ul className="mt-3 space-y-2">
            {digest.blockedEscalations.map((esc) => (
              <li
                key={`${esc.projectId}-${esc.itemId}`}
                className="rounded-lg border border-amber-line bg-amber-soft/40 px-3 py-2"
              >
                <div className="flex items-center gap-2 text-[12px]">
                  <span className="font-mono font-semibold text-ink">{esc.itemId}</span>
                  <span className="rounded-full bg-surface px-2 py-0.5 text-[10.5px] text-ink-2">
                    {esc.stage}
                  </span>
                </div>
                <p className="mt-1 text-[12px] text-ink-2">{esc.reason}</p>
              </li>
            ))}
          </ul>
        )}
      </section>

      {/* Card 3: 24h Quota Curve */}
      <section
        aria-label="24h Quota Curve"
        className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-[13px] font-semibold text-ink">24h Quota Curve</h2>
          <span className="rounded-full bg-ok-soft px-2 py-0.5 text-[11px] font-semibold text-ok">
            ${spendUsd} unbudgeted spend · {digest.quota.billingMode}
          </span>
        </div>
        <div className="mt-2.5 grid grid-cols-3 gap-2 text-[12px] tabular-nums">
          <div className="rounded-lg bg-canvas px-3 py-2">
            <span className="text-ink-3">Daily burn</span>
            <p className="font-semibold text-ink">{dailyPct}%</p>
          </div>
          <div className="rounded-lg bg-canvas px-3 py-2">
            <span className="text-ink-3">Weekly burn</span>
            <p className="font-semibold text-ink">{weeklyPct}%</p>
          </div>
          <div className="rounded-lg bg-canvas px-3 py-2">
            <span className="text-ink-3">Monthly burn</span>
            <p className="font-semibold text-ink">{monthlyPct}%</p>
          </div>
        </div>
        <p className="mt-2 text-[11.5px] text-ink-3 tabular-nums">
          24h stages: {totalFrontier} frontier · {totalLocal} local Ollama · {total429} HTTP 429
          sleeps
        </p>
      </section>

      {/* Card 4: Probation Decisions */}
      <section
        aria-label="Probation Decisions"
        className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
      >
        <h2 className="text-[13px] font-semibold text-ink">
          Probation Decisions ({digest.probationDecisions.length})
        </h2>
        {digest.probationDecisions.length === 0 ? (
          <p className="mt-2 text-[12px] text-ink-3">No candidate rules in probation.</p>
        ) : (
          <ul className="mt-3 space-y-2">
            {digest.probationDecisions.map((rule) => (
              <li
                key={rule.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-canvas px-3 py-2 text-[12px]"
              >
                <span className="font-medium text-ink">{rule.ruleText}</span>
                <span className="rounded-full bg-raised px-2 py-0.5 text-[11px] text-ink-2 tabular-nums">
                  {rule.status} · {formatProbationCountdown(rule.createdAtMs, effectiveNowMs)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>

      {/* Card 5: Ship-Receipt Drafts */}
      <section
        aria-label="Ship-Receipt Drafts"
        className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/4%)]"
      >
        <div className="flex items-center justify-between">
          <h2 className="inline-flex items-center gap-1.5 text-[13px] font-semibold text-ink">
            <Sparkles size={14} className="text-accent" />
            Ship-Receipt Drafts ({digest.shipReceiptDrafts.length})
          </h2>
          <span className="text-[11px] text-ink-3">Pending human review only</span>
        </div>
        {digest.shipReceiptDrafts.length === 0 ? (
          <p className="mt-2 text-[12px] text-ink-3">No ship-receipt drafts staged yet.</p>
        ) : (
          <ul className="mt-3 space-y-2">
            {digest.shipReceiptDrafts.map((draft) => {
              const fullText = `${draft.hook}\n\n${draft.body}`;
              return (
                <li key={draft.id} className="rounded-lg border border-line bg-canvas px-3 py-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="rounded-full bg-amber-soft px-2 py-0.5 text-[10.5px] font-semibold text-amber">
                      {draft.status}
                    </span>
                    <button
                      type="button"
                      onClick={() => void copyDraft(draft.id, fullText)}
                      className="inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-0.5 text-[11px] font-medium hover:border-ink-3"
                    >
                      <Copy size={11} />
                      {copiedId === draft.id ? "Copied" : "Copy draft"}
                    </button>
                  </div>
                  <p className="mt-1.5 text-[12.5px] font-medium text-ink">{draft.hook}</p>
                  <p className="mt-0.5 text-[12px] text-ink-2">{draft.body}</p>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}

/**
 * The Executive Desk (founder, round 3: "the function our users step into when
 * orchestrating agents and multiple workflows"). Home holds what needs the user
 * and what is running, with today at a glance. The other tabs hold the daily
 * and weekly reports, agent insights, improvements, and update drafts (spec 10.5, 10.7).
 */
export function ExecutiveDesk({ client, onOpenChat }: WaitingViewProps) {
  const tab = useUi((s) => s.deskTab);
  const setTab = useUi((s) => s.setDeskTab);
  const count = useWaitingItems().length;
  const today = new Date().toLocaleDateString("en-US", {
    weekday: "long",
    day: "numeric",
    month: "long",
  });
  return (
    <div className="min-h-0 flex-1 overflow-y-auto" aria-label="Executive Desk">
      <div className="sticky top-0 z-10 border-b border-line bg-canvas/95 backdrop-blur">
        <div className="mx-auto max-w-[980px] px-8 pt-5">
          <header className="flex items-baseline gap-3">
            <LampDesk size={18} className="self-center text-accent" />
            <h1 className="text-[19px] font-semibold tracking-[-0.02em]">Executive Desk</h1>
            <span className="text-[12.5px] text-ink-3">{today}</span>
          </header>
          <div role="tablist" aria-label="Desk" className="mt-3 -mb-px flex gap-5">
            {DESK_TABS.map((t) => {
              const on = tab === t.id;
              return (
                <button
                  key={t.id}
                  type="button"
                  role="tab"
                  aria-selected={on}
                  onClick={() => setTab(t.id)}
                  className={`inline-flex items-center gap-1.5 border-b-2 pb-2.5 text-[12.5px] font-medium transition-colors ${
                    on ? "border-ink text-ink" : "border-transparent text-ink-3 hover:text-ink"
                  }`}
                >
                  {t.label}
                  {t.id === "home" && count > 0 && (
                    <span className="rounded-full bg-amber-soft px-1.5 text-[10.5px] font-semibold text-amber tabular-nums">
                      {count}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>
      </div>
      <div
        role="tabpanel"
        aria-label={DESK_TABS.find((t) => t.id === tab)?.label}
        className="mx-auto max-w-[980px] px-8 pt-6 pb-16"
      >
        {tab === "home" && (
          <>
            <GlanceStrip onOpen={() => setTab("today")} />
            <NeedsYouAndRunning client={client} onOpenChat={onOpenChat} />
          </>
        )}
        {tab === "morning" && <MorningDigestView client={client} />}
        {tab === "today" && <DeskPeriod period="day" client={client} />}
        {tab === "week" && <DeskPeriod period="week" client={client} />}
        {tab === "agents" && <DeskAgents />}
        {tab === "improvements" && <DeskImprovements client={client} />}
        {tab === "updates" && <DeskUpdates />}
      </div>
    </div>
  );
}

/** The old name, for the tests that render the list on its own. */
export const WaitingView = NeedsYouAndRunning;
