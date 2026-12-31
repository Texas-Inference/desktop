import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BoardOpsPanel } from "../src/components/BoardOpsPanel";
import { ChromeMcpSection } from "../src/components/ChromeMcpSection";
import { GpuKanbanPanel } from "../src/components/GpuKanbanPanel";
import { RightPanel } from "../src/components/RightPanel";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import type { ProjectMeta } from "../src/core/types.gen";
import { CHROME_MCP_STORAGE_KEY } from "../src/lib/chromeMcp";
import { analyzeContextFile, compactContextFile } from "../src/lib/contextOptimizer";
import { parseGpuQueueJson, validateGpuCapacity } from "../src/lib/gpuQueue";
import { GPU_QUEUE_STORAGE_KEY, useGpuQueue } from "../src/stores/gpuQueue";
import { useProjects } from "../src/stores/projects";
import { resetStores } from "../src/stores/reset";
import { PANEL_TABS_STORAGE_KEY, useUi } from "../src/stores/ui";

function makeProject(overrides: Partial<ProjectMeta> = {}): ProjectMeta {
  return {
    id: "proj_v014",
    name: "Texas Desktop",
    root: "/repo/texas-desktop",
    missing: false,
    autoModeDefault: false,
    ...overrides,
  };
}

function makeBloatedClaudeMd(lines = 450): string {
  const out: string[] = ["# Project Rules", "", "## Core Engineering Standards"];
  for (let i = 1; i <= 15; i += 1) {
    out.push(`- Always run unit tests before committing feature ${i}.`);
  }
  out.push("", "## Background Narrative");
  while (out.length < lines) {
    out.push(
      `Historical narrative paragraph line ${out.length}: this verbose prose repeats context about old meetings and background notes.`,
    );
  }
  return out.join("\n");
}

function makeTimeline(files: Record<string, string> = {}): Timeline {
  return {
    description: "v0.1.4 foundation test timeline",
    projects: [makeProject()],
    chats: [],
    activeChatId: "",
    trees: { proj_v014: Object.keys(files) },
    files: { proj_v014: files },
    snapshots: {},
    steps: [],
  };
}

