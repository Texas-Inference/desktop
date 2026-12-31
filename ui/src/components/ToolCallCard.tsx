import {
  ArrowRight,
  BookOpen,
  Check,
  ChevronRight,
  OctagonAlert,
  FilePen,
  FolderPlus,
  ListChecks,
  Plug,
  Terminal,
  Users,
  Wrench,
  X,
  type LucideIcon,
} from "lucide-react";
import { useState } from "react";
import type { ToolCategory } from "../core/types.gen";
import { autoModeAsks } from "../lib/autoMode";
import { answeredText } from "../lib/escalation";
import { withCd } from "../lib/commands";
import { ESCALATE_TOOL, RECOVERY_TOOL, toolLabel } from "../lib/tools";
import { lookupSettled, useApprovals, type Settled } from "../stores/approvals";
import type { ToolState } from "../stores/events";
import { useCommandActions } from "./commandActions";
import { CommandOutput } from "./CommandOutput";
import { SubagentGroup } from "./SubagentGroup";
import { Spinner } from "./ui";

export const CATEGORY_ICON: Record<ToolCategory, LucideIcon> = {
  skill: BookOpen,
  file: FilePen,
  read: BookOpen,
  command: Terminal,
  subagent: Users,
  tasks: ListChecks,
  mcp: Plug,
  other: Wrench,
};

/** The muted line under a call the auto mode rules approved (spec 6.8.1). */
export const AUTO_MODE_TEXT = "Auto-approved (auto mode)";

/**
 * Reasons the UI refuses the "auto mode" label for a policy decision: the
 * call is one auto mode must always ask for. Empty when the label is fine.
 */
export function autoModeFault(s: Settled, root: string | null): string[] {
  if (s.by !== "policy" || !s.autoMode || !s.approval) return [];
  return autoModeAsks(s.approval, root ?? "/");
}

export function settledText(s: Settled, root: string | null = null): string {
  if (s.by === "policy" && s.autoMode) {
    const fault = autoModeFault(s, root);
    return fault.length > 0
      ? `Policy fault: auto mode never approves this (${fault.join(", ")})`
      : AUTO_MODE_TEXT;
  }
  if (s.by === "policy") {
    return s.reason.startsWith("Auto-approved") ? s.reason : `Auto-approved: ${s.reason}`;
  }
  switch (s.decision) {
    case "allow_once":
      return "Allowed once by you";
    case "allow_chat":
      return "Allowed for this chat by you";
    case "allow_always":
      return "Always allowed by you";
    case "deny":
      return "Denied by you";
    case "cancelled":
      return "Cancelled";
  }
}

export function StatusMark({ status }: { status: ToolState["status"] }) {
  if (status === "completed") return <Check size={13} aria-label="Done" className="text-ok" />;
  if (status === "failed") return <X size={13} aria-label="Failed" className="text-bad" />;
  return <Spinner size={12} className="text-accent" />;
}

export interface ToolCallCardProps {
  tool: ToolState;
  tools: Record<string, ToolState>;
  settled: Record<string, Settled>;
  chatId?: string;
  /** Approvals waiting inside a subagent, by subagent session id. */
  waitingSessions?: Set<string>;
  nested?: boolean;
}

