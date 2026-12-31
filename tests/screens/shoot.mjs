// Takes the founder's step 2 screenshots against `pnpm --filter ui preview`.
//
// Playwright is not a repository dependency. Install it anywhere and point at it:
//   PLAYWRIGHT=/abs/path/node_modules/playwright/index.mjs \
//   CHROME=/path/to/chrome BASE_URL=http://localhost:4173 \
//   node tests/screens/shoot.mjs docs/screens/step-02
import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const { chromium } = await import(process.env.PLAYWRIGHT ?? "playwright");
const base = process.env.BASE_URL ?? "http://localhost:4173";
const outDirs = process.argv.slice(2);
if (outDirs.length === 0) outDirs.push("docs/screens/step-02");
for (const dir of outDirs) mkdirSync(dir, { recursive: true });

const browser = await chromium.launch({ executablePath: process.env.CHROME || undefined });

// ONLY=19,20 takes only the shots whose names start with those prefixes.
const only = (process.env.ONLY ?? "").split(",").filter(Boolean);

async function shot(name, { query = "", scheme = "light", act } = {}) {
  if (only.length > 0 && !only.some((o) => name.startsWith(o))) return;
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 2,
    colorScheme: scheme,
    reducedMotion: "reduce",
  });
  await page.goto(`${base}/${query}`);
  await page.waitForLoadState("networkidle");
  if (act) await act(page);
  await page.waitForTimeout(900); // past the approval card's 700 ms lock and any fade
  for (const dir of outDirs) await page.screenshot({ path: join(dir, `${name}.png`) });
  await page.close();
  console.log(`shot ${name}`);
}

const endState = async (page) => {
  await page.getByText("Next: review the diff").waitFor();
};

// STEP=7 takes only the step 7 shots (first run, Settings, banners, the
// egress prompt, Running processes, and the Desk on reports).
if (process.env.STEP === "7") {
  const ship = JSON.parse(
    readFileSync(new URL("../../ui/src/fixtures/ship-run.json", import.meta.url)),
  );
  const chatId = ship.activeChatId;
  const emit = (page, event) => page.evaluate((e) => window.__TI_DEMO__.emit(e), event);
  const settings = (section) => async (p) => {
    await endState(p);
    await p.getByRole("button", { name: "Settings" }).click();
    await p.getByRole("dialog", { name: "Settings" }).waitFor();
    await p
      .getByRole("navigation", { name: "Settings sections" })
      .getByRole("button", { name: section })
      .click();
  };
  await shot("first-run-key", {
    query: "?firstRun=1",
    act: async (p) => {
      await p.getByLabel("Paste your Texas Inference API key").fill("bad-key-from-an-old-test");
      await p.getByRole("button", { name: "Validate and save" }).click();
      await p.getByRole("alert").waitFor();
    },
  });
  await shot("first-run-folder", {
    query: "?firstRun=1",
    act: async (p) => {
      await p.getByLabel("Paste your Texas Inference API key").fill("tik_live_demo_key");
      await p.getByRole("button", { name: "Validate and save" }).click();
      await p.getByText(/Key validated and saved/).waitFor();
      await p.getByLabel("Name").fill("acme-site");
      await p.getByRole("button", { name: "Choose" }).click();
      await p.getByText("/Users/demo/Projects").waitFor();
    },
  });
  await shot("settings-agent", { query: "?until=end&os=windows", act: settings("Agent") });
  await shot("settings-skills", {
    query: "?until=end",
    act: async (p) => {
      await settings("Skills")(p);
      await p.getByRole("list", { name: "Skills" }).waitFor();
    },
  });
  await shot("settings-mcp", {
    query: "?until=end",
    act: async (p) => {
      await settings("MCP servers")(p);
      await p.getByRole("button", { name: "Edit github" }).click();
    },
  });
  await shot("settings-network", {
    query: "?until=end",
    act: async (p) => {
      await settings("Network")(p);
      await p.getByRole("list", { name: "Always allowed" }).waitFor();
    },
  });
  await shot("settings-diagnostics", {
    query: "?until=end",
    act: async (p) => {
      await settings("Diagnostics")(p);
      await p.getByRole("button", { name: /Export diagnostics/ }).click();
      await p.getByText(/Saved to/).waitFor();
    },
  });
  await shot("settings-about", {
    query: "?until=end",
    act: async (p) => {
      await settings("About")(p);
      await p.getByRole("button", { name: /Check for updates/ }).click();
    },
  });
  await shot("banner-rate-limited", {
    query: "?until=end",
    act: async (p) => {
      await endState(p);
      await emit(p, {
        type: "error",
        code: "rate_limited",
        message: "Texas Inference is limiting requests right now.",
      });
      await p.locator('[data-banner="rate_limited"]').waitFor();
    },
  });
  await shot("egress-prompt", {
    query: "?until=end",
    act: async (p) => {
      await endState(p);
      await emit(p, { type: "turn_started", chatId });
      await emit(p, {
        type: "egress_request",
        requestId: "eg-demo",
        host: "registry.npmjs.org",
        port: 443,
        chatId,
        command: "pnpm add @tanstack/react-virtual",
        group: "npm",
      });
      await p.getByRole("region", { name: "Network access requested" }).waitFor();
    },
  });
  await shot("running-processes", {
    query: "?until=end",
    act: async (p) => {
      await endState(p);
      const started = new Date(Date.now() - 134000).toISOString();
      await emit(p, { type: "turn_started", chatId });
      await emit(p, {
        type: "processes_changed",
        chatId,
        processes: [
          { pid: 48211, toolCallId: "t-dev", command: "pnpm dev --port 5173", started },
          { pid: 48302, toolCallId: "t-test", command: "pnpm vitest --watch", started },
        ],
      });
      await p.getByRole("button", { name: /running processes/ }).click();
      await p.getByRole("dialog", { name: "Running processes" }).waitFor();
    },
  });
  await shot("desk-today-real", {
    query: "?until=end",
    act: async (p) => {
      await endState(p);
      await p.getByRole("button", { name: /Executive Desk/ }).click();
      await p.getByRole("tab", { name: "Today" }).click();
      await p
        .getByRole("button", { name: /Regenerate/ })
        .first()
        .click();
    },
  });
  await browser.close();
  process.exit(0);
}

