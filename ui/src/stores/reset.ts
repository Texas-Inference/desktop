import type { StoreApi } from "zustand";
import { resetApprovalsInternals, useApprovals } from "./approvals";
import { useBanners } from "./banners";
import { useBoard } from "./board";
import { resetRestore } from "./restore";
import { resetClock } from "./clock";
import { useChats } from "./chats";
import { useCiRunner } from "./ciRunner";
import { useEvalLab } from "./evalLab";
import { useEvents } from "./events";
import { useGpuQueue } from "./gpuQueue";
import { useMarketing } from "./marketing";
import { useProcesses } from "./processes";
import { useProjects } from "./projects";
import { useReports } from "./reports";
import { useTerminals } from "./terminals";
import { useUi } from "./ui";

function snapshot<T>(store: StoreApi<T>): () => void {
  const first = store.getState();
  return () => store.setState(first, true);
}

const restores = [
  snapshot(useApprovals),
  snapshot(useBanners),
  snapshot(useBoard),
  snapshot(useChats),
  snapshot(useCiRunner),
  snapshot(useEvalLab),
  snapshot(useEvents),
  snapshot(useGpuQueue),
  snapshot(useMarketing),
  snapshot(useProcesses),
  snapshot(useProjects),
  snapshot(useReports),
  snapshot(useTerminals),
  snapshot(useUi),
];

/** Restores every store to its first state. Tests call it between cases. */
export function resetStores(): void {
  for (const restore of restores) restore();
  resetApprovalsInternals();
  resetRestore();
  resetClock();
}
