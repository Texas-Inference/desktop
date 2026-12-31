import { createContext, useContext } from "react";
import type { ToolState } from "../stores/events";

/**
 * What command cards need from the chat around them: the project root (the
 * `cd` folder when a call has no working folder of its own), and the actions
 * on a failed command. Rerun goes through the normal approval path: it asks
 * the agent to run the command again, so the policy and the card decide.
 */
export interface CommandActions {
  root: string | null;
  /** The chat has a live turn: Rerun waits for it to end. */
  busy: boolean;
  rerun?(tool: ToolState, fullCommand: string): void;
  /** Opens an in-app terminal tab at the folder. */
  openTerminal?(dir: string): void;
  /** Opens the user's own terminal app at the folder (`open_terminal`). */
  openExternal?(dir: string): void;
}

export const CommandActionsContext = createContext<CommandActions>({ root: null, busy: false });

export function useCommandActions(): CommandActions {
  return useContext(CommandActionsContext);
}
