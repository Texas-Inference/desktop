import { buildTerminalEnv } from "./terminalEnv";

/**
 * The demo build has no core and no PTY, so its terminal is a small scripted
 * shell with canned output, clearly labeled. The real terminal (spec 6.16)
 * runs the user's login shell in the project folder.
 */

const DIM = "\x1b[2m";
const BOLD = "\x1b[1m";
const GREEN = "\x1b[32m";
const RED = "\x1b[31m";
const YELLOW = "\x1b[33m";
const CYAN = "\x1b[36m";
const RESET = "\x1b[0m";

/** A made-up environment for the demo, with app and agent variables the shell must not get. */
export const DEMO_BASE_ENV: Record<string, string> = {
  HOME: "/Users/you",
  USER: "you",
  SHELL: "/bin/zsh",
  LANG: "en_US.UTF-8",
  PATH: "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
  TI_MODEL_PORT: "50731",
  GOOSE_PATH_ROOT: "/Users/you/Library/Application Support/ai.texasinference.desktop/agent",
  OPENAI_BASE_URL: "http://127.0.0.1:50731/v1",
  OPENAI_API_KEY: "ti-demo-model-token-3f9c2a",
  NPM_TOKEN_COPY: "ti-demo-model-token-3f9c2a",
};
export const DEMO_SECRETS = ["ti-demo-model-token-3f9c2a"];

const OUTPUT: Record<string, string> = {
  "git status": `On branch ab-44-usage-dashboard
Changes not staged for commit:
  ${RED}modified:   src/components/Chart.astro${RESET}
  ${RED}modified:   src/lib/chart.ts${RESET}

Untracked files:
  ${RED}src/api/usage.ts${RESET}
  ${RED}src/pages/usage.astro${RESET}
  ${RED}tests/usage.test.ts${RESET}

no changes added to commit (use "git add" and/or "git commit -a")
`,
  "pnpm test": `
> acme-site@0.5.0 test
> vitest run

 ${BOLD}RUN${RESET}  v5.1.2 /Users/you/Documents/Texas Inference/acme-site

 ${GREEN}✓${RESET} tests/usage.test.ts ${DIM}(6 tests)${RESET} 43ms
 ${GREEN}✓${RESET} tests/pricing.test.ts ${DIM}(4 tests)${RESET} 12ms

 Test Files  ${GREEN}2 passed${RESET} (2)
      Tests  ${GREEN}10 passed${RESET} (10)
   Duration  612ms
`,
};

export class DemoShell {
  private line = "";
  private readonly prompt: string;

  constructor(
    private readonly emit: (data: string) => void,
    private readonly cwd: string,
    private readonly listing: string[],
  ) {
    const folder = cwd.split("/").filter(Boolean).at(-1) ?? "~";
    this.prompt = `${CYAN}${folder}${RESET} ${DIM}%${RESET} `;
  }

  start(): void {
    this.emit(
      `${YELLOW}Demo shell.${RESET} ${DIM}This preview build has no core, so this terminal is scripted.\r\n` +
        `In the app it is your own login shell in ${this.cwd}, outside the agent.\r\n` +
        `Try: ls, git status, pnpm test, env, clear.${RESET}\r\n\r\n${this.prompt}`,
    );
  }

  write(data: string): void {
    for (const ch of data) {
      if (ch === "\r") {
        this.emit("\r\n");
        this.run(this.line.trim());
        this.line = "";
        this.emit(this.prompt);
      } else if (ch === "\x7f") {
        if (this.line.length > 0) {
          this.line = this.line.slice(0, -1);
          this.emit("\b \b");
        }
      } else if (ch === "\x03") {
        this.line = "";
        this.emit(`^C\r\n${this.prompt}`);
      } else if (ch >= " ") {
        this.line += ch;
        this.emit(ch);
      }
    }
  }

  /** Types and runs a command, as if the user had (used by tests and the screenshots). */
  type(command: string): void {
    this.write(`${command}\r`);
  }

  private run(cmd: string): void {
    if (!cmd) return;
    const out = (text: string) => this.emit(text.replace(/\r?\n/g, "\r\n"));
    if (cmd === "ls") {
      out(`${this.listing.join("  ")}\n`);
    } else if (cmd === "clear") {
      this.emit("\x1b[2J\x1b[H");
    } else if (cmd === "env") {
      const env = buildTerminalEnv(DEMO_BASE_ENV, DEMO_SECRETS);
      out(
        `${Object.entries(env)
          .map(([k, v]) => `${k}=${v}`)
          .join("\n")}\n`,
      );
    } else if (OUTPUT[cmd] !== undefined) {
      out(OUTPUT[cmd] as string);
    } else {
      out(`${YELLOW}${cmd.split(/\s+/)[0]}: command not available in the demo${RESET}\n`);
    }
  }
}
