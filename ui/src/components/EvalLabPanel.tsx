import { CheckCircle2, FlaskConical, Gauge, ListChecks, Play, Scale, XCircle } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { CoreClient } from "../core/client";
import type { EvalTaskResult, ShootoutReport } from "../core/types.gen";
import { useEvalLab, type EvalLabTab } from "../stores/evalLab";

const MODEL_PRESETS = ["Nemotron-3-Super-120B-A12B", "Gemma 4 31B", "Inkling 2 Mini"] as const;

function fmtPct(value: number): string {
  return Number.isFinite(value) ? `${value.toFixed(1)}%` : "--";
}

function fmtDecimal(value: number, digits = 2): string {
  return Number.isFinite(value) ? value.toFixed(digits) : "--";
}

function fmtMs(value: number): string {
  return Number.isFinite(value) ? `${Math.round(value)} ms` : "--";
}

function fmtInt(value: number): string {
  return Number.isFinite(value) ? String(Math.round(value)) : "0";
}

interface UngradedItem {
  runId: string;
  modelName: string;
  task: EvalTaskResult;
}

interface PipelineGate {
  id: string;
  title: string;
  requirement: string;
  status: "GO" | "NO-GO";
  detail: string;
}

function pickBestByReward(candidates: ShootoutReport[]): ShootoutReport | null {
  return candidates.reduce<ShootoutReport | null>((best, cur) => {
    if (!best) return cur;
    const curScore = Number.isFinite(cur.meanReward) ? cur.meanReward : -Infinity;
    const bestScore = Number.isFinite(best.meanReward) ? best.meanReward : -Infinity;
    return curScore > bestScore ? cur : best;
  }, null);
}

function computePipelineGates(
  reports: ShootoutReport[],
  gradedCount: number,
  cohensKappa: number,
  readyForGate1: boolean,
): PipelineGate[] {
  const safeGraded = Number.isFinite(gradedCount) ? gradedCount : 0;
  const safeKappa = Number.isFinite(cohensKappa) ? cohensKappa : 0;

  const gate1Candidates = reports.filter((r) => r.gateVerdict === "pass");
  const gate2Candidates = gate1Candidates.filter(
    (r) =>
      Number.isFinite(r.hallucinationRatePct) &&
      r.hallucinationRatePct <= 5.0 &&
      Number.isFinite(r.boilerplateAbstentionPct) &&
      r.boilerplateAbstentionPct >= 80.0,
  );
  const gate3Candidates = gate2Candidates.filter(
    (r) => Number.isFinite(r.p95LatencyMs) && r.p95LatencyMs <= 2500,
  );

  const bestGate1 = pickBestByReward(gate1Candidates);
  const bestGate2 = pickBestByReward(gate2Candidates);
  const bestGate3 = pickBestByReward(gate3Candidates);

  const gate0Go = readyForGate1;
  const gate1Go = gate1Candidates.length > 0;
  const gate2Go = gate2Candidates.length > 0;
  const gate3Go = gate3Candidates.length > 0;
  const gate4Go = gate0Go && gate3Go;

  return [
    {
      id: "Gate 0",
      title: "Human Judge Calibration",
      requirement: "At least 20 blind-graded items and Cohen's kappa >= 0.80",
      status: gate0Go ? "GO" : "NO-GO",
      detail: `${fmtInt(safeGraded)}/20 graded | kappa ${fmtDecimal(safeKappa)}`,
    },
    {
      id: "Gate 1",
      title: "Model Shootout Baseline",
      requirement:
        "At least one candidate passes Pass@1 >= 80%, Reward >= 0.75, Hallucination <= 5%",
      status: gate1Go ? "GO" : "NO-GO",
      detail: bestGate1
        ? `Best: ${bestGate1.modelName} (${fmtPct(bestGate1.passAt1Pct)} Pass@1)`
        : "No passing shootout run yet",
    },
    {
      id: "Gate 2",
      title: "Hallucination & Abstention Guard",
      requirement: "Hallucination <= 5.0% and Boilerplate Abstention >= 80.0%",
      status: gate2Go ? "GO" : "NO-GO",
      detail: bestGate2
        ? `${bestGate2.modelName}: Hallucination ${fmtPct(bestGate2.hallucinationRatePct)} | Abstention ${fmtPct(bestGate2.boilerplateAbstentionPct)}`
        : "Waiting for passing Gate 1 candidate meeting guardrails",
    },
    {
      id: "Gate 3",
      title: "Latency & Throughput SLA",
      requirement: "p95 completion latency <= 2500 ms on loopback inference endpoint",
      status: gate3Go ? "GO" : "NO-GO",
      detail: bestGate3
        ? `${bestGate3.modelName}: p95 latency ${fmtMs(bestGate3.p95LatencyMs)}`
        : "Waiting for Gate 2 candidate within latency SLA",
    },
    {
      id: "Gate 4",
      title: "RLVR Production Promotion",
      requirement: "All upstream gates (Gate 0 through Gate 3) must be GO",
      status: gate4Go ? "GO" : "NO-GO",
      detail: gate4Go
        ? `Ready to promote ${bestGate3?.modelName ?? "candidate"}`
        : "Blocked until Gates 0-3 are GO",
    },
  ];
}

