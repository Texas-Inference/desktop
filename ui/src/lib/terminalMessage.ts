import { withCd } from "./commands";

/** The first line of a message the user sent from a terminal. The chat marks it as user-provided. */
export const TERMINAL_HEADER = "From my terminal (user-provided)";

/** The chat message for "Send to agent": the folder, then the text in a fenced block. */
export function terminalMessage(text: string, cwd: string | null): string {
  const where = cwd ? `, in \`${withCd(cwd, "").replace(/ (&&|;) $/, "")}\`` : "";
  const fence = text.includes("```") ? "~~~" : "```";
  return `${TERMINAL_HEADER}${where}:\n${fence}\n${text.replace(/\s+$/, "")}\n${fence}`;
}

const ESC = String.fromCharCode(27);
const BELL = String.fromCharCode(7);
const CSI = new RegExp(`${ESC}\\[[0-9;?]*[ -/]*[@-~]`, "g");
const OSC = new RegExp(`${ESC}\\][^${BELL}]*${BELL}`, "g");

/** Strips ANSI escapes and carriage returns from terminal output. */
export function plainText(data: string): string {
  return data.replace(CSI, "").replace(OSC, "").replace(/\r/g, "");
}
