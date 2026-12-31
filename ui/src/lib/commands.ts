/**
 * The founder's terminal rule: every command the app shows or hands over
 * starts with `cd` to an exact absolute path (spec 10.2). The folder is the
 * call's working folder, else the project root.
 */

export type ShellFlavor = "posix" | "powershell";

/** The flavor of the user's machine. Windows runs commands in PowerShell 5.1. */
export function hostFlavor(): ShellFlavor {
  const ua = globalThis.navigator?.userAgent ?? "";
  return /Windows/i.test(ua) ? "powershell" : "posix";
}

const PLAIN = /^[A-Za-z0-9_@%+=:,./-]+$/;

/** Quotes a path for the shell, only when it needs quotes. */
export function quotePath(path: string, flavor: ShellFlavor = hostFlavor()): string {
  if (flavor === "powershell") {
    return /^[A-Za-z0-9_:.\\/-]+$/.test(path) ? path : `'${path.replace(/'/g, "''")}'`;
  }
  return PLAIN.test(path) ? path : `'${path.replace(/'/g, `'\\''`)}'`;
}

/** The `cd` part alone, with its joiner: `cd '/abs/dir' && `. */
export function cdPrefix(dir: string, flavor: ShellFlavor = hostFlavor()): string {
  // PowerShell 5.1 has no `&&`, so the two commands are joined with `;`.
  return flavor === "powershell"
    ? `cd ${quotePath(dir, flavor)}; `
    : `cd ${quotePath(dir, flavor)} && `;
}

/** The full command as the user should run it: `cd <dir> && <command>`. */
export function withCd(dir: string, command: string, flavor: ShellFlavor = hostFlavor()): string {
  return `${cdPrefix(dir, flavor)}${command}`;
}

/** True when a command already starts with the cd prefix for `dir`. */
export function hasCdPrefix(
  dir: string,
  command: string,
  flavor: ShellFlavor = hostFlavor(),
): boolean {
  return command.startsWith(cdPrefix(dir, flavor));
}

/** Project-relative form of an absolute folder inside the project, for `open_terminal`. */
export function relativeTo(root: string, dir: string): string | null {
  const r = root.replace(/[\\/]+$/, "");
  if (dir === r) return "";
  const sep = dir.charAt(r.length);
  if (dir.startsWith(r) && (sep === "/" || sep === "\\")) return dir.slice(r.length + 1);
  return null;
}

/** Copies text with the async clipboard API. Resolves false when it is blocked. */
export async function copyText(text: string): Promise<boolean> {
  const clipboard = globalThis.navigator?.clipboard;
  if (!clipboard) return false;
  try {
    await clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
