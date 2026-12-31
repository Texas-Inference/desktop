import {
  ArrowRight,
  Check,
  ChevronDown,
  Clock3,
  Coins,
  FileText,
  ListChecks,
  OctagonAlert,
  Pencil,
  Plug,
  RefreshCw,
  Rocket,
  Send,
  Sparkles,
  Wrench,
} from "lucide-react";
import { useMemo, useRef, useState, type ReactNode } from "react";
import type { CoreClient } from "../../core/client";
import type {
  ProbationDecision,
  ProbationRule,
  ProbationStatus,
  Report,
  ReportPeriod,
  ReportStats,
  RoleStat,
  RuleDraft,
} from "../../core/types.gen";
import { DiffView } from "../DiffView";
import { formatTokens } from "../../lib/agents";
import type { AgentRole } from "../../lib/roles";
import { useProjects } from "../../stores/projects";
import { useReports } from "../../stores/reports";
import { MarkdownView } from "../MarkdownView";
import { RoleChip } from "../RoleChip";

/** "2h 14m" or "38m". */
export function formatMinutes(min: number): string {
  if (min < 60) return `${min}m`;
  return `${Math.floor(min / 60)}h ${String(min % 60).padStart(2, "0")}m`;
}

function useReport(period: ReportPeriod, projectId: string | null): Report | undefined {
  return useReports((s) =>
    s.reports.find(
      (r) => r.kind === "report" && r.period === period && (r.projectId ?? null) === projectId,
    ),
  );
}

/** A tiny bar trend, the newest bar in the accent. */
export function Trend({ values, label }: { values: number[]; label: string }) {
  if (values.length < 2) return null;
  const max = Math.max(...values, 1);
  const w = 6;
  const gap = 3;
  const h = 22;
  return (
    <svg
      role="img"
      aria-label={label}
      width={values.length * (w + gap) - gap}
      height={h}
      className="shrink-0"
    >
      {values.map((v, i) => {
        const bh = Math.max(2, Math.round((v / max) * h));
        return (
          <rect
            key={i}
            x={i * (w + gap)}
            y={h - bh}
            width={w}
            height={bh}
            rx={1.5}
            fill={i === values.length - 1 ? "var(--accent)" : "var(--line-strong)"}
          />
        );
      })}
    </svg>
  );
}

function Stat({
  icon,
  value,
  label,
  tone = "",
}: {
  icon: ReactNode;
  value: string;
  label: string;
  tone?: string;
}) {
  return (
    <div className="min-w-0">
      <div
        className={`text-[22px] leading-none font-semibold tracking-[-0.02em] tabular-nums ${tone}`}
      >
        {value}
      </div>
      <div className="mt-1.5 flex items-center gap-1 text-[11.5px] whitespace-nowrap text-ink-3">
        {icon}
        {label}
      </div>
    </div>
  );
}

function statsRow(s: ReportStats) {
  return [
    {
      key: "shipped",
      icon: <Rocket size={11} />,
      value: String(s.shipped.length),
      label: "shipped",
    },
    {
      key: "files",
      icon: <FileText size={11} />,
      value: String(s.filesChanged),
      label: "files changed",
    },
    {
      key: "tasks",
      icon: <ListChecks size={11} />,
      value: String(s.tasksDone),
      label: "tasks done",
    },
    {
      key: "recovered",
      icon: <Wrench size={11} />,
      value: String(s.recovered),
      label: "recovered",
      tone: s.recovered > 0 ? "text-ok" : "",
    },
    {
      key: "escalations",
      icon: <OctagonAlert size={11} />,
      value: String(s.escalations),
      label: s.escalations === 1 ? "escalation" : "escalations",
      tone: s.escalations > 0 ? "text-decide" : "",
    },
    {
      key: "time",
      icon: <Clock3 size={11} />,
      value: formatMinutes(s.activeMinutes),
      label: "agent time",
    },
    { key: "tokens", icon: <Coins size={11} />, value: formatTokens(s.tokens), label: "tokens" },
  ];
}

