import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { MarketingCoordinatorPanel } from "../src/components/MarketingCoordinatorPanel";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import { tauriClient } from "../src/core/tauriClient";
import type { Timeline } from "../src/core/timeline";
import type { ChatMeta, ProjectMeta } from "../src/core/types.gen";
import { computeCiMonthlySpend, TI_CI_PLAN_ALLOWANCES } from "../src/lib/ciRunner";
import { Main } from "../src/screens/Main";
import { useChats } from "../src/stores/chats";
import { useCiRunner } from "../src/stores/ciRunner";
import { useProjects } from "../src/stores/projects";
import { resetStores } from "../src/stores/reset";
import { useUi } from "../src/stores/ui";

vi.mock("@tauri-apps/api/app", () => ({
  getVersion: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: () => false,
}));

function makeProject(overrides: Partial<ProjectMeta> = {}): ProjectMeta {
  return {
    id: "proj_v013",
    name: "Texas Vault",
    root: "C:\\Users\\developer\\vault",
    missing: false,
    autoModeDefault: false,
    ...overrides,
  };
}

function makeChat(overrides: Partial<ChatMeta> = {}): ChatMeta {
  return {
    id: "chat_1",
    projectId: "proj_v013",
    title: "First thread",
    created: "2026-04-10T10:00:00Z",
    updated: "2026-04-10T10:05:00Z",
    running: false,
    pendingApprovals: 0,
    imported: false,
    ...overrides,
  };
}

function makeTimeline(overrides: Partial<Timeline> = {}): Timeline {
  return {
    description: "v0.1.3 test timeline",
    projects: [makeProject()],
    chats: [
      makeChat({ id: "chat_1", title: "First thread", updated: "2026-04-10T10:05:00Z" }),
      makeChat({ id: "chat_2", title: "Second thread", updated: "2026-04-10T11:00:00Z" }),
    ],
    activeChatId: "chat_2",
    trees: { proj_v013: ["README.md"] },
    files: { proj_v013: { "README.md": "# Vault\n" } },
    snapshots: {},
    steps: [],
    ...overrides,
  };
}