export interface EvalLabPanelProps {
  client?: CoreClient | null;
}

export function EvalLabPanel({ client }: EvalLabPanelProps) {
  const reports = useEvalLab((s) => s.reports);
  const grades = useEvalLab((s) => s.grades);
  const calibration = useEvalLab((s) => s.calibration);
  const activeTab = useEvalLab((s) => s.activeTab);
  const loading = useEvalLab((s) => s.loading);
  const running = useEvalLab((s) => s.running);
  const gradingKey = useEvalLab((s) => s.gradingKey);
  const error = useEvalLab((s) => s.error);
  const setActiveTab = useEvalLab((s) => s.setActiveTab);

  const [gymUrl, setGymUrl] = useState("http://127.0.0.1:8088");
  const [modelUrl, setModelUrl] = useState("http://127.0.0.1:8000");
  const [modelName, setModelName] = useState<string>(MODEL_PRESETS[0]);
  const [split, setSplit] = useState("val");
  const [dryRun, setDryRun] = useState(true);
  const [critiques, setCritiques] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!client) return;
    void useEvalLab.getState().load(client);
  }, [client]);

  const gradedSet = useMemo(() => {
    const set = new Set<string>();
    for (const g of grades) set.add(`${g.runId}:${g.taskId}`);
    return set;
  }, [grades]);

  const ungradedQueue = useMemo<UngradedItem[]>(() => {
    const items: UngradedItem[] = [];
    for (const report of reports) {
      for (const task of report.results) {
        if (!gradedSet.has(`${report.runId}:${task.taskId}`)) {
          items.push({ runId: report.runId, modelName: report.modelName, task });
        }
      }
    }
    return items;
  }, [reports, gradedSet]);

  const gates = useMemo(
    () =>
      computePipelineGates(
        reports,
        calibration.gradedCount,
        calibration.cohensKappa,
        calibration.readyForGate1,
      ),
    [reports, calibration],
  );

  const kappaPct = Number.isFinite(calibration.cohensKappa)
    ? Math.max(0, Math.min(100, Math.round(calibration.cohensKappa * 100)))
    : 0;

  const tabs: Array<{ id: EvalLabTab; label: string; Icon: typeof Scale }> = [
    { id: "shootout", label: "Model Shootout (Gate 1)", Icon: Scale },
    { id: "calibration", label: "Blind Grading & Kappa (Gate 0)", Icon: Gauge },
    { id: "gates", label: "5-Gate Pipeline Tracker", Icon: ListChecks },
  ];

  const handleRunShootout = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!client || running) return;
    await useEvalLab.getState().runShootout(client, gymUrl, modelUrl, modelName, split, dryRun);
  };

  const handleGrade = async (item: UngradedItem, humanPass: boolean) => {
    if (!client) return;
    const key = `${item.runId}:${item.task.taskId}`;
    const critique = critiques[key] ?? "";
    const result = await useEvalLab
      .getState()
      .recordGrade(client, item.runId, item.task.taskId, humanPass, item.task.passed, critique);
    if (result) {
      setCritiques((prev) => Object.fromEntries(Object.entries(prev).filter(([k]) => k !== key)));
    }
  };

  return (
    <section
      aria-label="Training and Eval Lab"
      className="flex min-h-0 flex-1 flex-col overflow-y-auto bg-canvas px-6 py-5 text-ink"
    >
      <header className="mb-4 flex flex-wrap items-center justify-between gap-3 border-b border-line pb-3">
        <div className="flex items-center gap-2.5">
          <FlaskConical size={18} className="text-accent" />
          <div>
            <h1 className="text-[15px] font-semibold tracking-[-0.01em]">
              Training &amp; Eval Lab
            </h1>
            <p className="text-[12px] text-ink-3">
              NeMo Gym loopback shootout, blind human calibration, and RLVR gate tracker
            </p>
          </div>
        </div>
        <div
          role="tablist"
          aria-label="Eval Lab sections"
          className="inline-flex rounded-lg border border-line bg-raised/70 p-0.5"
        >
          {tabs.map(({ id, label, Icon }) => {
            const active = activeTab === id;
            return (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setActiveTab(id)}
                className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[12px] font-medium transition ${
                  active
                    ? "bg-surface text-ink shadow-[0_1px_2px_rgb(40_30_10/10%),0_0_0_1px_var(--line)]"
                    : "text-ink-3 hover:text-ink"
                }`}
              >
                <Icon size={13} className={active ? "text-accent" : ""} />
                {label}
              </button>
            );
          })}
        </div>
      </header>

      {error && (
        <div
          role="alert"
          className="mb-4 rounded-lg border border-bad/30 bg-bad-soft px-3.5 py-2 text-[12px] text-bad"
        >
          {error}
        </div>
      )}

      {loading && reports.length === 0 && (
        <p className="mb-3 text-[12px] text-ink-3">Loading saved shootout history...</p>
      )}

      {activeTab === "shootout" && (
        <div className="space-y-5">
          <form
            onSubmit={(e) => void handleRunShootout(e)}
            className="rounded-xl border border-line bg-surface p-4"
          >
            <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-[13px] font-semibold">Launch NeMo Gym Shootout</h2>
              <div className="flex flex-wrap items-center gap-1.5">
                {MODEL_PRESETS.map((preset) => (
                  <button
                    key={preset}
                    type="button"
                    onClick={() => setModelName(preset)}
                    className={`rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition ${
                      modelName === preset
                        ? "border-accent bg-accent/10 text-accent"
                        : "border-line bg-raised text-ink-2 hover:text-ink"
                    }`}
                  >
                    {preset}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 md:grid-cols-4">
              <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
                <span>NeMo Gym URL (loopback)</span>
                <input
                  type="text"
                  value={gymUrl}
                  onChange={(e) => setGymUrl(e.target.value)}
                  className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] text-ink"
                  placeholder="http://127.0.0.1:8088"
                />
              </label>
              <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
                <span>vLLM / Model URL (loopback)</span>
                <input
                  type="text"
                  value={modelUrl}
                  onChange={(e) => setModelUrl(e.target.value)}
                  className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] text-ink"
                  placeholder="http://127.0.0.1:8000"
                />
              </label>
              <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
                <span>Candidate Model</span>
                <input
                  type="text"
                  value={modelName}
                  onChange={(e) => setModelName(e.target.value)}
                  className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] text-ink"
                />
              </label>
              <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
                <span>Split</span>
                <input
                  type="text"
                  value={split}
                  onChange={(e) => setSplit(e.target.value)}
                  className="rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12.5px] text-ink"
                  placeholder="val"
                />
              </label>
            </div>

            <div className="mt-3 flex flex-wrap items-center justify-between gap-3">
              <label className="inline-flex items-center gap-2 text-[12px] text-ink-2">
                <input
                  type="checkbox"
                  checked={dryRun}
                  onChange={(e) => setDryRun(e.target.checked)}
                />
                <span>Deterministic dry-run (local oracle verification)</span>
              </label>
              <button
                type="submit"
                disabled={!client || running}
                className="inline-flex items-center gap-1.5 rounded-lg bg-accent px-3.5 py-1.5 text-[12.5px] font-medium text-white transition hover:opacity-90 disabled:opacity-50"
              >
                <Play size={13} />
                {running ? "Running shootout..." : "Run Shootout"}
              </button>
            </div>
          </form>

          <div className="rounded-xl border border-line bg-surface">
            <div className="flex items-center justify-between border-b border-line px-4 py-2.5">
              <h2 className="text-[13px] font-semibold">Side-by-Side Model Scorecard</h2>
              <span className="text-[11.5px] text-ink-3">{reports.length} saved runs</span>
            </div>
            {reports.length === 0 ? (
              <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">
                No shootout runs recorded yet. Launch a dry-run or loopback NeMo Gym shootout above.
              </p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-[12px]">
                  <thead className="border-b border-line bg-raised/50 text-[11px] text-ink-3 uppercase">
                    <tr>
                      <th className="px-3.5 py-2">Model</th>
                      <th className="px-3 py-2 text-right">Pass@1</th>
                      <th className="px-3 py-2 text-right">Mean Reward</th>
                      <th className="px-3 py-2 text-right">Hallucination %</th>
                      <th className="px-3 py-2 text-right">Explicit F1</th>
                      <th className="px-3 py-2 text-right">Implicit F1</th>
                      <th className="px-3 py-2 text-right">p95 Latency</th>
                      <th className="px-3.5 py-2 text-right">Verdict</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-line tabular-nums">
                    {reports.map((r) => (
                      <tr key={r.runId} className="hover:bg-raised/40">
                        <td className="px-3.5 py-2.5 font-medium">
                          <div>{r.modelName}</div>
                          <div className="text-[11px] font-normal text-ink-3">
                            {fmtInt(r.totalTasks)} tasks · {r.gymUrl}
                          </div>
                        </td>
                        <td className="px-3 py-2.5 text-right">{fmtPct(r.passAt1Pct)}</td>
                        <td className="px-3 py-2.5 text-right">{fmtDecimal(r.meanReward)}</td>
                        <td className="px-3 py-2.5 text-right">{fmtPct(r.hallucinationRatePct)}</td>
                        <td className="px-3 py-2.5 text-right">{fmtDecimal(r.explicitF1)}</td>
                        <td className="px-3 py-2.5 text-right">{fmtDecimal(r.implicitF1)}</td>
                        <td className="px-3 py-2.5 text-right">{fmtMs(r.p95LatencyMs)}</td>
                        <td className="px-3.5 py-2.5 text-right">
                          <span
                            className={`inline-flex rounded-full px-2 py-0.5 text-[11px] font-semibold uppercase ${
                              r.gateVerdict === "pass" ? "bg-ok/15 text-ok" : "bg-bad-soft text-bad"
                            }`}
                          >
                            {r.gateVerdict === "pass" ? "PASS" : "FAIL"}
                          </span>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {activeTab === "calibration" && (
        <div className="space-y-5">
          <div className="rounded-xl border border-line bg-surface p-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h2 className="text-[13px] font-semibold">
                  Live Cohen&apos;s Kappa Gauge (Gate 0)
                </h2>
                <p className="text-[12px] text-ink-3">
                  Requires at least 20 blind-graded items and chance-corrected kappa &gt;= 0.80
                </p>
              </div>
              <span
                data-testid="kappa-gate-badge"
                className={`rounded-full px-3 py-1 text-[11.5px] font-semibold ${
                  calibration.readyForGate1 ? "bg-ok/15 text-ok" : "bg-amber-soft text-ink"
                }`}
              >
                {calibration.readyForGate1 ? "GO — Gate 0 Passed" : "NO-GO — Calibration Needed"}
              </span>
            </div>

            <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="rounded-lg border border-line bg-canvas p-3">
                <div className="text-[11px] text-ink-3">Cohen&apos;s Kappa</div>
                <div
                  data-testid="kappa-value"
                  className="mt-1 text-[20px] font-semibold tabular-nums"
                >
                  {fmtDecimal(calibration.cohensKappa)}
                </div>
              </div>
              <div className="rounded-lg border border-line bg-canvas p-3">
                <div className="text-[11px] text-ink-3">Raw Agreement</div>
                <div className="mt-1 text-[20px] font-semibold tabular-nums">
                  {fmtPct(calibration.rawAgreementPct)}
                </div>
              </div>
              <div className="rounded-lg border border-line bg-canvas p-3">
                <div className="text-[11px] text-ink-3">Blind-Graded Outputs</div>
                <div
                  data-testid="graded-count"
                  className="mt-1 text-[20px] font-semibold tabular-nums"
                >
                  {fmtInt(calibration.gradedCount)} / 20
                </div>
              </div>
            </div>

            <div className="mt-3">
              <div
                role="progressbar"
                aria-label="Cohen's kappa gauge"
                aria-valuenow={kappaPct}
                aria-valuemin={0}
                aria-valuemax={100}
                className="h-2.5 w-full overflow-hidden rounded-full bg-raised"
              >
                <div
                  className={`h-full transition-all ${
                    calibration.cohensKappa >= 0.8 ? "bg-ok" : "bg-accent"
                  }`}
                  style={{ width: `${kappaPct}%` }}
                />
              </div>
            </div>
          </div>

          <div className="rounded-xl border border-line bg-surface">
            <div className="flex items-center justify-between border-b border-line px-4 py-2.5">
              <h2 className="text-[13px] font-semibold">Blind Grading Queue</h2>
              <span className="text-[11.5px] text-ink-3">{ungradedQueue.length} ungraded</span>
            </div>
            {ungradedQueue.length === 0 ? (
              <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">
                No ungraded outputs in the queue. Run a shootout to generate rollouts for blind
                grading.
              </p>
            ) : (
              <div className="divide-y divide-line">
                {ungradedQueue.map((item) => {
                  const key = `${item.runId}:${item.task.taskId}`;
                  const busy = gradingKey !== null;
                  return (
                    <div key={key} className="space-y-2.5 p-4">
                      <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-ink-3">
                        <span className="font-medium text-ink">
                          {item.modelName} · {item.task.taskId}
                        </span>
                        <span>Judge verdict hidden until graded</span>
                      </div>
                      <div className="rounded-lg border border-line bg-canvas p-3 text-[12px]">
                        <div className="mb-1 text-[11px] font-semibold text-ink-3 uppercase">
                          Prompt
                        </div>
                        <p className="text-ink-2">{item.task.prompt}</p>
                        <div className="mt-2.5 mb-1 text-[11px] font-semibold text-ink-3 uppercase">
                          Model Output
                        </div>
                        <p className="whitespace-pre-wrap text-ink">{item.task.completion}</p>
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        <input
                          type="text"
                          aria-label={`Critique for ${item.task.taskId}`}
                          value={critiques[key] ?? ""}
                          onChange={(e) =>
                            setCritiques((prev) => ({ ...prev, [key]: e.target.value }))
                          }
                          placeholder="1-line critique (optional)"
                          className="min-w-[220px] flex-1 rounded-md border border-line bg-canvas px-2.5 py-1.5 text-[12px] text-ink"
                        />
                        <button
                          type="button"
                          disabled={!client || busy}
                          onClick={() => void handleGrade(item, true)}
                          className="inline-flex items-center gap-1 rounded-md bg-ok px-3 py-1.5 text-[12px] font-medium text-white transition hover:opacity-90 disabled:opacity-50"
                        >
                          <CheckCircle2 size={13} />
                          Pass
                        </button>
                        <button
                          type="button"
                          disabled={!client || busy}
                          onClick={() => void handleGrade(item, false)}
                          className="inline-flex items-center gap-1 rounded-md bg-bad px-3 py-1.5 text-[12px] font-medium text-white transition hover:opacity-90 disabled:opacity-50"
                        >
                          <XCircle size={13} />
                          Fail
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}

      {activeTab === "gates" && (
        <div className="rounded-xl border border-line bg-surface">
          <div className="border-b border-line px-4 py-2.5">
            <h2 className="text-[13px] font-semibold">5-Gate RLVR Pipeline Tracker</h2>
            <p className="text-[11.5px] text-ink-3">
              Every gate from human judge calibration through production promotion
            </p>
          </div>
          <ol className="divide-y divide-line">
            {gates.map((gate) => {
              const isGo = gate.status === "GO";
              return (
                <li
                  key={gate.id}
                  data-testid={`pipeline-${gate.id.toLowerCase().replace(/\s+/g, "-")}`}
                  className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5"
                >
                  <div className="flex items-start gap-3">
                    {isGo ? (
                      <CheckCircle2 size={18} className="mt-0.5 shrink-0 text-ok" />
                    ) : (
                      <XCircle size={18} className="mt-0.5 shrink-0 text-ink-3" />
                    )}
                    <div>
                      <div className="text-[13px] font-semibold">
                        {gate.id}: {gate.title}
                      </div>
                      <div className="text-[12px] text-ink-2">{gate.requirement}</div>
                      <div className="mt-0.5 text-[11.5px] text-ink-3">{gate.detail}</div>
                    </div>
                  </div>
                  <span
                    className={`rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${
                      isGo ? "bg-ok/15 text-ok" : "bg-bad-soft text-bad"
                    }`}
                  >
                    {gate.status}
                  </span>
                </li>
              );
            })}
          </ol>
        </div>
      )}
    </section>
  );
}
