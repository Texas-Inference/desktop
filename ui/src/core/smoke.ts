declare global {
  interface Window {
    /** Set to true by the core's initialization script, only in `--smoke` mode. */
    __TI_SMOKE__?: boolean;
  }
}

export function isSmokeMode(): boolean {
  return typeof window !== "undefined" && window.__TI_SMOKE__ === true;
}

/** The `data-region` values present under `root`, in document order. */
export function collectRegions(root: ParentNode = document): string[] {
  return Array.from(root.querySelectorAll<HTMLElement>("[data-region]"))
    .map((el) => el.dataset.region)
    .filter((name): name is string => typeof name === "string" && name.length > 0);
}
