import type { ChromeDebugProbeResult, CoreClient } from "../core/client";

/**
 * Helpers for 1-click Chrome DevTools MCP attachment (`chrome-devtools-mcp`).
 */

export const CHROME_MCP_SERVER_NAME = "chrome-devtools";
export const CHROME_MCP_DEFAULT_PORT = 9222;
export const CHROME_MCP_STORAGE_KEY = "ti.chromeMcp.v1";

export interface ChromeMcpConfig {
  enabled: boolean;
  port: number;
}

export const DEFAULT_CHROME_MCP_CONFIG: ChromeMcpConfig = {
  enabled: false,
  port: CHROME_MCP_DEFAULT_PORT,
};

export type ChromeProbeResult = ChromeDebugProbeResult;
export type ChromeProbeFn = (port: number) => Promise<ChromeProbeResult>;

/** Returns the exact `mcp_add` command and arguments for `chrome-devtools-mcp`. */
export function chromeMcpServerSpec(port = CHROME_MCP_DEFAULT_PORT): {
  name: string;
  command: string;
  args: string[];
} {
  const safePort = Number.isInteger(port) && port >= 1024 && port <= 65535 ? port : 9222;
  return {
    name: CHROME_MCP_SERVER_NAME,
    command: "npx",
    args: ["-y", "chrome-devtools-mcp@latest", "--browserUrl", `http://127.0.0.1:${safePort}`],
  };
}

/** Platform-specific command to start Chrome with remote debugging enabled. */
export function chromeLaunchCommand(os: string, port = CHROME_MCP_DEFAULT_PORT): string {
  const normalized = os.trim().toLowerCase();
  if (normalized === "windows" || normalized === "win32") {
    return `"%ProgramFiles%\\Google\\Chrome\\Application\\chrome.exe" --remote-debugging-port=${port}`;
  }
  if (normalized === "linux") {
    return `google-chrome --remote-debugging-port=${port}`;
  }
  return `/Applications/Google\\ Chrome.app/Contents/MacOS/Google\\ Chrome --remote-debugging-port=${port}`;
}

/** Probes Chrome's loopback DevTools JSON endpoint via the Rust core command (CSP-safe). */
export function probeChromeDebugPort(
  client: CoreClient,
  port = CHROME_MCP_DEFAULT_PORT,
): Promise<ChromeProbeResult> {
  return client.probeChromeDebugPort(port);
}

export function loadChromeMcpConfig(): ChromeMcpConfig {
  try {
    const raw = globalThis.localStorage?.getItem(CHROME_MCP_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_CHROME_MCP_CONFIG };
    const parsed = JSON.parse(raw) as Partial<ChromeMcpConfig>;
    return {
      enabled: parsed.enabled === true,
      port:
        typeof parsed.port === "number" &&
        Number.isInteger(parsed.port) &&
        parsed.port >= 1024 &&
        parsed.port <= 65535
          ? parsed.port
          : CHROME_MCP_DEFAULT_PORT,
    };
  } catch {
    return { ...DEFAULT_CHROME_MCP_CONFIG };
  }
}

export function saveChromeMcpConfig(config: ChromeMcpConfig): void {
  try {
    globalThis.localStorage?.setItem(CHROME_MCP_STORAGE_KEY, JSON.stringify(config));
  } catch {
    // Storage full or unavailable; keep in-memory state.
  }
}
