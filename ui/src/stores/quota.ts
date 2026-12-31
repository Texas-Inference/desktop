import { create } from "zustand";
import type { BillingMode } from "../core/types.gen";

export interface QuotaSnapshot {
  billingMode: BillingMode;
  frontierSlotsActive: number;
  frontierSlotsMax: number;
  frontierPausedUntilMs?: number;
  localSlotsActive: number;
  localSlotsMax: number;
  dailyPct: number;
  weeklyPct: number;
  monthlyPct: number;
}

interface QuotaStore {
  live: QuotaSnapshot | null;
  setLive(snapshot: QuotaSnapshot): void;
  reset(): void;
}

export const useQuota = create<QuotaStore>((set) => ({
  live: null,
  setLive: (live) => set({ live }),
  reset: () => set({ live: null }),
}));
