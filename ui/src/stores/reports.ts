import { create } from "zustand";
import type { ProbationRule, ProbationStatus, Report } from "../core/types.gen";

interface ReportsState {
  reports: Report[];
  /** Lessons the user turned into a rule (approved drafts), by lesson id. */
  approvedRules: Record<string, boolean>;
  /** Edited update drafts, by report id. */
  drafts: Record<string, string>;
  /** Candidate rules tracked under the 7-day dogfooding probation protocol (RFC-1 L4). */
  probationRules: ProbationRule[];
  setReports(reports: Report[]): void;
  upsert(report: Report): void;
  approveRule(lessonId: string): void;
  editDraft(reportId: string, markdown: string): void;
  setProbationRules(rules: ProbationRule[]): void;
  upsertProbationRule(rule: ProbationRule): void;
  applyProbationAlert(ruleId: string, status: ProbationStatus, reason: string): void;
}

function sortReports(reports: Report[]): Report[] {
  return [...reports].sort(
    (a, b) =>
      b.start.localeCompare(a.start) ||
      b.generated.localeCompare(a.generated) ||
      a.id.localeCompare(b.id),
  );
}

export const useReports = create<ReportsState>()((set) => ({
  reports: [],
  approvedRules: {},
  drafts: {},
  probationRules: [],
  setReports: (reports) => set({ reports: sortReports(reports) }),
  upsert: (report) =>
    set((s) => ({
      reports: sortReports([report, ...s.reports.filter((r) => r.id !== report.id)]),
    })),
  approveRule: (lessonId) =>
    set((s) => ({ approvedRules: { ...s.approvedRules, [lessonId]: true } })),
  editDraft: (reportId, markdown) =>
    set((s) => ({ drafts: { ...s.drafts, [reportId]: markdown } })),
  setProbationRules: (probationRules) => set({ probationRules }),
  upsertProbationRule: (rule) =>
    set((s) => ({
      probationRules: [rule, ...s.probationRules.filter((r) => r.id !== rule.id)],
    })),
  applyProbationAlert: (ruleId, status, reason) =>
    set((s) => ({
      probationRules: s.probationRules.map((r) =>
        r.id === ruleId
          ? {
              ...r,
              status,
              quarantineReason: status === "quarantined" ? reason : r.quarantineReason,
            }
          : r,
      ),
    })),
}));
