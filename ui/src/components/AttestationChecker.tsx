import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Loader2,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  ShieldX,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { AttestationReport, AttestationStep } from "../core/client";

export interface AttestationCheckerProps {
  /** Live verification callback backed by the Tauri/Rust attestation verifier. */
  onVerify?: () => Promise<AttestationReport>;
  /** Optional initial report (useful in tests or preloaded states). */
  initialReport?: AttestationReport | null;
  /** Whether to run an automatic verification on mount or endpoint change (default true). */
  autoVerify?: boolean;
  /**
   * Key representing the active endpoint / transport / API key state.
   * Whenever this changes, any cached attestation status is cleared immediately
   * and live re-verification runs (if `autoVerify` is true) so no stale badge
   * survives an endpoint or credential switch.
   */
  endpointKey?: string | number;
}

const REQUIRED_STEP_IDS = [
  "no_plaintext_leaves_device",
  "nvidia_attestation",
  "tdx_attestation",
  "worker_attestation",
] as const;

const DEFAULT_STEPS: AttestationStep[] = [
  {
    id: "no_plaintext_leaves_device",
    label: "No plaintext leaves device",
    status: "unverified",
    detail: "Run Verify to confirm client-side key encapsulation.",
  },
  {
    id: "nvidia_attestation",
    label: "NVIDIA attestation",
    status: "unverified",
    detail: "Run Verify to check the NVIDIA CC GPU quote.",
  },
  {
    id: "tdx_attestation",
    label: "TDX attestation",
    status: "unverified",
    detail: "Run Verify to check Intel TDX Quote v4.",
  },
  {
    id: "worker_attestation",
    label: "Worker attestation",
    status: "unverified",
    detail: "Run Verify to confirm the admitted worker manifest.",
  },
];

type EffectiveState = "checking" | "verified" | "local_dev" | "unverified" | "error" | "idle";

function isNonHttpsOrLoopbackEndpoint(endpoint: string): boolean {
  const trimmed = endpoint.trim();
  if (!trimmed) return true;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "https:") return true;
    const host = parsed.hostname.toLowerCase();
    return host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "[::1]";
  } catch {
    return true;
  }
}

function hasAllCanonicalStepsVerified(steps: AttestationStep[]): boolean {
  if (steps.length !== REQUIRED_STEP_IDS.length) return false;
  const byId = new Map(steps.map((s) => [s.id, s.status]));
  return REQUIRED_STEP_IDS.every((id) => byId.get(id) === "verified");
}

function effectiveStateOf(report: AttestationReport | null, busy: boolean): EffectiveState {
  if (busy && !report) return "checking";
  if (!report) return "idle";
  const allStepsVerified = hasAllCanonicalStepsVerified(report.steps);
  const insecureEndpoint = isNonHttpsOrLoopbackEndpoint(report.endpoint);
  if (report.overall === "verified" && allStepsVerified && !insecureEndpoint) {
    return "verified";
  }
  if (report.overall === "local_dev") return "local_dev";
  if (report.overall === "error") return "error";
  return "unverified";
}

function pillPresentation(state: EffectiveState): {
  label: string;
  classes: string;
  Icon: typeof ShieldCheck;
} {
  switch (state) {
    case "verified":
      return {
        label: "Verified",
        classes: "border-ok/30 bg-ok-soft text-ok",
        Icon: ShieldCheck,
      };
    case "local_dev":
      return {
        label: "Local Dev",
        classes: "border-amber-line/50 bg-amber-soft text-amber",
        Icon: ShieldAlert,
      };
    case "unverified":
      return {
        label: "Not Attested",
        classes: "border-amber-line/50 bg-amber-soft text-amber",
        Icon: ShieldAlert,
      };
    case "error":
      return {
        label: "Check Failed",
        classes: "border-bad/30 bg-bad-soft text-bad",
        Icon: ShieldX,
      };
    case "checking":
      return {
        label: "Verifying",
        classes: "border-line bg-surface text-ink-2",
        Icon: ShieldAlert,
      };
    default:
      return {
        label: "Not Checked",
        classes: "border-line bg-surface text-ink-2",
        Icon: ShieldAlert,
      };
  }
}

function StepIcon({ status }: { status: AttestationStep["status"] }) {
  if (status === "verified") {
    return <CheckCircle2 size={13} className="mt-0.5 shrink-0 text-ok" aria-hidden="true" />;
  }
  if (status === "failed") {
    return <XCircle size={13} className="mt-0.5 shrink-0 text-bad" aria-hidden="true" />;
  }
  return <AlertTriangle size={13} className="mt-0.5 shrink-0 text-amber" aria-hidden="true" />;
}

/**
 * Collapsible top-left live security attestation checker.
 * Collapsed by default into a compact status pill, expanding to show all 4
 * hardware and encryption checks plus an explicit live Verify button.
 */
