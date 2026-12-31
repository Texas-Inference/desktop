import { invoke } from "@tauri-apps/api/core";

/** Tells the core which regions the shell rendered. Used by smoke mode. */
export function smokeReady(regions: string[]): Promise<void> {
  return invoke("smoke_ready", { regions });
}
