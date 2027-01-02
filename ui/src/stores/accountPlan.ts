import { create } from "zustand";
import type { CoreClient } from "../core/client";
import type { AccountPlanSnapshot } from "../core/types.gen";
import { isSupportedBrand } from "../lib/planCredits";

interface AccountPlanState {
  snapshot: AccountPlanSnapshot | null;
  loading: boolean;
  error: string | null;
  seq: number;
  refresh(client: CoreClient): Promise<AccountPlanSnapshot | null>;
  setSnapshot(snapshot: AccountPlanSnapshot | null): void;
  clear(): void;
}

export const useAccountPlan = create<AccountPlanState>((set, get) => ({
  snapshot: null,
  loading: false,
  error: null,
  seq: 0,
  async refresh(client) {
    if (!client.getAccountPlan) return null;
    const mySeq = get().seq + 1;
    set({ loading: true, error: null, seq: mySeq });
    try {
      const snap = await client.getAccountPlan();
      if (get().seq !== mySeq) return null;
      if (!isSupportedBrand(snap.brand) || snap.planCredits.unit !== "plan_credits") {
        set({
          snapshot: null,
          loading: false,
          error: "Account plan returned unsupported brand or unit.",
        });
        return null;
      }
      set({ snapshot: snap, loading: false, error: null });
      return snap;
    } catch (err) {
      if (get().seq !== mySeq) return null;
      const message = err instanceof Error ? err.message : String(err);
      set({ snapshot: null, loading: false, error: message });
      return null;
    }
  },
  setSnapshot(snapshot) {
    set((s) => ({ snapshot, loading: false, error: null, seq: s.seq + 1 }));
  },
  clear() {
    set((s) => ({ snapshot: null, loading: false, error: null, seq: s.seq + 1 }));
  },
}));