export function AttestationChecker({
  onVerify,
  initialReport = null,
  autoVerify = true,
  endpointKey = "",
}: AttestationCheckerProps) {
  const [expanded, setExpanded] = useState(false);
  const [trackedEndpointKey, setTrackedEndpointKey] = useState(endpointKey);
  const [report, setReport] = useState<AttestationReport | null>(initialReport);
  const [busy, setBusy] = useState(() => Boolean(autoVerify && onVerify && !initialReport));
  const mountedRef = useRef(true);
  const runIdRef = useRef(0);
  const initialKeyRef = useRef(endpointKey);

  if (trackedEndpointKey !== endpointKey) {
    setTrackedEndpointKey(endpointKey);
    setReport(null);
    setBusy(Boolean(autoVerify && onVerify));
  }

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const toErrorReport = (err: unknown): AttestationReport => {
    const message = err instanceof Error ? err.message : "Attestation verifier returned an error.";
    return {
      overall: "error",
      endpoint: "Unavailable",
      checkedAt: new Date().toISOString(),
      summary: message,
      steps: DEFAULT_STEPS.map((s) => ({
        ...s,
        status: "failed",
        detail: "Verification request failed before receiving a quote.",
      })),
    };
  };

  const runVerify = useCallback(async () => {
    if (!onVerify) return;
    const myRun = ++runIdRef.current;
    setBusy(true);
    try {
      const next = await onVerify();
      if (!mountedRef.current || runIdRef.current !== myRun) return;
      setReport(next);
    } catch (err) {
      if (!mountedRef.current || runIdRef.current !== myRun) return;
      setReport(toErrorReport(err));
    } finally {
      if (mountedRef.current && runIdRef.current === myRun) {
        setBusy(false);
      }
    }
  }, [onVerify]);

  useEffect(() => {
    const isInitialKey = endpointKey === initialKeyRef.current;
    if (!autoVerify || !onVerify || (isInitialKey && initialReport)) {
      return () => {
        runIdRef.current += 1;
      };
    }

    const myRun = ++runIdRef.current;
    let cancelled = false;
    void onVerify()
      .then((next) => {
        if (cancelled || !mountedRef.current || runIdRef.current !== myRun) return;
        setReport(next);
        setBusy(false);
      })
      .catch((err: unknown) => {
        if (cancelled || !mountedRef.current || runIdRef.current !== myRun) return;
        setReport(toErrorReport(err));
        setBusy(false);
      });
    return () => {
      cancelled = true;
      runIdRef.current += 1;
    };
  }, [autoVerify, endpointKey, initialReport, onVerify]);

  const steps = report?.steps.length ? report.steps : DEFAULT_STEPS;
  const verifiedCount = steps.filter((s) => s.status === "verified").length;
  const state = effectiveStateOf(report, busy);
  const { label, classes, Icon } = pillPresentation(state);

  return (
    <div data-testid="attestation-checker" className="px-3 pb-2.5">
      <button
        type="button"
        aria-expanded={expanded}
        aria-controls="attestation-checker-panel"
        onClick={() => setExpanded((open) => !open)}
        className={`flex w-full items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-left text-[11.5px] font-medium transition-colors ${classes}`}
      >
        {busy ? (
          <Loader2 size={13} className="shrink-0 animate-spin" aria-hidden="true" />
        ) : (
          <Icon size={13} className="shrink-0" aria-hidden="true" />
        )}
        <span className="min-w-0 flex-1 truncate">{label}</span>
        <span
          data-testid="attestation-tally"
          className="shrink-0 font-mono text-[10.5px] opacity-85 tabular-nums"
        >
          {verifiedCount}/{steps.length}
        </span>
        {expanded ? (
          <ChevronUp size={13} className="shrink-0 opacity-75" aria-hidden="true" />
        ) : (
          <ChevronDown size={13} className="shrink-0 opacity-75" aria-hidden="true" />
        )}
      </button>

      {expanded && (
        <div
          id="attestation-checker-panel"
          role="region"
          aria-label="Live security attestation"
          className="mt-1.5 space-y-2 rounded-lg border border-line bg-surface p-2.5 shadow-card"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-semibold tracking-[0.02em] text-ink uppercase">
              Security Attestation
            </span>
            <button
              type="button"
              disabled={busy || !onVerify}
              onClick={() => void runVerify()}
              className="inline-flex shrink-0 items-center gap-1 rounded-md border border-line-strong bg-canvas px-2 py-0.5 text-[11px] font-medium text-ink transition-colors hover:border-ink-3 disabled:opacity-50"
            >
              <RefreshCw size={11} className={busy ? "animate-spin" : ""} aria-hidden="true" />
              {busy ? "Verifying..." : "Verify"}
            </button>
          </div>

          <ul className="space-y-1.5">
            {steps.map((step) => (
              <li
                key={step.id}
                data-testid={`attestation-step-${step.id}`}
                data-status={step.status}
                className="flex items-start gap-1.5 rounded-md bg-sunken/70 px-2 py-1.5"
              >
                <StepIcon status={step.status} />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center justify-between gap-1">
                    <span className="truncate text-[11.5px] font-medium text-ink">
                      {step.label}
                    </span>
                    <span
                      className={`shrink-0 text-[10px] font-medium ${
                        step.status === "verified"
                          ? "text-ok"
                          : step.status === "failed"
                            ? "text-bad"
                            : "text-amber"
                      }`}
                    >
                      {step.status === "verified"
                        ? "Verified"
                        : step.status === "failed"
                          ? "Failed"
                          : "Unverified"}
                    </span>
                  </div>
                  <p className="mt-0.5 text-[10.5px] leading-snug text-ink-3">{step.detail}</p>
                </div>
              </li>
            ))}
          </ul>

          {report && (
            <div className="space-y-1 border-t border-line pt-1.5">
              <p
                data-testid="attestation-summary"
                className={`text-[10.5px] leading-snug ${
                  state === "verified" ? "text-ok" : state === "error" ? "text-bad" : "text-ink-2"
                }`}
              >
                {report.summary}
              </p>
              <p title={report.endpoint} className="truncate font-mono text-[10px] text-ink-3">
                {report.endpoint}
              </p>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