describe("Desktop v0.1.3 UX Polish", () => {
  beforeEach(() => {
    localStorage.clear();
    resetStores();
    vi.mocked(getVersion).mockReset();
    vi.mocked(invoke).mockReset();
  });

  describe("1. About real Tauri version + 1-click Download & Restart update button", () => {
    it("reads the real Tauri app version via getVersion() in tauriClient.appInfo()", async () => {
      vi.mocked(invoke).mockResolvedValueOnce({
        version: "0.1.0",
        gooseCommit: "abcdef1234567",
        patches: 12,
        updatesConfigured: true,
        os: "windows",
      });
      vi.mocked(getVersion).mockResolvedValueOnce("0.1.3");

      const info = await tauriClient().appInfo();
      expect(info.version).toBe("0.1.3");
      expect(getVersion).toHaveBeenCalledTimes(1);
    });

    it("shows a 1-click Download & Restart button when an update is available and calls installUpdate", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0, os: "windows" });
      vi.spyOn(client, "checkUpdates").mockResolvedValueOnce({
        status: "available",
        version: "0.1.3",
      });
      const installSpy = vi.spyOn(client, "installUpdate").mockResolvedValueOnce();

      render(<SettingsModal client={client} initial="about" onClose={() => {}} />);

      expect(screen.queryByRole("button", { name: /Download & Restart/ })).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: /Check for updates/ }));

      const downloadBtn = await screen.findByRole("button", { name: /Download & Restart/ });
      expect(downloadBtn).toBeInTheDocument();
      fireEvent.click(downloadBtn);

      await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));
    });
  });

  describe("2. Custom sidebar chat context menu: Rename, Pin, Archive, Delete", () => {
    it("supports Rename, Pin, and Archive from the chat context menu", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      const renameSpy = vi.spyOn(client, "renameChat");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      const nav = screen.getByRole("navigation");
      const firstBtn = within(nav).getByRole("button", { name: "First thread" });

      // Right-click opens menu with Rename, Pin, Archive, Delete chat
      fireEvent.contextMenu(firstBtn, { clientX: 80, clientY: 120 });
      const menu = screen.getByRole("menu", { name: "Actions for First thread" });
      expect(within(menu).getByRole("menuitem", { name: "Rename" })).toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Pin" })).toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Archive" })).toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Delete chat" })).toBeInTheDocument();

      // Pin moves First thread above Second thread
      fireEvent.click(within(menu).getByRole("menuitem", { name: "Pin" }));
      expect(useUi.getState().pinnedChats["chat_1"]).toBe(true);
      const orderedButtons = within(nav)
        .getAllByRole("button")
        .map((b) => b.textContent ?? "");
      expect(orderedButtons.indexOf("First thread")).toBeLessThan(
        orderedButtons.indexOf("Second thread"),
      );

      // Rename via context menu inline input
      fireEvent.contextMenu(within(nav).getByRole("button", { name: "First thread" }), {
        clientX: 80,
        clientY: 120,
      });
      fireEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
      const renameInput = screen.getByLabelText("Rename chat");
      fireEvent.change(renameInput, { target: { value: "Renamed thread" } });
      fireEvent.keyDown(renameInput, { key: "Enter" });

      await waitFor(() => {
        expect(renameSpy).toHaveBeenCalledWith("chat_1", "Renamed thread");
        expect(useChats.getState().chats["chat_1"]?.title).toBe("Renamed thread");
      });

      // Archive moves the chat into the collapsible Archived section
      fireEvent.contextMenu(within(nav).getByRole("button", { name: "Renamed thread" }), {
        clientX: 80,
        clientY: 120,
      });
      fireEvent.click(screen.getByRole("menuitem", { name: "Archive" }));

      expect(useUi.getState().archivedChats["chat_1"]).toBe(true);
      expect(within(nav).queryByRole("button", { name: "Renamed thread" })).toBeNull();
      const archivedToggle = within(nav).getByRole("button", { name: "Archived (1)" });
      fireEvent.click(archivedToggle);
      expect(within(nav).getByRole("button", { name: "Renamed thread" })).toBeInTheDocument();
    });
  });

  describe("3 & 4. Bigger Settings Modal + Collapsible Third-Party Notices", () => {
    it("renders Settings modal with generous ~82vw x ~84vh max-w-5xl dimensions", () => {
      useProjects.getState().setProjects([makeProject()]);
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      render(<SettingsModal client={client} initial="about" onClose={() => {}} />);

      const panel = screen.getByTestId("settings-modal-panel");
      expect(panel.className).toContain("w-[82vw]");
      expect(panel.className).toContain("h-[84vh]");
      expect(panel.className).toContain("max-w-5xl");
    });

    it("keeps Third-Party Notices collapsed by default and expands on click", () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      render(<SettingsModal client={client} initial="about" onClose={() => {}} />);

      const section = screen.getByRole("region", { name: "Third-party notices" });
      const trigger = within(section).getByRole("button", { name: /Third-party notices/ });
      expect(trigger).toHaveAttribute("aria-expanded", "false");
      expect(within(section).queryByText(/React Flow by xyflow/)).toBeNull();

      fireEvent.click(trigger);
      expect(trigger).toHaveAttribute("aria-expanded", "true");
      expect(within(section).getByText(/React Flow by xyflow/)).toBeInTheDocument();
    });
  });

  describe("5. Settings -> CI Runner Coding Plan allowances, spend bar, and 2-step checklist", () => {
    it("displays Starter/Pro/Max allowances, Monthly CI Spend bar, and 2-step setup checklist without Desktop bonus or Standalone noise", () => {
      const proj = makeProject();
      useProjects.getState().setProjects([proj]);
      useCiRunner.getState().setUsedVcpuMin(proj.root, 3_500);
      const client = fixtureClient(makeTimeline(), { speed: 0 });

      render(<SettingsModal client={client} initial="ci-runner" onClose={() => {}} />);
      const panel = screen.getByTestId("ci-runner-panel");

      // No Desktop +10% bonus or Standalone noise
      expect(within(panel).queryByText(/Desktop \+10% bonus/i)).toBeNull();
      expect(within(panel).queryByText(/Standalone/i)).toBeNull();

      // Locked TI Connect Coding Plan allowances
      expect(within(panel).getByText(/1,000 free vCPU-min/)).toBeInTheDocument();
      expect(within(panel).getByText(/\$1\.25 \/ 1k overage/)).toBeInTheDocument();
      expect(within(panel).getByText(/3,000 free vCPU-min/)).toBeInTheDocument();
      expect(within(panel).getByText(/\$1\.00 \/ 1k overage/)).toBeInTheDocument();
      expect(within(panel).getByText(/10,000 free vCPU-min/)).toBeInTheDocument();
      expect(within(panel).getByText(/\$0\.30 \/ 1k overage/)).toBeInTheDocument();

      // Monthly CI Allowance & Spend bar shows overage calculation (500 overage on Pro @ $1.00/1k = $0.50)
      const spendBar = within(panel).getByTestId("ci-monthly-spend-bar");
      expect(spendBar).toHaveTextContent("3,500 / 3,000 vCPU-min");
      expect(spendBar).toHaveTextContent("Overage: $0.50");

      // 2-step Enable TI CI checklist
      const checklist = within(panel).getByRole("list", { name: "TI CI setup checklist" });
      expect(within(checklist).getByText(/\.github\/workflows/)).toBeInTheDocument();
      expect(within(checklist).getByText(/runs-on: ti-ci/)).toBeInTheDocument();
      expect(within(checklist).getByText(/GitHub push & runner sync status/)).toBeInTheDocument();

      // Enabling TI CI keeps Step 1 Pending until explicitly confirmed (never auto-checked)
      fireEvent.click(within(panel).getByRole("switch", { name: /Enable Texas Inference CI/i }));
      const pendingButtons = within(checklist).getAllByRole("button", { name: "Pending" });
      expect(pendingButtons).toHaveLength(2);
      const step1Button = pendingButtons[0];
      if (!step1Button) throw new Error("missing Step 1 button");
      fireEvent.click(step1Button);
      expect(within(checklist).getByRole("button", { name: "Updated" })).toBeInTheDocument();
      expect(within(checklist).getByRole("button", { name: "Push to sync" })).toBeInTheDocument();

      // Pure spend math check for Max plan
      const maxPlan = TI_CI_PLAN_ALLOWANCES[2];
      expect(maxPlan).toBeDefined();
      if (maxPlan) {
        const maxSpend = computeCiMonthlySpend(12_000, maxPlan);
        expect(maxSpend.overageVcpuMin).toBe(2_000);
        expect(maxSpend.overageUsd).toBeCloseTo(0.6, 5);
      }
    });
  });

  describe("6. New Project create folder, Batch Task 'Do it', and Staging Queue full-width editor", () => {
    it("creates a new project folder directly from the sidebar New project form", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      const createProjectSpy = vi.spyOn(client, "createProject");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      fireEvent.click(screen.getByRole("button", { name: "New project" }));
      const form = screen.getByRole("region", { name: "New project folder" });
      await waitFor(() =>
        expect(within(form).getByTestId("new-project-parent")).toHaveTextContent(
          "/Users/demo/Documents/Texas Inference",
        ),
      );
      fireEvent.change(within(form).getByLabelText("New project name"), {
        target: { value: "fresh-folder" },
      });
      fireEvent.click(within(form).getByRole("button", { name: "Create folder" }));

      await waitFor(() => {
        expect(createProjectSpy).toHaveBeenCalledWith(
          "/Users/demo/Documents/Texas Inference",
          "fresh-folder",
        );
      });
    });

    it("launches a Suggested Batch Task immediately in a new chat when clicking 'Do it'", async () => {
      const client = fixtureClient(makeTimeline(), { speed: 0 });
      const createChatSpy = vi.spyOn(client, "createChat");
      const sendPromptSpy = vi.spyOn(client, "sendPrompt");

      render(<Main client={client} />);
      await screen.findByLabelText("Message");

      fireEvent.click(screen.getByRole("button", { name: "Settings" }));
      fireEvent.click(screen.getByRole("button", { name: "Coding plan" }));

      const doItButtons = screen.getAllByRole("button", { name: /Do it/ });
      expect(doItButtons.length).toBeGreaterThan(0);
      expect(screen.queryByRole("button", { name: /Copy prompt/i })).toBeNull();

      const firstDoIt = doItButtons[0];
      if (!firstDoIt) throw new Error("missing Do it button");
      await act(async () => {
        fireEvent.click(firstDoIt);
        await Promise.resolve();
      });

      await waitFor(() => {
        expect(createChatSpy).toHaveBeenCalledWith("proj_v013");
        expect(sendPromptSpy).toHaveBeenCalledTimes(1);
      });
      // Modal closes when Do it launches the chat
      expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    });

    it("shows the 1-line Staging Queue header and expands the draft editor to a full-width composer", () => {
      render(<MarketingCoordinatorPanel />);

      expect(
        screen.getByText("Outbound drafts held for founder approval before sending."),
      ).toBeInTheDocument();

      const grid = screen.getByTestId("staging-queue-grid");
      expect(grid.className).toContain("md:grid-cols-2");

      const card = screen.getByRole("article", { name: "Texas Inference X draft" });
      fireEvent.click(within(card).getByRole("button", { name: "Edit" }));

      expect(grid.className).not.toContain("md:grid-cols-2");
      const composer = within(card).getByTestId("staging-draft-composer");
      expect(composer.className).toContain("w-full");
      const body = within(card).getByLabelText("Draft body") as HTMLTextAreaElement;
      expect(body.rows).toBe(8);
    });
  });
});
