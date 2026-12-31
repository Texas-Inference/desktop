export type MarketingAgentRole =
  | "trend-scout"
  | "angle-strategist"
  | "x-writer"
  | "linkedin-writer"
  | "quality-gate"
  | "staging-queue";

export type MarketingChannel = "x" | "linkedin" | "reply";

export type MarketingDraftStatus = "draft" | "pending_review" | "approved" | "rejected";

export interface ProjectFolder {
  id: string;
  name: string;
  path: string;
  brandVoice: string;
  recentShippedItems: string[];
  enabled?: boolean;
}

export interface TrendSignal {
  id: string;
  topic: string;
  summary: string;
  channelHint?: MarketingChannel;
  sourceUrl?: string;
}

export type QualityIssueCode =
  "empty_draft" | "em_dash" | "en_dash" | "semicolon" | "banned_phrase" | "x_char_limit";

export interface QualityIssue {
  code: QualityIssueCode;
  message: string;
  match?: string;
}

export interface QualityReport {
  passed: boolean;
  score: number;
  issues: QualityIssue[];
  charCount: number;
}

export interface QualityGateOptions {
  channel?: MarketingChannel;
  isThread?: boolean;
  maxXChars?: number;
}

export interface MarketingDraft {
  id: string;
  projectId: string;
  channel: MarketingChannel;
  hook: string;
  body: string;
  sourceRefs: string[];
  status: MarketingDraftStatus;
  qualityReport: QualityReport;
  isThread?: boolean;
  rejectionReason?: string;
  approvedAt?: string;
}

export type PipelineRoleState = "idle" | "done" | "blocked" | "waiting_human";

export interface PipelineStepStatus {
  role: MarketingAgentRole;
  label: string;
  state: PipelineRoleState;
  summary: string;
}

export interface CoordinatorBriefResult {
  drafts: MarketingDraft[];
  pipeline: PipelineStepStatus[];
  activeProjects: ProjectFolder[];
  pendingReviewCount: number;
  blockedCount: number;
}

export const X_SINGLE_POST_LIMIT = 280;

export const BANNED_SLOP_PHRASES: readonly string[] = [
  "in today's fast-paced",
  "unlock the power",
  "game-changer",
  "game changer",
  "supercharge",
  "delve",
  "unlock",
] as const;

export const MARKETING_ROLE_META: ReadonlyArray<{
  role: MarketingAgentRole;
  label: string;
  description: string;
}> = [
  {
    role: "trend-scout",
    label: "Trend Scout",
    description: "Collects shipped milestones and active market signals across folders.",
  },
  {
    role: "angle-strategist",
    label: "Strategist",
    description: "Selects concrete proof points and channel angles per project.",
  },
  {
    role: "x-writer",
    label: "X Writer",
    description: "Drafts tight X posts within the 280 character single-post limit.",
  },
  {
    role: "linkedin-writer",
    label: "LinkedIn Writer",
    description: "Drafts structured operator updates for LinkedIn.",
  },
  {
    role: "quality-gate",
    label: "Quality Gate",
    description: "Enforces zero em dashes, en dashes, semicolons, and AI slop phrases.",
  },
  {
    role: "staging-queue",
    label: "Human Approval Queue",
    description: "Holds passing drafts for explicit human approval. Never auto-posts.",
  },
];

export const DEFAULT_PROJECT_FOLDERS: ProjectFolder[] = [
  {
    id: "texas-inference",
    name: "Texas Inference",
    path: "~/Projects/texas-inference",
    brandVoice: "Direct, technical, hardware-grounded, zero fluff.",
    recentShippedItems: [
      "Shipped cross-project desktop coordinator with local approval gates",
      "Cut cold-start KV cache transfer latency by 38% on local benches",
    ],
    enabled: true,
  },
  {
    id: "acme-studio",
    name: "Acme Studio",
    path: "~/Projects/acme-studio",
    brandVoice: "Sharp operator insights, clear product craft, concrete workflows.",
    recentShippedItems: ["Released deterministic workspace sync across active client repos"],
    enabled: true,
  },
  {
    id: "northstar-notes",
    name: "Northstar Notes",
    path: "~/Projects/northstar-notes",
    brandVoice: "Clear questioning, concise lessons, practical daily reflection.",
    recentShippedItems: ["Added 3-minute guided review prompts for daily team decisions"],
    enabled: true,
  },
];

