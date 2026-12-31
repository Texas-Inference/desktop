// Founder, round 3: auto mode on by default, the terminal, the Executive Desk,
// and the cd prefix on the network-access card.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ExecutiveDesk } from "../src/components/ExecutiveDesk";
import { EgressCard } from "../src/components/ExecutiveDesk";
import { Sidebar } from "../src/components/Sidebar";
import type { Report } from "../src/core/types.gen";
import deskJson from "../src/fixtures/desk.json";
import { AUTO_MODE_DEFAULT, autoModeOf } from "../src/lib/autoMode";
import { DEMO_BASE_ENV, DEMO_SECRETS, DemoShell } from "../src/lib/demoShell";
import { buildTerminalEnv } from "../src/lib/terminalEnv";
import { plainText, TERMINAL_HEADER, terminalMessage } from "../src/lib/terminalMessage";
import { Main } from "../src/screens/Main";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { useEvents } from "../src/stores/events";
import { useReports } from "../src/stores/reports";
import { useTerminals } from "../src/stores/terminals";
import { useUi } from "../src/stores/ui";
import { replayInto, team } from "./replay";
import { fixtureClient } from "../src/core/fixtureClient";

const ROOT = "/Users/you/Documents/Texas Inference/acme-site";
const reports = (deskJson as unknown as { reports: Report[] }).reports;

describe("auto mode default", () => {
  it("is on for new installs and new projects, and off only when the user says so", () => {
    expect(AUTO_MODE_DEFAULT).toBe(true);
    expect(autoModeOf(undefined, undefined)).toBe(true);
    expect(autoModeOf({}, {})).toBe(true);
    expect(autoModeOf({}, { autoModeDefault: false })).toBe(false);
    expect(autoModeOf({ autoMode: false }, { autoModeDefault: true })).toBe(false);
    expect(autoModeOf({ autoMode: true }, { autoModeDefault: false })).toBe(true);
  });
});

describe("user terminal environment (spec 6.16)", () => {
  it("drops every TI_, GOOSE_, and OPENAI_ variable and any value holding the model token", () => {
    const env = buildTerminalEnv(DEMO_BASE_ENV, DEMO_SECRETS);
    expect(Object.keys(env).filter((k) => /^(TI_|GOOSE_|OPENAI_)/i.test(k))).toEqual([]);
    expect(Object.values(env).some((v) => v.includes(DEMO_SECRETS[0] as string))).toBe(false);
    expect(env.HOME).toBe("/Users/you");
    expect(env.PATH).toContain("/usr/bin");
    expect(env.TERM).toBe("xterm-256color");
    // Lower case names are caught too.
    expect(buildTerminalEnv({ ti_x: "1", goose_y: "2", openai_z: "3" }, [])).not.toHaveProperty(
      "ti_x",
    );
  });
  // The core's own env builder test (Rust, terminal module) belongs to the core session.
});

describe("demo shell", () => {
  it("answers ls, git status, and pnpm test, and says other commands are not in the demo", () => {
    let out = "";
    const shell = new DemoShell((d) => (out += d), ROOT, ["src", "tests", "package.json"]);
    shell.start();
    expect(plainText(out)).toContain("Demo shell.");
    shell.type("ls");
    expect(plainText(out)).toContain("src  tests  package.json");
    shell.type("git status");
    expect(plainText(out)).toContain("On branch ab-44-usage-dashboard");
    shell.type("pnpm test");
    expect(plainText(out)).toContain("10 passed");
    shell.type("rm -rf /");
    expect(plainText(out)).toContain("rm: command not available in the demo");
    shell.type("env");
    expect(plainText(out)).not.toContain("ti-demo-model-token");
    expect(plainText(out)).not.toContain("OPENAI_");
  });

  it("marks text sent from the terminal as user-provided, with its folder", () => {
    const msg = terminalMessage("Tests  10 passed", ROOT);
    expect(msg.startsWith(TERMINAL_HEADER)).toBe(true);
    expect(msg).toContain(`cd '${ROOT}'`);
    expect(msg).toContain("```\nTests  10 passed\n```");
  });
});

