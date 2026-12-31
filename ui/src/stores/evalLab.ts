import { create } from "zustand";
import type { CoreClient } from "../core/client";
import type { CalibrationSummary, HumanGradeRecord, ShootoutReport } from "../core/types.gen";

export type EvalLabTab = "shootout" | "calibration" | "gates";

const EMPTY_CALIBRATION: CalibrationSummary = {
  gradedCount: 0,
  rawAgreementPct: 0,
  cohensKappa: 0,
  readyForGate1: false,
};

interface EvalLabStore {
  reports: ShootoutReport[];
  grades: HumanGradeRecord[];
  calibration: CalibrationSummary;
  activeTab: EvalLabTab;
  loading: boolean;
  running: boolean;
  gradingKey: string | null;
  error: string | null;
  setActiveTab(tab: EvalLabTab): void;
  load(client: CoreClient): Promise<void>;
  runShootout(
    client: CoreClient,
    gymUrl: string,
    modelUrl: string,
    modelName: string,
    split: string,
    dryRun: boolean,
  ): Promise<ShootoutReport | null>;
  recordGrade(
    client: CoreClient,
    runId: string,
    taskId: string,
    humanPass: boolean,
    judgePass: boolean,
    critique: string,
  ): Promise<CalibrationSummary | null>;
}

export const useEvalLab = create<EvalLabStore>()((set, get) => ({
  reports: [],
  grades: [],
  calibration: EMPTY_CALIBRATION,
  activeTab: "shootout",
  loading: false,
  running: false,
  gradingKey: null,
  error: null,
  setActiveTab: (activeTab) => set({ activeTab }),
  load: async (client) => {
    set({ loading: true, error: null });
    try {
      const state = await client.evalLabGetState();
      set({
        reports: state.reports,
        grades: state.grades,
        calibration: state.calibration,
        loading: false,
      });
    } catch (err: unknown) {
      set({
        loading: false,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  },
  runShootout: async (client, gymUrl, modelUrl, modelName, split, dryRun) => {
    set({ running: true, error: null });
    try {
      const report = await client.evalLabRunShootout(gymUrl, modelUrl, modelName, split, dryRun);
      set((s) => ({
        reports: [report, ...s.reports.filter((r) => r.runId !== report.runId)],
        running: false,
      }));
      return report;
    } catch (err: unknown) {
      set({
        running: false,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },
  recordGrade: async (client, runId, taskId, humanPass, judgePass, critique) => {
    if (get().gradingKey !== null) {
      return null;
    }
    const key = `${runId}:${taskId}`;
    set({ gradingKey: key, error: null });
    try {
      const calibration = await client.evalLabRecordGrade(
        runId,
        taskId,
        humanPass,
        judgePass,
        critique,
      );
      const record: HumanGradeRecord = {
        runId,
        taskId,
        humanPass,
        judgePass,
        critique,
        gradedAtMs: Date.now(),
      };
      set((s) => {
        const nextGrades = [
          ...s.grades.filter((g) => !(g.runId === runId && g.taskId === taskId)),
          record,
        ];
        return {
          grades: nextGrades,
          calibration,
          gradingKey: null,
        };
      });
      return calibration;
    } catch (err: unknown) {
      set({
        gradingKey: null,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },
}));