export const DEFAULT_TREND_SIGNALS: TrendSignal[] = [
  {
    id: "sig-multi-agent-ops",
    topic: "Local multi-agent teams",
    summary: "Founders want autonomous research and drafting with strict human sign-off.",
    channelHint: "x",
  },
  {
    id: "sig-no-slop",
    topic: "Anti-slop technical writing",
    summary: "Readers immediately spot generic AI cadence and reward concrete shipping logs.",
    channelHint: "linkedin",
  },
];

function escapeRegex(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** Formats hook and body into the exact text evaluated by the quality gate and copied by users. */
export function formatDraftText(draft: Pick<MarketingDraft, "hook" | "body">): string {
  const hook = draft.hook.trim();
  const body = draft.body.trim();
  if (!hook) return body;
  if (!body) return hook;
  return `${hook}\n\n${body}`;
}

/**
 * Deterministic No-Slop Quality Gate.
 * Flags em dashes, en dashes, semicolons, banned AI-slop phrases, and single X post overflow.
 */
export function runNoSlopQualityGate(
  text: string,
  options: QualityGateOptions = {},
): QualityReport {
  const trimmed = text.trim();
  const issues: QualityIssue[] = [];
  let penalty = 0;

  if (!trimmed) {
    return {
      passed: false,
      score: 0,
      charCount: 0,
      issues: [
        {
          code: "empty_draft",
          message: "Draft text cannot be empty.",
        },
      ],
    };
  }

  const emDashCount = (trimmed.match(/\u2014/g) ?? []).length;
  if (emDashCount > 0) {
    issues.push({
      code: "em_dash",
      message: `Remove ${emDashCount === 1 ? "em dash" : `${emDashCount} em dashes`} (—).`,
      match: "—",
    });
    penalty += 20 * emDashCount;
  }

  const enDashCount = (trimmed.match(/\u2013/g) ?? []).length;
  if (enDashCount > 0) {
    issues.push({
      code: "en_dash",
      message: `Remove ${enDashCount === 1 ? "en dash" : `${enDashCount} en dashes`} (–).`,
      match: "–",
    });
    penalty += 20 * enDashCount;
  }

  const semicolonCount = (trimmed.match(/;/g) ?? []).length;
  if (semicolonCount > 0) {
    issues.push({
      code: "semicolon",
      message: `Remove ${semicolonCount === 1 ? "semicolon" : `${semicolonCount} semicolons`} (;).`,
      match: ";",
    });
    penalty += 20 * semicolonCount;
  }

  // Track already-matched spans so "unlock the power" does not double-flag "unlock".
  const lower = trimmed.toLowerCase();
  const matchedSpans: Array<[number, number]> = [];
  const overlapsExisting = (start: number, end: number) =>
    matchedSpans.some(([s, e]) => start < e && end > s);

  for (const phrase of BANNED_SLOP_PHRASES) {
    const pattern = new RegExp(`\\b${escapeRegex(phrase)}\\b`, "gi");
    let match: RegExpExecArray | null;
    while ((match = pattern.exec(lower)) !== null) {
      const start = match.index;
      const end = start + match[0].length;
      if (overlapsExisting(start, end)) continue;
      matchedSpans.push([start, end]);
      issues.push({
        code: "banned_phrase",
        message: `Remove banned AI-slop phrase "${phrase}".`,
        match: trimmed.slice(start, end),
      });
      penalty += 20;
    }
  }

  const maxXChars = options.maxXChars ?? X_SINGLE_POST_LIMIT;
  if (options.channel === "x" && !options.isThread && trimmed.length > maxXChars) {
    issues.push({
      code: "x_char_limit",
      message: `Single X post exceeds ${maxXChars} characters (${trimmed.length}/${maxXChars}). Shorten it or mark as a thread.`,
    });
    penalty += 25;
  }

  const score = Math.max(0, Math.min(100, 100 - penalty));
  return {
    passed: issues.length === 0,
    score,
    issues,
    charCount: trimmed.length,
  };
}

function truncateToLimit(text: string, limit: number): string {
  if (text.length <= limit) return text;
  const sliced = text.slice(0, Math.max(0, limit - 3)).trimEnd();
  return `${sliced}...`;
}

function buildXDraft(
  project: ProjectFolder,
  shipped: string,
  signal: TrendSignal | undefined,
): MarketingDraft {
  const hook = `${project.name} update: ${shipped}.`;
  const angle = signal
    ? `Built for ${signal.topic.toLowerCase()}. Every post stays in local review until approved.`
    : "Built in the open with real benchmarks and human sign-off.";

  const combined = `${hook}\n\n${angle}`;
  let finalHook = hook;
  let finalBody = angle;

  if (combined.length > X_SINGLE_POST_LIMIT) {
    const availableForBody = X_SINGLE_POST_LIMIT - hook.length - 2;
    if (availableForBody >= 24) {
      finalBody = truncateToLimit(angle, availableForBody);
    } else {
      finalHook = truncateToLimit(hook, X_SINGLE_POST_LIMIT);
      finalBody = "";
    }
  }

  const qualityReport = runNoSlopQualityGate(
    formatDraftText({ hook: finalHook, body: finalBody }),
    {
      channel: "x",
      isThread: false,
    },
  );

  return {
    id: `draft-${project.id}-x`,
    projectId: project.id,
    channel: "x",
    hook: finalHook,
    body: finalBody,
    sourceRefs: [`${project.path} :: ${shipped}`, ...(signal ? [`signal:${signal.id}`] : [])],
    status: qualityReport.passed ? "pending_review" : "draft",
    qualityReport,
    isThread: false,
  };
}

function buildLinkedInDraft(
  project: ProjectFolder,
  shippedItems: string[],
  signal: TrendSignal | undefined,
): MarketingDraft {
  const lead = shippedItems[0] ?? "Shipped a new milestone";
  const hook = `What we shipped in ${project.name} this week: ${lead}.`;
  const bullets = shippedItems.map((item) => `- ${item}`).join("\n");
  const signalLine = signal
    ? `Why it matters now: ${signal.summary}`
    : "Why it matters now: concrete shipping logs beat vague announcements.";
  const voiceLine = `Voice check: ${project.brandVoice}`;
  const body = `${bullets}\n\n${signalLine}\n\n${voiceLine}\n\nNothing here auto-posts. Every draft waits for explicit review.`;

  const qualityReport = runNoSlopQualityGate(formatDraftText({ hook, body }), {
    channel: "linkedin",
  });

  return {
    id: `draft-${project.id}-linkedin`,
    projectId: project.id,
    channel: "linkedin",
    hook,
    body,
    sourceRefs: [
      ...shippedItems.map((item) => `${project.path} :: ${item}`),
      ...(signal ? [`signal:${signal.id}`] : []),
    ],
    status: qualityReport.passed ? "pending_review" : "draft",
    qualityReport,
  };
}

function buildReplyDraft(
  project: ProjectFolder,
  shipped: string,
  signal: TrendSignal,
): MarketingDraft {
  const hook = `We just ran into this on ${project.name}.`;
  const body = `${shipped}. ${signal.summary} Happy to share the concrete numbers if useful.`;
  const qualityReport = runNoSlopQualityGate(formatDraftText({ hook, body }), {
    channel: "reply",
  });

  return {
    id: `draft-${project.id}-reply`,
    projectId: project.id,
    channel: "reply",
    hook,
    body,
    sourceRefs: [`${project.path} :: ${shipped}`, `signal:${signal.id}`],
    status: qualityReport.passed ? "pending_review" : "draft",
    qualityReport,
  };
}

/**
 * Synthesizes shipped milestones across connected project folders into channel-specific
 * drafts, runs the No-Slop Quality Gate on every draft, and stages passing drafts in
 * `pending_review` (blocking failing drafts in `draft` until revised).
 */
export function coordinateCrossProjectBrief(
  projects: ProjectFolder[],
  signals: TrendSignal[] = [],
): CoordinatorBriefResult {
  const activeProjects = projects.filter((p) => p.enabled !== false);
  const xSignal = signals.find((s) => s.channelHint === "x") ?? signals[0];
  const linkedInSignal = signals.find((s) => s.channelHint === "linkedin") ?? signals[0];
  const replySignals = signals.filter((s) => s.channelHint === "reply");

  const drafts: MarketingDraft[] = [];

  activeProjects.forEach((project, idx) => {
    const shippedItems = project.recentShippedItems.map((s) => s.trim()).filter(Boolean);
    const primaryShipped = shippedItems[0];
    if (!primaryShipped) return;

    drafts.push(buildXDraft(project, primaryShipped, xSignal));
    drafts.push(buildLinkedInDraft(project, shippedItems, linkedInSignal));

    const replySignal = replySignals[idx];
    if (replySignal) {
      drafts.push(buildReplyDraft(project, primaryShipped, replySignal));
    }
  });

  const pendingReviewCount = drafts.filter((d) => d.status === "pending_review").length;
  const blockedCount = drafts.filter((d) => !d.qualityReport.passed).length;

  const pipeline = buildPipelineStatus(activeProjects, signals, drafts);

  return {
    drafts,
    pipeline,
    activeProjects,
    pendingReviewCount,
    blockedCount,
  };
}

/** Builds the 6-role pipeline status bar from the current projects, signals, and drafts. */
export function buildPipelineStatus(
  activeProjects: ProjectFolder[],
  signals: TrendSignal[],
  drafts: MarketingDraft[],
): PipelineStepStatus[] {
  const hasProjects = activeProjects.length > 0;
  const xCount = drafts.filter((d) => d.channel === "x").length;
  const linkedInCount = drafts.filter((d) => d.channel === "linkedin").length;
  const passedCount = drafts.filter((d) => d.qualityReport.passed).length;
  const blockedCount = drafts.filter((d) => !d.qualityReport.passed).length;
  const pendingCount = drafts.filter((d) => d.status === "pending_review").length;
  const approvedCount = drafts.filter((d) => d.status === "approved").length;

  return [
    {
      role: "trend-scout",
      label: "Trend Scout",
      state: hasProjects ? "done" : "idle",
      summary: hasProjects
        ? `${activeProjects.length} folders, ${signals.length} signals`
        : "No active folders",
    },
    {
      role: "angle-strategist",
      label: "Strategist",
      state: drafts.length > 0 ? "done" : "idle",
      summary: drafts.length > 0 ? `${drafts.length} channel angles` : "Waiting for milestones",
    },
    {
      role: "x-writer",
      label: "X Writer",
      state: xCount > 0 ? "done" : "idle",
      summary: `${xCount} X ${xCount === 1 ? "draft" : "drafts"}`,
    },
    {
      role: "linkedin-writer",
      label: "LinkedIn Writer",
      state: linkedInCount > 0 ? "done" : "idle",
      summary: `${linkedInCount} LinkedIn ${linkedInCount === 1 ? "draft" : "drafts"}`,
    },
    {
      role: "quality-gate",
      label: "Quality Gate",
      state: drafts.length === 0 ? "idle" : blockedCount > 0 ? "blocked" : "done",
      summary:
        drafts.length === 0
          ? "Ready"
          : blockedCount > 0
            ? `${blockedCount} blocked, ${passedCount} passed`
            : `${passedCount}/${drafts.length} passed`,
    },
    {
      role: "staging-queue",
      label: "Human Approval Queue",
      state: pendingCount > 0 ? "waiting_human" : approvedCount > 0 ? "done" : "idle",
      summary:
        pendingCount > 0
          ? `${pendingCount} waiting for approval`
          : approvedCount > 0
            ? `${approvedCount} approved`
            : "Queue empty",
    },
  ];
}

/** Returns true only when a draft passes the No-Slop Quality Gate and is eligible for approval. */
export function canApproveDraft(draft: MarketingDraft): boolean {
  if (!draft.qualityReport.passed) return false;
  const fresh = runNoSlopQualityGate(formatDraftText(draft), {
    channel: draft.channel,
    isThread: draft.isThread,
  });
  return fresh.passed;
}

/**
 * Pure state transition: approves a draft only if it passes the No-Slop Quality Gate.
 * Throws if `qualityReport.passed === false` or if re-checking the current text fails.
 */
export function approveDraft(
  draft: MarketingDraft,
  nowIso: string = new Date().toISOString(),
): MarketingDraft {
  const freshReport = runNoSlopQualityGate(formatDraftText(draft), {
    channel: draft.channel,
    isThread: draft.isThread,
  });
  if (!draft.qualityReport.passed || !freshReport.passed) {
    throw new Error(
      "Cannot approve a draft that failed the No-Slop Quality Gate. Revise it first.",
    );
  }
  return {
    ...draft,
    status: "approved",
    qualityReport: freshReport,
    rejectionReason: undefined,
    approvedAt: nowIso,
  };
}

/** Pure state transition: rejects a draft with an optional reason. */
export function rejectDraft(draft: MarketingDraft, reason?: string): MarketingDraft {
  return {
    ...draft,
    status: "rejected",
    approvedAt: undefined,
    rejectionReason: reason?.trim() || undefined,
  };
}

/**
 * Pure state transition: revises a draft's hook/body/thread flag and re-runs the No-Slop
 * Quality Gate. Passing revisions enter `pending_review`; failing revisions stay in `draft`.
 */
export function reviseDraft(
  draft: MarketingDraft,
  patch: { hook?: string; body?: string; isThread?: boolean },
): MarketingDraft {
  const nextHook = patch.hook !== undefined ? patch.hook : draft.hook;
  const nextBody = patch.body !== undefined ? patch.body : draft.body;
  const nextIsThread = patch.isThread !== undefined ? patch.isThread : draft.isThread;

  const qualityReport = runNoSlopQualityGate(formatDraftText({ hook: nextHook, body: nextBody }), {
    channel: draft.channel,
    isThread: nextIsThread,
  });

  return {
    ...draft,
    hook: nextHook,
    body: nextBody,
    isThread: nextIsThread,
    qualityReport,
    status: qualityReport.passed ? "pending_review" : "draft",
    approvedAt: undefined,
    rejectionReason: undefined,
  };
}

const MAX_FEEDBACK_CHARS = 500;
const MAX_RECEIPT_TITLE_CHARS = 140;
const INVISIBLE_CHARS_RE =
  /[\u00AD\u0600-\u0605\u061C\u06DD\u070F\u0890\u0891\u08E2\u180E\u200B-\u200F\u2028-\u202E\u2060-\u2064\u2066-\u206F\uFEFF\uFFF9-\uFFFB\u{110BD}\u{110CD}\u{13430}-\u{1343F}\u{1BCA0}-\u{1BCA3}\u{1D173}-\u{1D17A}\u{E0001}-\u{E007F}]/gu;

/**
 * Sanitizes untrusted pasted X/community feedback before queueing it as a scoped
 * `Audit` ticket: strips Unicode invisible/bidi characters, replaces control
 * characters with spaces, collapses whitespace, and enforces a 500-char cap.
 */
export function sanitizeFeedbackText(raw: string): string {
  const withoutInvisible = raw.replace(INVISIBLE_CHARS_RE, "");
  let out = "";
  for (const ch of withoutInvisible) {
    const code = ch.charCodeAt(0);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) {
      out += " ";
    } else {
      out += ch;
    }
  }
  return out.replace(/\s+/g, " ").trim().slice(0, MAX_FEEDBACK_CHARS);
}