describe("Desktop v0.1.4 Foundation", () => {
  beforeEach(() => {
    localStorage.clear();
    resetStores();
    useProjects.getState().setProjects([makeProject()]);
  });

  describe("1. 1-Click Chrome DevTools MCP Attach Toggle (Settings -> Integrations & Browser)", () => {
    it("opens under Settings -> Integrations & Browser, persists toggle, and configures chrome-devtools-mcp", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0, os: "windows" });
      render(<SettingsModal client={client} initial="integrations" onClose={() => {}} />);

      const nav = screen.getByRole("navigation", { name: "Settings sections" });
      expect(within(nav).getByRole("button", { name: "Integrations & Browser" })).toHaveAttribute(
        "aria-current",
        "page",
      );

      const toggle = screen.getByRole("switch", { name: "Connect my Chrome" });
      await waitFor(() => expect(toggle).not.toBeDisabled());
      expect(toggle).toHaveAttribute("aria-checked", "false");

      fireEvent.click(toggle);

      await waitFor(() => {
        expect(toggle).toHaveAttribute("aria-checked", "true");
        expect(useUi.getState().chromeMcpEnabled).toBe(true);
      });
      expect(localStorage.getItem(CHROME_MCP_STORAGE_KEY)).toContain('"enabled":true');
      const addCall = client.calls?.find(
        (c) => c.command === "mcp_add" && c.args[1] === "chrome-devtools",
      );
      expect(addCall).toBeTruthy();
      expect(addCall?.args[2]).toBe("npx");
      expect(addCall?.args[3]).toEqual([
        "-y",
        "chrome-devtools-mcp@latest",
        "--browserUrl",
        "http://127.0.0.1:9222",
      ]);

      // Toggle off removes chrome-devtools MCP server and persists false
      fireEvent.click(toggle);
      await waitFor(() => {
        expect(toggle).toHaveAttribute("aria-checked", "false");
        expect(useUi.getState().chromeMcpEnabled).toBe(false);
      });
      expect(
        client.calls?.find((c) => c.command === "mcp_remove" && c.args[1] === "chrome-devtools"),
      ).toBeTruthy();
    });

    it("tests Chrome DevTools connection and shows clear setup helper when remote debugging is off", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0, os: "windows" });
      const probeFn = vi
        .fn()
        .mockResolvedValueOnce({
          connected: false,
          detail: "Chrome remote debugging is not listening on 127.0.0.1:9222.",
        })
        .mockResolvedValueOnce({
          connected: true,
          browser: "Chrome/134.0",
          detail: "Connected to Chrome/134.0 on 127.0.0.1:9222.",
        });

      render(
        <ChromeMcpSection client={client} projectId="proj_v014" os="windows" probeFn={probeFn} />,
      );

      // Setup helper shows Windows --remote-debugging-port=9222 command
      expect(screen.getByTestId("chrome-setup-helper")).toHaveTextContent(
        "--remote-debugging-port=9222",
      );

      fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
      expect(await screen.findByTestId("chrome-mcp-status")).toHaveTextContent(
        "Remote debugging not enabled",
      );
      expect(screen.getByTestId("chrome-setup-helper")).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
      expect(await screen.findByTestId("chrome-mcp-status")).toHaveTextContent("Connected");
      expect(screen.queryByTestId("chrome-setup-helper")).toBeNull();
    });

    it("disables toggle when no project is selected, probes via client IPC, and surfaces mcpRemove errors", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0, os: "windows" });
      const probeSpy = vi.spyOn(client, "probeChromeDebugPort");
      const { rerender } = render(<ChromeMcpSection client={client} projectId="" os="windows" />);

      expect(screen.getByText(/Select a project first/)).toBeInTheDocument();
      expect(screen.getByRole("switch", { name: "Connect my Chrome" })).toBeDisabled();

      // Test connection invokes client.probeChromeDebugPort (Rust IPC, CSP-safe)
      fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
      await waitFor(() => expect(probeSpy).toHaveBeenCalledWith(9222));

      // With project selected and chrome-devtools already in mcpList, toggle syncs to ON and surfaces mcpRemove error
      vi.spyOn(client, "mcpList").mockResolvedValueOnce([
        {
          name: "chrome-devtools",
          command: "npx",
          args: ["-y", "chrome-devtools-mcp@latest", "--browserUrl", "http://127.0.0.1:9222"],
          env: {},
          secretEnv: [],
          secretArgs: [],
          enabled: true,
        },
      ]);
      vi.spyOn(client, "mcpRemove").mockRejectedValueOnce(new Error("remove refused"));

      rerender(<ChromeMcpSection client={client} projectId="proj_v014" os="windows" />);
      const toggle = screen.getByRole("switch", { name: "Connect my Chrome" });
      await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));

      fireEvent.click(toggle);
      expect(await screen.findByText("remove refused")).toBeInTheDocument();
    });
  });

  describe("2. Customizable Sidebar Tabs (X / +)", () => {
    it("hides tabs via X, persists hidden state, and restores hidden or upcoming tabs via +", () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      render(<RightPanel client={client} projectId="proj_v014" chatId={null} />);

      expect(screen.getByRole("tab", { name: "Files" })).toBeInTheDocument();
      expect(screen.getByRole("tab", { name: "Tasks" })).toBeInTheDocument();

      // Hide Tasks tab
      fireEvent.click(screen.getByRole("button", { name: "Hide Tasks tab" }));
      expect(screen.queryByRole("tab", { name: "Tasks" })).toBeNull();
      expect(useUi.getState().hiddenTabs["tasks"]).toBe(true);
      expect(localStorage.getItem(PANEL_TABS_STORAGE_KEY)).toContain('"tasks":true');

      // Open + menu and restore Tasks
      fireEvent.click(screen.getByRole("button", { name: "Customize tabs" }));
      const menu = screen.getByRole("menu", { name: "Add or restore tabs" });
      expect(within(menu).getByRole("menuitem", { name: "Tasks" })).toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Company Brain" })).toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Team" })).toBeInTheDocument();

      fireEvent.click(within(menu).getByRole("menuitem", { name: "Tasks" }));
      expect(screen.getByRole("tab", { name: "Tasks" })).toBeInTheDocument();

      // Enable upcoming Company Brain tab via +
      fireEvent.click(screen.getByRole("button", { name: "Customize tabs" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Company Brain" }));
      expect(screen.getByRole("tab", { name: "Company Brain" })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      expect(screen.getByRole("button", { name: "Open GPU Queue" })).toBeInTheDocument();
    });
  });

  describe("3. Embedded Interactive GPU Kanban Panel (Company Brain -> GPU Queue)", () => {
    it("opens GPU Queue inside BoardOpsPanel and renders live TI CI + Model Eval summary without $0 API cost fluff", () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      render(<BoardOpsPanel client={client} />);

      fireEvent.click(screen.getByRole("tab", { name: "GPU Queue" }));
      const panel = screen.getByTestId("gpu-kanban-panel");
      expect(panel).toBeInTheDocument();
      expect(within(panel).getByTestId("gpu-summary-ti-ci")).toHaveTextContent("TI CI Runners");
      expect(within(panel).getByTestId("gpu-summary-model-eval")).toHaveTextContent(
        "Model Eval Summary",
      );
      expect(panel.textContent).not.toMatch(/\$0 API cost/i);
      expect(panel.textContent).not.toMatch(/shootout/i);
    });

    it("supports drag-and-drop lane moves, enforces 8-GPU capacity validation, and persists gpu-queue.json on Save Queue", () => {
      render(<GpuKanbanPanel />);

      const nowLane = screen.getByTestId("gpu-lane-now");
      const overnightJob = screen.getByTestId("gpu-job-job-overnight-sft");

      // Drag 8-GPU overnight job into Now P1 (which already has 6 GPUs -> 14 / 8 GPUs over capacity)
      const transferData: Record<string, string> = {};
      const dataTransfer = {
        setData: (k: string, v: string) => {
          transferData[k] = v;
        },
        getData: (k: string) => transferData[k] ?? "",
      };
      fireEvent.dragStart(overnightJob, { dataTransfer });
      fireEvent.dragOver(nowLane, { dataTransfer });
      fireEvent.drop(nowLane, { dataTransfer });

      expect(screen.getByTestId("gpu-capacity-badge")).toHaveTextContent("14 / 8 GPUs in Now P1");
      expect(screen.getByRole("alert")).toHaveTextContent(/exceeds 8-GPU capacity by 6 GPUs/);
      expect(screen.getByRole("button", { name: "Save Queue" })).toBeDisabled();

      // Move 8-GPU job back to Overnight P3 using quick move -> back to 6 / 8 GPUs
      fireEvent.click(
        screen.getByRole("button", { name: "Move Overnight Context-Compaction SFT later" }),
      );
      expect(screen.getByTestId("gpu-capacity-badge")).toHaveTextContent("6 / 8 GPUs in Now P1");
      expect(screen.getByRole("button", { name: "Save Queue" })).toBeEnabled();

      // Save Queue persists valid gpu-queue.json locally and shows accurate status
      fireEvent.click(screen.getByRole("button", { name: "Save Queue" }));
      expect(screen.getByRole("status")).toHaveTextContent(
        "Queue saved locally. Use Copy JSON to export gpu-queue.json.",
      );
      const savedRaw = localStorage.getItem(GPU_QUEUE_STORAGE_KEY);
      expect(savedRaw).not.toBeNull();
      const parsed = parseGpuQueueJson(savedRaw ?? "");
      expect(parsed).not.toBeNull();
      expect(validateGpuCapacity(parsed ?? []).overCapacity).toBe(false);
      expect(useGpuQueue.getState().dirty).toBe(false);
    });
  });

  describe("4. 'Optimize Me' Context Compaction Button (Settings -> Agent)", () => {
    it("flags context rot > 100 and > 400 lines and compacts bloated CLAUDE.md to strict < 80 lines", () => {
      const lean = analyzeContextFile("# Rules\n- Keep it short.", "CLAUDE.md");
      expect(lean.severity).toBe("healthy");

      const medium = analyzeContextFile(makeBloatedClaudeMd(150), "CLAUDE.md");
      expect(medium.severity).toBe("warning");

      const bloated = makeBloatedClaudeMd(450);
      const severe = analyzeContextFile(bloated, "CLAUDE.md");
      expect(severe.severity).toBe("critical");
      expect(severe.benchmarkNote).toContain("ETH Zurich");
      expect(severe.benchmarkNote).toContain("+10.2% accuracy");
      expect(severe.benchmarkNote).toContain("98.8% token reduction");

      const compacted = compactContextFile(bloated);
      expect(compacted.compactedLines).toBeLessThan(80);
      expect(compacted.linesSaved).toBeGreaterThan(350);
      expect(compacted.tokenReductionPct).toBeGreaterThan(80);
      expect(compacted.compacted).toContain("# Project Rules");
      expect(compacted.compacted).toContain("Always run unit tests");
    });

    it("renders Optimize Me inside Settings -> Agent and shows < 80-line compaction preview", async () => {
      const bloated = makeBloatedClaudeMd(440);
      const client = fixtureClient(makeTimeline({ "CLAUDE.md": bloated }), { speed: 0 });

      render(<SettingsModal client={client} initial="agent" onClose={() => {}} />);

      const card = await screen.findByTestId("context-optimizer-card");
      expect(await within(card).findByTestId("context-rot-badge")).toHaveTextContent(
        /Severe context rot \(440 lines > 400\)/,
      );
      expect(card).toHaveTextContent("ETH Zurich");
      expect(card).toHaveTextContent("+10.2% accuracy");
      expect(card).toHaveTextContent("98.8% token reduction");

      fireEvent.click(within(card).getByRole("button", { name: "Optimize Me" }));

      const preview = within(card).getByTestId("context-compaction-preview");
      expect(preview).toHaveTextContent("CLAUDE.md");
      const compactedText = within(card).getByTestId("context-compacted-text").textContent ?? "";
      expect(compactedText.split("\n").length).toBeLessThan(80);
    });
  });
});
