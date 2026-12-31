import { useApprovals } from "./approvals";
import { useChats } from "./chats";
import { useEvents } from "./events";
import { useMarketing } from "./marketing";
import { useProcesses } from "./processes";
import { useProjects } from "./projects";
import { pruneScroll } from "./restore";
import { useTerminals } from "./terminals";
import { useUi } from "./ui";

/** Prunes deleted chat IDs across every chat-indexed store and persisted scroll state. */
export function pruneAllChats(keepChatIds: Iterable<string>): void {
  const keep = new Set(keepChatIds);
  useChats.getState().pruneChats(keep);
  useEvents.getState().pruneChats(keep);
  useApprovals.getState().pruneChats(keep);
  useProcesses.getState().pruneChats(keep);
  useUi.getState().pruneChats(keep);
  pruneScroll(keep);
}

/** Prunes deleted project IDs across every project-indexed store. */
export function pruneAllProjects(keepProjectIds: Iterable<string>): void {
  const keep = new Set(keepProjectIds);
  useProjects.getState().pruneProjects(keep);
  useUi.getState().pruneProjects(keep);
  useMarketing.getState().pruneProjects(keep);
  useTerminals.getState().pruneProjects(keep);
}