export interface VerifiedShipReceiptInput {
  id: string;
  projectId: string;
  title: string;
  commitSha?: string | null;
  summary: string;
}

/**
 * Stages a verified ship receipt through `runNoSlopQualityGate` strictly as
 * `pending_review` (or `draft` if the gate fails). Never auto-approves or
 * auto-posts without human action (RFC-1 L5).
 */
export function stageShipReceiptDraft(ship: VerifiedShipReceiptInput): MarketingDraft {
  const cleanTitle = sanitizeFeedbackText(ship.title)
    .replace(/[\u2014\u2013;]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, MAX_RECEIPT_TITLE_CHARS)
    .trim();
  const cleanSummary = sanitizeFeedbackText(ship.summary)
    .replace(/[\u2014\u2013;]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  const shortSha =
    ship.commitSha && /^[0-9a-f]{7,40}$/i.test(ship.commitSha.trim())
      ? ship.commitSha.trim().slice(0, 7).toLowerCase()
      : null;

  const hook = shortSha
    ? `Shipped ${cleanTitle || "verified update"} (${shortSha}).`
    : `Shipped ${cleanTitle || "verified update"}.`;
  const maxBodyLen = Math.max(0, X_SINGLE_POST_LIMIT - hook.length - 2);
  const body = (cleanSummary || "Passed automated verification and adversarial audit.")
    .slice(0, maxBodyLen)
    .trim();

  const qualityReport = runNoSlopQualityGate(formatDraftText({ hook, body }), {
    channel: "x",
    isThread: false,
  });

  return {
    id: `receipt-${ship.id}`,
    projectId: ship.projectId,
    channel: "x",
    hook,
    body,
    sourceRefs: shortSha ? [shortSha] : [ship.id],
    status: qualityReport.passed ? "pending_review" : "draft",
    qualityReport,
    isThread: false,
  };
}
