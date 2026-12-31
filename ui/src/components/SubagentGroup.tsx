import { CircleAlert, Users } from "lucide-react";
import { roleOfArgs } from "../lib/roles";
import { toolLabel } from "../lib/tools";
import type { Settled } from "../stores/approvals";
import type { ToolState } from "../stores/events";
import { RoleChip } from "./RoleChip";
import { StatusMark, ToolCallCard } from "./ToolCallCard";

export interface SubagentGroupProps {
  tool: ToolState;
  tools: Record<string, ToolState>;
  settled: Record<string, Settled>;
  chatId?: string;
  waitingSessions?: Set<string>;
}

/** A `delegate` card with its child tool calls nested, matched by subagent session id. */
export function SubagentGroup({
  tool,
  tools,
  settled,
  chatId,
  waitingSessions,
}: SubagentGroupProps) {
  const label = toolLabel(tool.call, tool.status);
  const children = tool.children.map((id) => tools[id]).filter((t): t is ToolState => !!t);
  const waiting = tool.subagentSessionId ? waitingSessions?.has(tool.subagentSessionId) : false;
  const done = tool.status === "completed" || tool.status === "failed";
  const role = roleOfArgs(tool.call.args);
  return (
    <div
      id={`agent-${tool.call.id}`}
      className="anim-rise my-1 scroll-mt-6 overflow-hidden rounded-lg border border-line bg-surface"
    >
      <div className="flex items-center gap-2 border-b border-line bg-sunken/60 px-3 py-2 text-[12.5px]">
        <Users size={13} className="shrink-0 text-accent" />
        <RoleChip role={role} />
        <span className="min-w-0 flex-1 truncate text-ink-2" title={label.stat}>
          {label.stat}
        </span>
        {waiting && (
          <span className="inline-flex items-center gap-1 rounded-full bg-amber-soft px-2 py-0.5 text-[11px] text-amber">
            <CircleAlert size={11} />
            Needs approval
          </span>
        )}
        <StatusMark status={tool.status} />
      </div>
      <div className="space-y-0.5 px-3 py-2">
        {children.length === 0 && !done && (
          <p className="text-[12px] text-ink-3">Subagent (starting)</p>
        )}
        {children.map((child) => (
          <ToolCallCard
            key={child.call.id}
            tool={child}
            tools={tools}
            settled={settled}
            chatId={chatId}
            waitingSessions={waitingSessions}
            nested
          />
        ))}
        {done && tool.result && (
          <p
            data-report={tool.status}
            className={`mt-1.5 border-t border-line pt-1.5 text-[12.5px] leading-relaxed ${tool.status === "failed" ? "text-bad" : "text-ink-2"}`}
          >
            <span className="font-medium">
              {tool.status === "failed" ? "Reported a failure: " : "Reported back: "}
            </span>
            {tool.result.text.trim()}
          </p>
        )}
      </div>
    </div>
  );
}
