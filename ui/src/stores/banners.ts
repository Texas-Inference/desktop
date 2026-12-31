import { create } from "zustand";
import type { CoreEvent } from "../core/types.gen";

/** App-wide banners (spec 10.2, 15 step 7). */
export type BannerKind =
  | "api_key_rejected"
  | "rate_limited"
  | "context_exceeded"
  | "harness_failed"
  | "harness_restarting"
  | "app_data_tampered"
  | "offline";

export interface BannerItem {
  kind: BannerKind;
  /** The core's own text when it sent one. */
  message?: string;
  count: number;
}

interface BannersState {
  items: BannerItem[];
  show(kind: BannerKind, message?: string): void;
  clear(kind: BannerKind): void;
  fromEvent(event: CoreEvent): void;
}

export const useBanners = create<BannersState>()((set, get) => ({
  items: [],
  show: (kind, message) =>
    set((s) => {
      const old = s.items.find((b) => b.kind === kind);
      const item = { kind, message: message ?? old?.message, count: (old?.count ?? 0) + 1 };
      return { items: [...s.items.filter((b) => b.kind !== kind), item] };
    }),
  clear: (kind) => set((s) => ({ items: s.items.filter((b) => b.kind !== kind) })),
  fromEvent: (event) => {
    const { show, clear } = get();
    if (event.type === "harness_status") {
      if (event.state === "failed") {
        clear("harness_restarting");
        show("harness_failed", event.detail || undefined);
      } else if (event.state === "restarting") {
        show("harness_restarting", event.detail || undefined);
      } else if (event.state === "ready") {
        clear("harness_restarting");
        clear("harness_failed");
      }
    } else if (event.type === "error") {
      const code = event.code;
      if (code === "api_key_rejected" || code === "rate_limited" || code === "context_exceeded") {
        show(code, event.message);
      } else if (code === "harness_failed") {
        show("harness_failed", event.message);
      } else if (code === "app_data_tampered" || code.startsWith("integrity")) {
        show("app_data_tampered", event.message);
      }
    } else if (event.type === "turn_ended" && event.stopReason === "end_turn") {
      // A turn that worked means the API answered again.
      clear("rate_limited");
    }
  },
}));