await shot("01-first-run", { query: "?firstRun=1" });
await shot("02-main-mid-run-light", {
  query: "?until=build-running",
  act: (p) => p.getByLabel("Command output").waitFor(),
});
await shot("03-main-mid-run-dark", {
  query: "?until=build-running",
  scheme: "dark",
  act: (p) => p.getByLabel("Command output").waitFor(),
});
await shot("04-approval-pending", {
  query: "?until=approval-gate",
  act: (p) => p.getByRole("alertdialog").waitFor(),
});
await shot("05-panel-changes-diff", {
  query: "?until=end",
  act: async (p) => {
    await endState(p);
    await p.getByRole("tab", { name: /Changes/ }).click();
    await p.getByRole("list", { name: "Changes" }).getByText("index.md").click();
    await p.locator('[data-diff="add"]').first().waitFor();
  },
});
await shot("06-panel-tasks", {
  query: "?until=build-running",
  act: async (p) => {
    await p.getByLabel("Command output").waitFor();
    await p.getByRole("tab", { name: /Tasks/ }).click();
  },
});
await shot("07-approval-decoded-dark", {
  query: "?until=start",
  scheme: "dark",
  act: async (p) => {
    await p.getByRole("button", { name: /Weekly notes cleanup/ }).click();
    await p.getByRole("alertdialog").waitFor();
  },
});
await shot("08-file-preview-markdown", {
  query: "?until=end",
  act: async (p) => {
    await endState(p);
    await p.getByRole("tab", { name: /Changes/ }).click();
    await p.getByRole("list", { name: "Changes" }).getByText("ab-31-pricing.md").click();
    await p.getByRole("heading", { name: "AB-31: pricing page" }).waitFor();
  },
});

await shot("09-waiting-for-you", {
  query: "?fixture=waiting&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: /Executive Desk/ }).click();
    await p.getByRole("alertdialog").first().waitFor();
  },
});
await shot("09b-waiting-running-stalled", {
  query: "?fixture=waiting&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: /Executive Desk/ }).click();
    await p.getByRole("region", { name: "Running" }).scrollIntoViewIfNeeded();
  },
});
await shot("10-agents-tab", {
  query: "?fixture=waiting&until=end",
  act: async (p) => {
    await p.getByRole("tab", { name: /Agents/ }).click();
    await p.getByRole("list", { name: "Agents" }).waitFor();
  },
});
await shot("11-composer-stop", {
  query: "?until=build-running",
  act: async (p) => {
    await p.getByLabel("Command output").waitFor();
    await p.getByRole("textbox", { name: "Message" }).focus();
    await p.getByRole("button", { name: "Stop" }).hover();
  },
});
await shot("12-context-compacted", {
  query: "?until=compacted",
  act: (p) => p.getByRole("note").waitFor(),
});

// Agents tab v2, the Graph view, and Code mode (spec 10.6), on the team fixture.
const agentsTab = async (p) => {
  await p.getByRole("tab", { name: /Agents/ }).click();
  await p.getByRole("region", { name: "Team" }).waitFor();
};
const graphPane = async (p) => {
  await p.getByRole("tab", { name: "Graph" }).click();
  await p.locator("[data-node-kind=agent]").first().waitFor();
};
const codeMode = async (p) => {
  await p.getByRole("radio", { name: "Code" }).click();
  await p.locator('[data-region="terminal"]').waitFor();
  await p.locator(".xterm").first().waitFor();
  await p.waitForTimeout(400);
  await p.locator(".xterm").first().click();
  await p.keyboard.type("pnpm test\n", { delay: 8 });
  await p.waitForTimeout(300);
  // Back to the chat, so the composer shows as the user would see it.
  await p.getByRole("textbox", { name: "Message" }).focus();
};