/** Home: today across all projects, in one line. */
export function GlanceStrip({ onOpen }: { onOpen(): void }) {
  const day = useReport("day", null);
  if (!day?.stats) return null;
  const s = day.stats;
  return (
    <section
      aria-label="Today at a glance"
      className="mb-8 flex items-center gap-6 rounded-xl border border-line bg-surface px-5 py-4 shadow-[0_1px_2px_rgb(40_30_10/5%)]"
    >
      <div className="shrink-0">
        <div className="label-caps">Today</div>
        <div className="mt-1 text-[12.5px] text-ink-2">All projects</div>
      </div>
      <div className="grid flex-1 grid-cols-5 gap-4">
        {statsRow(s)
          .filter((x) => ["shipped", "tasks", "recovered", "escalations", "time"].includes(x.key))
          .map((x) => (
            <Stat key={x.key} icon={x.icon} value={x.value} label={x.label} tone={x.tone} />
          ))}
      </div>
      <button
        type="button"
        onClick={onOpen}
        className="inline-flex shrink-0 items-center gap-1 text-[12px] font-medium text-accent hover:underline"
      >
        Today&apos;s report
        <ArrowRight size={12} />
      </button>
    </section>
  );
}

function Bullets({ title, items, empty }: { title: string; items: string[]; empty: string }) {
  return (
    <div className="min-w-0">
      <h4 className="label-caps mb-1.5">{title}</h4>
      {items.length === 0 ? (
        <p className="text-[12.5px] text-ink-3">{empty}</p>
      ) : (
        <ul className="space-y-1">
          {items.map((t) => (
            <li key={t} className="flex gap-2 text-[12.5px] leading-snug text-ink-2">
              <span aria-hidden className="mt-[7px] h-1 w-1 shrink-0 rounded-full bg-ink-3" />
              {t}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Narrative({ report }: { report: Report }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-t border-line pt-3">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="inline-flex items-center gap-1 text-[12px] font-medium text-ink-2 hover:text-ink"
      >
        <ChevronDown size={13} className={`transition ${open ? "" : "-rotate-90"}`} />
        {open ? "Hide the full report" : "Read the full report"}
      </button>
      {open && (
        <div className="mt-2 text-[13px]">
          <MarkdownView text={report.markdown} />
        </div>
      )}
    </div>
  );
}

/** One report: the numbers, what shipped, the decisions, and the narrative. */
function ReportCard({
  report,
  name,
  wide = false,
  onRegenerate,
  regenerating = false,
}: {
  report: Report;
  name: string;
  wide?: boolean;
  onRegenerate?(): void;
  regenerating?: boolean;
}) {
  const s = report.stats;
  return (
    <article
      aria-label={report.title}
      data-report={report.id}
      className="space-y-4 rounded-xl border border-line bg-surface p-5 shadow-[0_1px_2px_rgb(40_30_10/5%)]"
    >
      <header className="flex items-baseline gap-2">
        <h3
          className={`font-semibold tracking-[-0.01em] whitespace-nowrap ${wide ? "text-[15px]" : "text-[13.5px]"}`}
        >
          {name}
        </h3>
        <span className="truncate text-[11.5px] text-ink-3">
          {report.title.split(", ").slice(1).join(", ")}
        </span>
        {s && s.trend.length > 1 && (
          <span
            className="ml-auto flex items-center gap-2 text-[11px] whitespace-nowrap text-ink-3"
            title={`Tasks done per ${report.period === "day" ? "day" : "week"}`}
          >
            {wide && `tasks per ${report.period === "day" ? "day" : "week"}`}
            <Trend values={s.trend} label={`Tasks done trend: ${s.trend.join(", ")}`} />
          </span>
        )}
        {onRegenerate && (
          <button
            type="button"
            disabled={regenerating}
            onClick={onRegenerate}
            title="Build this report again from the stored events"
            className={`${s && s.trend.length > 1 ? "" : "ml-auto"} inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11.5px] text-ink-3 hover:bg-raised hover:text-ink disabled:cursor-not-allowed disabled:opacity-50`}
          >
            <RefreshCw size={11} className={regenerating ? "animate-spin" : ""} />
            {regenerating ? "Regenerating" : "Regenerate"}
          </button>
        )}
      </header>
      {s && (
        <div className={`grid gap-4 ${wide ? "grid-cols-7" : "grid-cols-4"}`}>
          {statsRow(s)
            .filter((x) => wide || ["shipped", "files", "recovered", "escalations"].includes(x.key))
            .map((x) => (
              <Stat key={x.key} icon={x.icon} value={x.value} label={x.label} tone={x.tone} />
            ))}
        </div>
      )}
      {s && (
        <div className={`grid gap-5 ${wide ? "grid-cols-2" : "grid-cols-1"}`}>
          <Bullets title="Shipped" items={s.shipped} empty="Nothing shipped." />
          <Bullets title="Decisions" items={s.decisions} empty="No decisions." />
        </div>
      )}
      <Narrative report={report} />
    </article>
  );
}

/** Today or This week: all projects first, then a card per project. */
export function DeskPeriod({
  period,
  client,
}: {
  period: ReportPeriod;
  client: CoreClient | null;
}) {
  const projects = useProjects((s) => s.projects);
  const all = useReport(period, null);
  const reports = useReports((s) => s.reports);
  const [generating, setGenerating] = useState<Record<string, boolean>>({});
  const generatingRef = useRef<Set<string>>(new Set());
  const [problem, setProblem] = useState<string | null>(null);

  const runGenerate = async (scope: string) => {
    if (!client || generatingRef.current.has(scope)) return;
    generatingRef.current.add(scope);
    setGenerating((g) => ({ ...g, [scope]: true }));
    setProblem(null);
    try {
      await client.generateReport(scope, period);
    } catch (err) {
      setProblem(err instanceof Error ? err.message : String(err));
    } finally {
      generatingRef.current.delete(scope);
      setGenerating((g) => Object.fromEntries(Object.entries(g).filter(([k]) => k !== scope)));
    }
  };

  const perProject = projects
    .map((p) => ({
      p,
      r: reports.find((r) => r.kind === "report" && r.period === period && r.projectId === p.id),
    }))
    .filter((x): x is { p: (typeof projects)[number]; r: Report } => !!x.r);
  if (!all && perProject.length === 0) {
    return (
      <div className="space-y-3">
        <EmptyState
          title={period === "day" ? "No report for today yet" : "No weekly report yet"}
          body="Reports are built on this computer from the stored chat events."
          action={
            <button
              type="button"
              disabled={Boolean(generating.all)}
              onClick={() => void runGenerate("all")}
              className="rounded-lg bg-ink px-3 py-1.5 text-[12.5px] font-medium text-canvas disabled:opacity-50"
            >
              {generating.all ? "Generating" : "Generate now"}
            </button>
          }
        />
        {problem && (
          <p role="alert" className="rounded-lg bg-bad-soft px-3 py-2 text-[12px] text-bad">
            {problem}
          </p>
        )}
      </div>
    );
  }
  return (
    <div className="space-y-6">
      {problem && (
        <p role="alert" className="rounded-lg bg-bad-soft px-3 py-2 text-[12px] text-bad">
          {problem}
        </p>
      )}
      {all && (
        <ReportCard
          report={all}
          name="All projects"
          wide
          regenerating={Boolean(generating.all)}
          onRegenerate={() => void runGenerate("all")}
        />
      )}
      {perProject.length > 0 && (
        <section aria-label="By project">
          <h2 className="label-caps mb-3">By project</h2>
          <div className="grid grid-cols-2 gap-5">
            {perProject.map(({ p, r }) => (
              <ReportCard
                key={r.id}
                report={r}
                name={p.name}
                regenerating={Boolean(generating[p.id])}
                onRegenerate={() => void runGenerate(p.id)}
              />
            ))}
          </div>
        </section>
      )}
      <p className="text-[11.5px] text-ink-3">
        Built on this computer from the stored events, with one model call for the narrative.
        Nothing leaves the app unless you publish an update.
      </p>
    </div>
  );
}

function pct(n: number, d: number): number {
  return d <= 0 ? 0 : Math.round((n / d) * 100);
}

function Meter({ value, tone }: { value: number; tone: string }) {
  return (
    <span className="flex items-center gap-2">
      <span className="h-1.5 w-16 overflow-hidden rounded-full bg-raised">
        <span className={`block h-full rounded-full ${tone}`} style={{ width: `${value}%` }} />
      </span>
      <span className="w-9 text-right tabular-nums">{value}%</span>
    </span>
  );
}

/** How each role did this week (spec 10.7). */
export function DeskAgents() {
  const week = useReport("week", null);
  const roles: RoleStat[] = week?.roles ?? [];
  if (roles.length === 0) {
    return <EmptyState title="No agent stats yet" body="They come with the weekly report." />;
  }
  const runs = roles.reduce((a, r) => a + r.runs, 0);
  const ok = roles.reduce((a, r) => a + r.succeeded, 0);
  const rec = roles.reduce((a, r) => a + r.recovered, 0);
  return (
    <div className="space-y-5">
      <section className="grid grid-cols-3 gap-4 rounded-xl border border-line bg-surface p-5">
        <Stat icon={<Sparkles size={11} />} value={String(runs)} label="subagent runs this week" />
        <Stat
          icon={<Check size={11} />}
          value={`${pct(ok, runs)}%`}
          label="finished their task"
          tone="text-ok"
        />
        <Stat
          icon={<Wrench size={11} />}
          value={`${pct(rec, rec + runs - ok)}%`}
          label="of failures fixed without you"
        />
      </section>
      <table className="w-full overflow-hidden rounded-xl border border-line bg-surface text-[12.5px]">
        <caption className="sr-only">Agents by role, week of {week?.start}</caption>
        <thead>
          <tr className="border-b border-line text-left text-[11px] text-ink-3">
            <th className="px-4 py-2.5 font-medium">Role</th>
            <th className="px-2 py-2.5 text-right font-medium">Runs</th>
            <th className="px-2 py-2.5 font-medium">Success</th>
            <th className="px-2 py-2.5 font-medium">Recovery</th>
            <th className="px-2 py-2.5 text-right font-medium">Avg time</th>
            <th className="px-4 py-2.5 font-medium">Most common failures</th>
          </tr>
        </thead>
        <tbody>
          {roles.map((r) => {
            const failures = r.runs - r.succeeded;
            return (
              <tr
                key={r.role}
                data-role-stat={r.role}
                className="border-b border-line last:border-0"
              >
                <td className="px-4 py-2.5">
                  <RoleChip role={r.role as AgentRole} />
                </td>
                <td className="px-2 py-2.5 text-right tabular-nums">{r.runs}</td>
                <td className="px-2 py-2.5 text-ink-2">
                  <Meter value={pct(r.succeeded, r.runs)} tone="bg-ok" />
                </td>
                <td className="px-2 py-2.5 text-ink-2">
                  <Meter value={pct(r.recovered, r.recovered + failures)} tone="bg-accent" />
                </td>
                <td className="px-2 py-2.5 text-right text-ink-2 tabular-nums">
                  {r.avgSeconds < 60 ? `${r.avgSeconds}s` : `${Math.round(r.avgSeconds / 60)} min`}
                </td>
                <td className="px-4 py-2.5">
                  {r.topFailures.length === 0 ? (
                    <span className="text-ink-3">None</span>
                  ) : (
                    <span className="flex flex-wrap gap-1">
                      {r.topFailures.map((f) => (
                        <span
                          key={f}
                          className="rounded bg-raised px-1.5 py-px text-[11px] text-ink-2"
                        >
                          {f}
                        </span>
                      ))}
                    </span>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <p className="text-[11.5px] text-ink-3">
        Success counts runs that finished their task. Recovery is the share of failures the agents
        fixed without asking you.
      </p>
    </div>
  );
}

const PROBATION_WINDOW_MS = 7 * 24 * 60 * 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;

/** Formats a deterministic 7-day probation countdown badge (RFC-1 L4). */
export function formatProbationCountdown(createdAtMs: number, nowMs: number): string {
  if (!Number.isFinite(createdAtMs) || !Number.isFinite(nowMs)) {
    return "Day 1 of 7";
  }
  const elapsed = Math.max(0, nowMs - createdAtMs);
  if (elapsed >= PROBATION_WINDOW_MS) {
    return "7d complete";
  }
  const day = Math.min(7, Math.floor(elapsed / DAY_MS) + 1);
  const remainingDays = Math.ceil((PROBATION_WINDOW_MS - elapsed) / DAY_MS);
  return `Day ${day} of 7 (${remainingDays}d left)`;
}

function probationStatusStyle(status: ProbationStatus): string {
  switch (status) {
    case "eligible":
      return "bg-ok/15 text-ok";
    case "locked":
      return "bg-accent/15 text-accent";
    case "quarantined":
      return "bg-bad/15 text-bad";
    case "retired":
      return "bg-raised text-ink-3";
    case "probation":
    default:
      return "bg-amber/15 text-amber";
  }
}

/**
 * Lessons and recurring failures, each with a drafted rule (spec 10.5),
 * plus candidate rules under the 7-day dogfooding probation protocol (RFC-1 L4).
 * "Make this a rule" asks the core for the change (`draft_rule`) and shows
 * the diff. "Approve change" calls `apply_rule`, which raises a native
 * confirm with the change and writes only the hints override in app data.
 */
export function DeskImprovements({
  client = null,
  nowMs,
}: {
  client?: CoreClient | null;
  nowMs?: number;
}) {
  const [renderedAtMs] = useState(() => Date.now());
  const effectiveNowMs = nowMs ?? renderedAtMs;
  const week = useReport("week", null);
  const approved = useReports((s) => s.approvedRules);
  const approve = useReports((s) => s.approveRule);
  const probationRules = useReports((s) => s.probationRules);
  const setProbationRules = useReports((s) => s.setProbationRules);
  const upsertProbationRule = useReports((s) => s.upsertProbationRule);
  const [drafting, setDrafting] = useState<string | null>(null);
  const [draft, setDraft] = useState<RuleDraft | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [probationError, setProbationError] = useState<string | null>(null);
  const openSeq = useRef(0);
  const busyRef = useRef(false);
  const lessons = week?.lessons ?? [];

  const refreshProbation = async () => {
    if (!client || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setProbationError(null);
    try {
      const res = await client.probationList();
      setProbationRules(res.rules);
    } catch (err) {
      setProbationError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const decideProbation = async (rule: ProbationRule, decision: ProbationDecision) => {
    if (!client || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setProbationError(null);
    try {
      const res = await client.probationDecide(rule.id, decision);
      upsertProbationRule(res.rule);
    } catch (err) {
      const code = (err as { code?: string }).code;
      if (code !== "cancelled") {
        setProbationError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  if (lessons.length === 0 && probationRules.length === 0) {
    return (
      <EmptyState
        title="No patterns yet"
        body="Recurring failures and 7-day probation rules show up here."
        action={
          client ? (
            <button
              type="button"
              disabled={busy}
              onClick={() => void refreshProbation()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium hover:border-ink-3 disabled:opacity-50"
            >
              <RefreshCw size={12} />
              Check probation rules
            </button>
          ) : undefined
        }
      />
    );
  }
  const open = async (lessonId: string) => {
    if (busyRef.current) return;
    const seq = ++openSeq.current;
    setDrafting(lessonId);
    setDraft(null);
    setProblem(null);
    if (!client) return;
    try {
      const next = await client.draftRule(lessonId);
      if (openSeq.current !== seq) return;
      setDraft(next);
    } catch (err) {
      if (openSeq.current !== seq) return;
      setProblem(err instanceof Error ? err.message : String(err));
    }
  };
  const apply = async (lessonId: string) => {
    if (!client || !draft || draft.lessonId !== lessonId || busyRef.current) return;
    const seq = openSeq.current;
    busyRef.current = true;
    setBusy(true);
    setProblem(null);
    try {
      await client.applyRule(lessonId);
      approve(lessonId);
      if (openSeq.current === seq) {
        openSeq.current += 1;
        setDrafting(null);
        setDraft(null);
      }
    } catch (err) {
      const code = (err as { code?: string }).code;
      if (openSeq.current === seq && code !== "cancelled") {
        setProblem(err instanceof Error ? err.message : String(err));
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };
  return (
    <div className="space-y-6">
      {probationRules.length > 0 && (
        <section aria-label="7-day dogfooding probation" className="space-y-3">
          <div className="flex items-center justify-between">
            <h3 className="label-caps">7-day dogfooding probation</h3>
            {client && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void refreshProbation()}
                className="inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2 py-1 text-[11.5px] font-medium hover:border-ink-3 disabled:opacity-50"
              >
                <RefreshCw size={11} />
                Refresh
              </button>
            )}
          </div>
          {probationError && (
            <p role="alert" className="text-[12px] text-bad">
              {probationError}
            </p>
          )}
          <ul className="space-y-3">
            {probationRules.map((rule) => {
              const countdown = formatProbationCountdown(rule.createdAtMs, effectiveNowMs);
              const inv = Number.isFinite(rule.invocations) ? rule.invocations : 0;
              const catches = Number.isFinite(rule.catches) ? rule.catches : 0;
              const fps = Number.isFinite(rule.falsePositives) ? rule.falsePositives : 0;
              const regs = Number.isFinite(rule.regressions) ? rule.regressions : 0;
              const canPromote = rule.status === "eligible";
              const canExtend = rule.status === "probation" || rule.status === "eligible";
              const canRetire = rule.status !== "locked" && rule.status !== "retired";
              return (
                <li
                  key={rule.id}
                  data-probation-rule={rule.id}
                  className="rounded-xl border border-line bg-surface p-4 shadow-[0_1px_2px_rgb(40_30_10/5%)]"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span
                      className={`rounded-full px-2 py-0.5 text-[10.5px] font-semibold tracking-wide uppercase ${probationStatusStyle(rule.status)}`}
                    >
                      {rule.status}
                    </span>
                    <span className="rounded-full bg-raised px-2 py-0.5 text-[11px] font-medium text-ink-2 tabular-nums">
                      {countdown}
                    </span>
                    <span className="font-mono text-[11px] text-ink-3">{rule.target}</span>
                    <span className="ml-auto font-mono text-[11px] text-ink-3 tabular-nums">
                      {inv} runs · {catches} catches · {fps} FP · {regs} reg
                    </span>
                  </div>
                  <p className="mt-2 text-[12.5px] leading-relaxed text-ink">{rule.ruleText}</p>
                  {rule.quarantineReason && (
                    <p className="mt-1.5 text-[12px] text-bad">{rule.quarantineReason}</p>
                  )}
                  {client && (canPromote || canExtend || canRetire) && (
                    <div className="mt-3 flex flex-wrap items-center gap-2">
                      {canPromote && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => void decideProbation(rule, "promote")}
                          className="rounded-lg bg-ink px-3 py-1 text-[12px] font-medium text-canvas disabled:opacity-50"
                        >
                          Promote rule
                        </button>
                      )}
                      {canExtend && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => void decideProbation(rule, "extend")}
                          className="rounded-lg border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium hover:border-ink-3 disabled:opacity-50"
                        >
                          Extend 7d
                        </button>
                      )}
                      {canRetire && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => void decideProbation(rule, "retire")}
                          className="rounded-lg border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium text-ink-2 hover:border-ink-3 disabled:opacity-50"
                        >
                          Retire
                        </button>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {lessons.length > 0 && (
        <ul className="space-y-4">
          {lessons.map((l) => {
            const done = approved[l.id];
            const isOpen = drafting === l.id;
            const matchedDraft = draft && draft.lessonId === l.id ? draft : null;
            return (
              <li
                key={l.id}
                data-lesson={l.id}
                className="rounded-xl border border-line bg-surface p-5 shadow-[0_1px_2px_rgb(40_30_10/5%)]"
              >
                <div className="flex items-baseline gap-2">
                  <h3 className="text-[13.5px] font-semibold">{l.title}</h3>
                  <span className="rounded-full bg-raised px-2 text-[11px] font-medium text-ink-2 tabular-nums">
                    {l.occurrences} times this week
                  </span>
                  <span className="ml-auto font-mono text-[11px] text-ink-3">{l.target}</span>
                </div>
                <p className="mt-1.5 text-[12.5px] leading-relaxed text-ink-2">{l.detail}</p>
                {isOpen && !done && (
                  <div className="mt-3 rounded-lg border border-line-strong bg-sunken p-3">
                    <p className="label-caps mb-1.5">
                      Proposed change to {matchedDraft?.file ?? "the agent's hints"}
                    </p>
                    {matchedDraft ? (
                      <>
                        <DiffView before={matchedDraft.old} after={matchedDraft.new} context={2} />
                        {matchedDraft.removed.length > 0 && (
                          <p data-removed="" className="mt-2 text-[12px] text-amber">
                            Invisible characters were removed from the rule:{" "}
                            <code className="font-mono">{matchedDraft.removed.join(", ")}</code>
                          </p>
                        )}
                      </>
                    ) : (
                      !problem && <p className="text-[12px] text-ink-3">Drafting the change</p>
                    )}
                    {problem && (
                      <p role="alert" className="mt-2 text-[12px] text-bad">
                        {problem}
                      </p>
                    )}
                    <div className="mt-3 flex items-center gap-2">
                      <button
                        type="button"
                        disabled={!matchedDraft || busy}
                        onClick={() => void apply(l.id)}
                        className="rounded-lg bg-ink px-3 py-1.5 text-[12px] font-medium text-canvas disabled:opacity-50"
                      >
                        Approve change
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          if (busyRef.current) return;
                          openSeq.current += 1;
                          setDrafting(null);
                          setDraft(null);
                          setProblem(null);
                        }}
                        className="rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium disabled:opacity-50"
                      >
                        Not now
                      </button>
                      <span className="text-[11.5px] text-ink-3">
                        The app asks you to confirm before anything changes.
                      </span>
                    </div>
                  </div>
                )}
                <div className="mt-3">
                  {done ? (
                    <span className="inline-flex items-center gap-1 text-[12px] font-medium text-ok">
                      <Check size={13} />
                      Rule added to the agent's hints
                    </span>
                  ) : (
                    !isOpen && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => void open(l.id)}
                        className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium hover:border-ink-3 disabled:opacity-50"
                      >
                        <Sparkles size={12} className="text-accent" />
                        Make this a rule
                      </button>
                    )
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

const DESTINATIONS = ["Notion", "Google Docs", "Email", "Slack"];

/** Update drafts built from the reports. Publish always asks and needs a connected destination. */
export function DeskUpdates() {
  const reports = useReports((s) => s.reports);
  const updates = useMemo(() => reports.filter((r) => r.kind === "update"), [reports]);
  const drafts = useReports((s) => s.drafts);
  const edit = useReports((s) => s.editDraft);
  const [editing, setEditing] = useState<string | null>(null);
  const [publishing, setPublishing] = useState<string | null>(null);
  if (updates.length === 0) {
    return <EmptyState title="No update drafts" body="Drafts are built from the weekly reports." />;
  }
  return (
    <div className="space-y-5">
      {updates.map((u) => {
        const text = drafts[u.id] ?? u.markdown;
        const isEditing = editing === u.id;
        return (
          <article
            key={u.id}
            aria-label={u.title}
            data-update={u.id}
            className="overflow-hidden rounded-xl border border-line bg-surface shadow-[0_1px_2px_rgb(40_30_10/5%)]"
          >
            <header className="flex items-center gap-2 border-b border-line px-5 py-3">
              <span className="rounded-full bg-raised px-2 text-[10.5px] font-semibold tracking-wide text-ink-2 uppercase">
                Draft
              </span>
              <h3 className="text-[13.5px] font-semibold">{u.title}</h3>
              <span className="text-[11.5px] text-ink-3">from the weekly report</span>
              <span className="flex-1" />
              <button
                type="button"
                onClick={() => setEditing(isEditing ? null : u.id)}
                className="inline-flex items-center gap-1 rounded-md border border-line-strong bg-surface px-2.5 py-1 text-[12px] font-medium hover:border-ink-3"
              >
                <Pencil size={11} />
                {isEditing ? "Preview" : "Edit"}
              </button>
              <button
                type="button"
                onClick={() => setPublishing(u.id)}
                className="inline-flex items-center gap-1 rounded-md bg-ink px-2.5 py-1 text-[12px] font-medium text-canvas hover:opacity-90"
              >
                <Send size={11} />
                Publish
              </button>
            </header>
            {publishing === u.id && (
              <section
                role="dialog"
                aria-label="Connect a destination"
                className="border-b border-line bg-sunken px-5 py-4"
              >
                <div className="flex items-center gap-2">
                  <Plug size={14} className="text-ink-3" />
                  <h4 className="text-[13px] font-semibold">Connect a destination</h4>
                </div>
                <p className="mt-1 text-[12.5px] text-ink-2">
                  Publishing always asks first and sends only to a destination you connected. No
                  destination is connected yet.
                </p>
                <div className="mt-3 flex flex-wrap gap-2">
                  {DESTINATIONS.map((d) => (
                    <span
                      key={d}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-dashed border-line-strong px-3 py-1.5 text-[12px] text-ink-3"
                    >
                      {d}
                      <span className="text-[10.5px]">Coming soon</span>
                    </span>
                  ))}
                  <button
                    type="button"
                    onClick={() => setPublishing(null)}
                    className="ml-auto rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-[12px] font-medium"
                  >
                    Close
                  </button>
                </div>
              </section>
            )}
            {isEditing ? (
              <textarea
                aria-label={`Edit ${u.title}`}
                value={text}
                onChange={(e) => edit(u.id, e.target.value)}
                rows={22}
                className="block w-full resize-y bg-canvas px-5 py-4 font-mono text-[12.5px] leading-relaxed outline-none"
              />
            ) : (
              <div className="px-7 py-5 text-[13.5px]">
                <MarkdownView text={text} />
              </div>
            )}
          </article>
        );
      })}
    </div>
  );
}

function EmptyState({ title, body, action }: { title: string; body: string; action?: ReactNode }) {
  return (
    <div className="rounded-xl border border-dashed border-line-strong px-6 py-10 text-center">
      <p className="text-[13.5px] font-medium">{title}</p>
      <p className="mt-1 text-[12.5px] text-ink-3">{body}</p>
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}