/** One tool call, labeled by category (spec 9.1). */
export function ToolCallCard({
  tool,
  tools,
  settled,
  chatId,
  waitingSessions,
  nested = false,
}: ToolCallCardProps) {
  const [open, setOpen] = useState(false);
  const actions = useCommandActions();
  const { call, status, result } = tool;

  if (call.tool === RECOVERY_TOOL) return <RecoveredRow tool={tool} />;
  if (call.tool === ESCALATE_TOOL) return <EscalatedRow tool={tool} />;

  if (call.category === "subagent") {
    return (
      <SubagentGroup
        tool={tool}
        tools={tools}
        settled={settled}
        chatId={chatId}
        waitingSessions={waitingSessions}
      />
    );
  }

  const label = toolLabel(call, status, result);
  const Icon = call.tool === "ti-files__make_dir" ? FolderPlus : CATEGORY_ICON[call.category];
  const decision = lookupSettled(settled, call.id, chatId);
  const command = call.category === "command";
  const cwd = call.workingDir ?? actions.root;
  const fault = decision ? autoModeFault(decision, actions.root) : [];

  return (
    <div
      id={`tool-${call.id}`}
      className="anim-rise scroll-mt-6"
      data-tool={call.tool}
      data-nested={nested || undefined}
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="group flex w-full items-center gap-2 rounded-md py-[3px] text-left text-[12.5px] text-ink-2 hover:text-ink"
      >
        <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md border border-line bg-surface text-ink-3 group-hover:text-ink-2">
          <Icon size={11.5} />
        </span>
        <span className="flex min-w-0 flex-1 items-baseline gap-1.5">
          <span className="shrink-0">{label.verb}</span>
          {label.target && !command && (
            <code className="min-w-0 truncate font-mono text-[11.5px] text-ink">
              {label.target}
            </code>
          )}
          {label.target && command && (
            <code className="min-w-0 truncate font-mono text-[11.5px] text-ink">
              {label.target}
            </code>
          )}
          {label.stat && (
            <span className="shrink-0 truncate font-mono text-[11px] text-ink-3">{label.stat}</span>
          )}
        </span>
        <StatusMark status={status} />
        <ChevronRight
          size={12}
          className={`shrink-0 text-ink-3 opacity-0 transition group-hover:opacity-100 ${open ? "rotate-90 opacity-100" : ""}`}
        />
      </button>
      {decision && (
        <p
          data-settled={decision.autoMode ? "auto-mode" : decision.by}
          className={`ml-7 text-[11px] ${
            fault.length > 0
              ? "font-medium text-bad"
              : decision.by === "user"
                ? decision.decision === "deny"
                  ? "text-bad"
                  : "text-amber"
                : "text-ink-3"
          }`}
        >
          {settledText(decision, actions.root)}
        </p>
      )}
      {command && (status !== "pending" || tool.output) && (
        <div className="mt-1.5 mb-1 ml-7">
          <CommandOutput
            command={label.target ?? ""}
            output={
              tool.output ||
              (status === "completed" || status === "failed" ? (result?.text ?? "") : "")
            }
            status={status}
            exitCode={result?.exitCode}
            pid={tool.pid}
            truncated={tool.outputTruncated}
            cwd={cwd}
            rerunDisabled={actions.busy}
            onRerun={
              actions.rerun && cwd
                ? () => actions.rerun?.(tool, withCd(cwd, label.target ?? ""))
                : undefined
            }
            onOpenTerminal={
              actions.openTerminal && cwd ? () => actions.openTerminal?.(cwd) : undefined
            }
            onOpenExternal={
              actions.openExternal && cwd ? () => actions.openExternal?.(cwd) : undefined
            }
          />
        </div>
      )}
      {open && (
        <div className="mt-1 mb-1.5 ml-7 space-y-1.5 rounded-md border border-line bg-surface p-2.5 text-[11.5px]">
          <div className="flex gap-2 text-ink-3">
            <span>Tool</span>
            <code className="font-mono text-ink">{call.tool}</code>
            <span>from</span>
            <code className="font-mono text-ink">{call.extension}</code>
          </div>
          <pre className="max-h-40 overflow-auto font-mono text-[11px] whitespace-pre-wrap text-ink-2">
            {JSON.stringify(call.args, null, 2)}
          </pre>
          {result && !command && (
            <pre className="max-h-40 overflow-auto border-t border-line pt-1.5 font-mono text-[11px] whitespace-pre-wrap text-ink-2">
              {result.text}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}

/** Consecutive reads collapse into one row: "Read 3 files". */
export function ReadGroup({ items }: { items: ToolState[] }) {
  const [open, setOpen] = useState(false);
  const running = items.some((t) => t.status === "pending" || t.status === "in_progress");
  return (
    <div className="anim-rise">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="group flex w-full items-center gap-2 py-[3px] text-left text-[12.5px] text-ink-2 hover:text-ink"
      >
        <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md border border-line bg-surface text-ink-3">
          <BookOpen size={11.5} />
        </span>
        <span className="flex-1">
          Read {items.length} {items.length === 1 ? "file" : "files"}
        </span>
        {running ? (
          <Spinner size={12} className="text-accent" />
        ) : (
          <Check size={13} className="text-ok" />
        )}
        <ChevronRight size={12} className={`text-ink-3 transition ${open ? "rotate-90" : ""}`} />
      </button>
      {open && (
        <ul className="mt-0.5 ml-7 space-y-0.5 border-l border-line pl-3">
          {items.map((t) => (
            <li key={t.call.id} className="font-mono text-[11.5px] text-ink-2">
              {toolLabel(t.call, t.status).target}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** An automatic recovery (spec 9.4): compact, so the user sees it without being asked. */
export function RecoveredRow({ tool }: { tool: ToolState }) {
  const label = toolLabel(tool.call, tool.status);
  return (
    <div
      id={`tool-${tool.call.id}`}
      role="note"
      aria-label="Recovered"
      data-recovered=""
      className="anim-rise my-0.5 flex scroll-mt-6 items-center gap-2 rounded-md border border-ok/25 bg-ok-soft/70 px-2 py-[5px] text-[12px]"
    >
      <span className="flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-md bg-surface text-ok">
        <Wrench size={10.5} />
      </span>
      <span className="shrink-0 font-semibold text-ok">Recovered</span>
      <span className="min-w-0 flex-1 truncate text-ink-2" title={label.stat}>
        {label.stat}
      </span>
    </div>
  );
}

/** The lead's escalation call in the chat: points to the decision card, then shows the answer. */
export function EscalatedRow({ tool }: { tool: ToolState }) {
  const escalation = useApprovals((s) =>
    Object.values(s.escalationById).find((e) => e.toolCallId === tool.call.id),
  );
  const answer = useApprovals((s) => (escalation ? s.escalationAnswers[escalation.id] : undefined));
  const label = toolLabel(tool.call, tool.status);
  const pending = escalation && !answer;
  return (
    <div
      id={`tool-${tool.call.id}`}
      data-escalated-row=""
      className={`anim-rise my-0.5 flex scroll-mt-6 items-center gap-2 rounded-md border px-2 py-[5px] text-[12px] ${
        pending ? "border-decide-line bg-decide-soft" : "border-line bg-surface"
      }`}
    >
      <span className="flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-md bg-surface text-decide">
        <OctagonAlert size={10.5} />
      </span>
      <span className={`shrink-0 font-semibold ${pending ? "text-decide" : "text-ink-2"}`}>
        {pending ? "Needs a decision" : "Escalated"}
      </span>
      <span className="min-w-0 flex-1 truncate text-ink-2">{escalation?.title ?? label.stat}</span>
      {answer && (
        <span className="shrink-0 text-[11px] text-ink-3">
          {answeredText(answer.answer, answer.text)}
        </span>
      )}
      {pending && (
        <a
          href="#escalation-card"
          onClick={(e) => {
            e.preventDefault();
            document
              .getElementById(`escalation-${escalation.id}`)
              ?.scrollIntoView?.({ block: "center", behavior: "smooth" });
          }}
          className="inline-flex shrink-0 items-center gap-0.5 text-[11.5px] font-medium text-decide hover:underline"
        >
          Decide
          <ArrowRight size={11} />
        </a>
      )}
    </div>
  );
}