await shot("13-agents-v2-light", { query: "?fixture=team&until=end", act: agentsTab });
await shot("14-agents-v2-dark", {
  query: "?fixture=team&until=end",
  scheme: "dark",
  act: agentsTab,
});
await shot("15-graph-work-mode", { query: "?fixture=team&until=team-running", act: graphPane });
await shot("16-code-mode", { query: "?fixture=team&until=end", act: codeMode });
await shot("17-code-mode-dark", {
  query: "?fixture=team&until=end",
  scheme: "dark",
  act: codeMode,
});
await shot("18-graph-waiting-node", {
  query: "?fixture=team&until=end",
  scheme: "dark",
  act: async (p) => {
    await graphPane(p);
    await agentsTab(p);
  },
});

// Roles, failures that report back, escalations, auto mode, the cd rule, and the logo (founder, 28 Nov).
const chatPane = async (p) => {
  await p.locator("[data-escalation-card]").first().waitFor();
};

await shot("19-roles-agents-tab", { query: "?fixture=team&until=end", act: agentsTab });
await shot("20-graph-failure-return", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    await graphPane(p);
    await p.locator(".edge-return").first().waitFor();
  },
});
await shot("21-escalation-waiting", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: /Executive Desk/ }).click();
    await p.locator("[data-escalation-card]").waitFor();
  },
});
await shot("22-escalation-in-chat", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    await chatPane(p);
    await p.locator("[data-escalated-row]").scrollIntoViewIfNeeded();
  },
});
await shot("23-auto-mode-run", {
  query: "?fixture=team&until=team-running",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    await p.getByTestId("auto-badge").waitFor();
    await p.getByRole("switch", { name: "Auto mode" }).hover();
  },
});
await shot("24-approval-cd-prefix", {
  query: "?until=approval-gate",
  act: async (p) => {
    // The first card is the outside write. Answer it to reach the queued shell command.
    await p.getByRole("alertdialog").waitFor();
    await p.waitForTimeout(800);
    await p
      .getByRole("alertdialog")
      .getByRole("button", { name: /Allow once/ })
      .click();
    await p.locator("[data-cd-prefix]").first().waitFor();
  },
});
await shot("25-failed-command-actions", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    const group = p.getByRole("group", { name: "Failed command actions" }).first();
    await group.scrollIntoViewIfNeeded();
    await p
      .getByRole("button", { name: /^Open in Terminal/ })
      .first()
      .click();
    await p.locator(".xterm").first().waitFor();
    await group.scrollIntoViewIfNeeded();
  },
});
await shot("26-logo-first-run", { query: "?firstRun=1" });
await shot("27-logo-sidebar-dark", {
  query: "?fixture=team&until=end",
  scheme: "dark",
  act: agentsTab,
});

// Round 3: the swimlane graph, Code mode with a real terminal, and the Executive Desk.
const desk = async (p, tab) => {
  await p.getByRole("button", { name: /Executive Desk/ }).click();
  if (tab) await p.getByRole("tablist", { name: "Desk" }).getByRole("tab", { name: tab }).click();
};

await shot("28-graph-timeline", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    await graphPane(p);
  },
});
await shot("28b-graph-panned", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await p.getByRole("button", { name: "Hide right panel" }).click();
    await graphPane(p);
    // Zoom in twice, then drag the timeline left: steps slide under the
    // headers' edge and are cut there, never drawn beneath them.
    for (let i = 0; i < 3; i++) await p.getByRole("button", { name: "Zoom In" }).click();
    await p.waitForTimeout(300);
    const pane = p.locator(".react-flow__pane");
    const box = await pane.boundingBox();
    await p.mouse.move(box.x + box.width * 0.75, box.y + 120);
    await p.mouse.down();
    // Left by 40% of the width, and down so the top lane is back in view.
    await p.mouse.move(box.x + box.width * 0.35, box.y + 330, { steps: 8 });
    await p.mouse.up();
  },
});
await shot("29-code-mode-terminal", { query: "?fixture=team&until=end", act: codeMode });
await shot("30-code-mode-dark", {
  query: "?fixture=team&until=end",
  scheme: "dark",
  act: codeMode,
});
await shot("31-executive-desk-home", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await desk(p);
    await p.getByRole("region", { name: "Today at a glance" }).waitFor();
  },
});
await shot("32-desk-today-report", {
  query: "?fixture=team&until=end",
  act: (p) => desk(p, "Today"),
});
await shot("33-desk-updates-draft", {
  query: "?fixture=team&until=end",
  act: async (p) => {
    await desk(p, "Updates");
    await p.getByRole("button", { name: /Publish/ }).click();
    await p.getByRole("dialog", { name: "Connect a destination" }).waitFor();
  },
});
await shot("34-desk-agents-insights", {
  query: "?fixture=team&until=end",
  act: (p) => desk(p, "Agents"),
});

await browser.close();
