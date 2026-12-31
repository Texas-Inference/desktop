import { useEffect } from "react";
import { smokeReady } from "../core/ipc";
import { collectRegions, isSmokeMode } from "../core/smoke";

/** In smoke mode, reports the rendered regions to the core once after mount. */
export function useSmokeReady(): void {
  useEffect(() => {
    if (!isSmokeMode()) return;
    smokeReady(collectRegions()).catch((err: unknown) => {
      console.error("smoke_ready failed", err);
    });
  }, []);
}