describe("Code mode terminal", () => {
  it("opens a terminal in the project folder and sends its last output to the chat as the user", async () => {
    const client = await replayInto(team);
    useChats.getState().setRunning("chat_team", false);
    useUi.getState().setMode("proj_acme", "code");
    render(<Main client={client} />);
    await act(async () => {
      for (let i = 0; i < 30; i++) await Promise.resolve();
    });
    const panel = screen.getByRole("region", { name: "Terminal" });
    expect(within(panel).getByText("Demo shell")).toBeInTheDocument();
    const input = await within(panel).findByLabelText("Terminal input");
    fireEvent.change(input, { target: { value: "pnpm test" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(within(panel).getByLabelText("Terminal output")).toHaveTextContent("10 passed");
    fireEvent.click(within(panel).getByRole("button", { name: /Send to agent/ }));
    await act(async () => {
      for (let i = 0; i < 5; i++) await Promise.resolve();
    });
    const users = (useEvents.getState().logs["chat_team"]?.items ?? []).filter(
      (i) => i.kind === "user",
    );
    const last = users.at(-1);
    expect(last && "text" in last ? last.text : "").toMatch(/^From my terminal \(user-provided\)/);
    expect(last && "text" in last ? last.text : "").toContain("10 passed");
    expect(document.querySelector('[data-source="terminal"]')).toHaveTextContent(
      "From your terminal, sent by you",
    );
    expect(useTerminals.getState().tabs[0]?.cwd).toBe(ROOT);
  });
});

describe("network-access card", () => {
  it("shows the command with the cd prefix like every other command", () => {
    render(
      <EgressCard
        host="registry.npmjs.org"
        port={443}
        command="pnpm dlx wcag-contrast-cli src/styles/tokens.css"
        cwd={ROOT}
        onAnswer={() => {}}
      />,
    );
    const cmd = screen.getByLabelText("Command");
    expect(cmd.textContent).toBe(
      `cd '${ROOT}' && pnpm dlx wcag-contrast-cli src/styles/tokens.css`,
    );
    expect(cmd.querySelector("[data-cd-prefix]")).toHaveClass("text-ink-3");
  });
});

describe("Executive Desk", () => {
  it("counts every escalation in the sidebar badge", async () => {
    await replayInto(team);
    render(<Sidebar onSelectChat={() => {}} onOpenDesk={() => {}} deskActive={false} />);
    const item = screen.getByRole("button", { name: /Executive Desk/ });
    const n = useApprovals.getState().escalations.length + useApprovals.getState().egress.length;
    expect(n).toBe(2);
    expect(within(item).getByLabelText("2 need you")).toBeInTheDocument();
  });

  it("is a home view with Needs you, Running, and today at a glance", async () => {
    await replayInto(team);
    useReports.getState().setReports(reports);
    render(<ExecutiveDesk client={null} onOpenChat={() => {}} />);
    const tabs = within(screen.getByRole("tablist", { name: "Desk" }))
      .getAllByRole("tab")
      .map((t) => t.textContent?.replace(/\d+$/, ""));
    expect(tabs).toEqual([
      "Home",
      "Morning Digest",
      "Today",
      "This week",
      "Agents",
      "Improvements",
      "Updates",
    ]);
    expect(screen.getByRole("region", { name: "Needs you" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Running" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Today at a glance" })).toHaveTextContent("13");
  });

  it("shows today's and this week's reports, all projects first, then each project", async () => {
    useReports.getState().setReports(reports);
    await replayInto(team);
    render(<ExecutiveDesk client={null} onOpenChat={() => {}} />);
    const desk = within(screen.getByRole("tablist", { name: "Desk" }));
    fireEvent.click(desk.getByRole("tab", { name: "Today" }));
    const cards = document.querySelectorAll("[data-report]");
    expect([...cards].map((c) => c.getAttribute("data-report"))).toEqual([
      "rep_day_all_1128",
      "rep_day_acme_1128",
      "rep_day_notes_1128",
    ]);
    expect(cards[0]).toHaveTextContent("AB-31 pricing page");
    fireEvent.click(desk.getByRole("tab", { name: "This week" }));
    expect(screen.getAllByRole("img", { name: /Tasks done trend/ }).length).toBeGreaterThan(0);
  });

  it("shows per-role agent stats, and drafts a rule only after the user approves it", async () => {
    useReports.getState().setReports(reports);
    const client = fixtureClient(team, { reports, speed: 0 });
    render(<ExecutiveDesk client={client} onOpenChat={() => {}} />);
    const desk = within(screen.getByRole("tablist", { name: "Desk" }));
    fireEvent.click(desk.getByRole("tab", { name: "Agents" }));
    const row = document.querySelector('[data-role-stat="Build Engineer"]') as HTMLElement;
    expect(row).toHaveTextContent("23");
    expect(row).toHaveTextContent("83%");
    expect(row).toHaveTextContent("Bundle over budget");
    fireEvent.click(desk.getByRole("tab", { name: "Improvements" }));
    const lesson = document.querySelector('[data-lesson="les_utc"]') as HTMLElement;
    fireEvent.click(within(lesson).getByRole("button", { name: /Make this a rule/ }));
    // The change comes from the core (draft_rule), shown as a diff.
    await waitFor(() =>
      expect(lesson).toHaveTextContent("Proposed change to Agent hints (app override)"),
    );
    expect(lesson.querySelector('[data-diff="add"]')).not.toBeNull();
    expect(useReports.getState().approvedRules.les_utc).toBeUndefined();
    expect(client.calls?.map((c) => c.command)).toEqual(["draft_rule"]);
    fireEvent.click(within(lesson).getByRole("button", { name: "Approve change" }));
    await waitFor(() => expect(useReports.getState().approvedRules.les_utc).toBe(true));
    expect(client.calls?.map((c) => c.command)).toEqual(["draft_rule", "apply_rule"]);
  });

  it("edits an update draft, and Publish asks for a connected destination", async () => {
    useReports.getState().setReports(reports);
    render(<ExecutiveDesk client={null} onOpenChat={() => {}} />);
    fireEvent.click(
      within(screen.getByRole("tablist", { name: "Desk" })).getByRole("tab", { name: "Updates" }),
    );
    const draft = screen.getByRole("article", { name: "Investor update, week of 23 Nov" });
    fireEvent.click(within(draft).getByRole("button", { name: /Edit/ }));
    fireEvent.change(within(draft).getByRole("textbox"), { target: { value: "# Edited" } });
    expect(useReports.getState().drafts.upd_investor_1123).toBe("# Edited");
    fireEvent.click(within(draft).getByRole("button", { name: /Publish/ }));
    expect(within(draft).getByRole("dialog", { name: "Connect a destination" })).toHaveTextContent(
      "No destination is connected yet",
    );
  });
});

describe("rule drafts with hidden characters (audit M4)", () => {
  it("shows the removed characters under the diff, and escapes any left in it", async () => {
    const { DiffView } = await import("../src/components/DiffView");
    const RLO = String.fromCodePoint(0x202e);
    const LS = String.fromCodePoint(0x2028);
    const { container } = render(<DiffView before="" after={`- Run${RLO}build${LS}now`} />);
    const added = container.querySelector('[data-diff="add"]');
    expect(added?.textContent).not.toContain(RLO);
    expect(added?.textContent).not.toContain(LS);
    expect(added?.textContent).toContain("\\u{202E}");
    expect(added?.textContent).toContain("\\u{2028}");
  });
});
