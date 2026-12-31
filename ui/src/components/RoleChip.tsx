import {
  Binoculars,
  Bot,
  Calculator,
  ClipboardList,
  Crown,
  FileText,
  FlaskConical,
  Gauge,
  Hammer,
  ListChecks,
  Megaphone,
  MessagesSquare,
  Microscope,
  Scale,
  ShieldAlert,
  SpellCheck,
  type LucideIcon,
} from "lucide-react";
import type { AgentRole } from "../lib/roles";

/** A small lucide icon per role of the founder's roster. */
export const ROLE_ICON: Record<AgentRole, LucideIcon> = {
  Lead: Crown,
  "Build Engineer": Hammer,
  "Engineering Bar": Gauge,
  "Adversarial Auditor": ShieldAlert,
  "Spec Writer": FileText,
  "Eval Builder": FlaskConical,
  "Chief of Staff": ClipboardList,
  "Gate Brief": ListChecks,
  "Writing Checker": SpellCheck,
  "Competitor Analyst": Binoculars,
  "Product Teardown": Microscope,
  "Node Economist": Calculator,
  "Compliance Reviewer": Scale,
  "Developer Relations": MessagesSquare,
  "Marketing Lead": Megaphone,
  Subagent: Bot,
};

/** The agent's role as a chip: icon and name. The generic fallback is muted. */
export function RoleChip({
  role,
  size = "md",
  className = "",
}: {
  role: AgentRole;
  size?: "sm" | "md";
  className?: string;
}) {
  const Icon = Object.hasOwn(ROLE_ICON, role) ? ROLE_ICON[role] : Bot;
  const generic = role === "Subagent" || !Object.hasOwn(ROLE_ICON, role);
  return (
    <span
      data-role={role}
      title={generic ? "No Role: line in the delegate instructions" : `Role: ${role}`}
      className={`inline-flex shrink-0 items-center gap-1 rounded-full border font-medium whitespace-nowrap ${
        size === "sm" ? "px-1.5 py-0 text-[10px] leading-[16px]" : "px-2 py-px text-[11px]"
      } ${
        role === "Lead"
          ? "border-ink/15 bg-ink text-canvas"
          : generic
            ? "border-line-strong bg-surface text-ink-3"
            : "border-accent/25 bg-accent-soft text-accent"
      } ${className}`}
    >
      <Icon size={size === "sm" ? 9.5 : 10.5} strokeWidth={2.2} aria-hidden />
      {role}
    </span>
  );
}
