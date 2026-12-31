import type { ChatMeta, CoreEvent, ProjectMeta } from "./types.gen";

/** A prompt the user sends during a scripted replay. */
export interface UserPrompt {
  chatId: string;
  text: string;
}

/**
 * One step of a scripted timeline. Exactly one of `event`, `userPrompt`, and
 * `gate` is set. `ti-testhost` checks the same file against the Rust types.
 */
export interface Step {
  delayMs: number;
  label?: string;
  event?: CoreEvent;
  userPrompt?: UserPrompt;
  /** Approval id the run waits on. */
  gate?: string;
}

/** A fixture timeline (`ui/src/fixtures/ship-run.json`). */
export interface Timeline {
  description: string;
  projects: ProjectMeta[];
  chats: ChatMeta[];
  activeChatId: string;
  trees: Record<string, string[]>;
  files: Record<string, Record<string, string>>;
  snapshots: Record<string, Record<string, string>>;
  steps: Step[];
}
