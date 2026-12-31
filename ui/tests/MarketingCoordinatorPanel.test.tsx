import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MarketingCoordinatorPanel } from "../src/components/MarketingCoordinatorPanel";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import { useProjects } from "../src/stores/projects";
import { team } from "./replay";

describe("MarketingCoordinatorPanel", () => {
  it("renders connected folders, the 6-role pipeline bar, and side-by-side X and LinkedIn cards", () => {
    render(<MarketingCoordinatorPanel />);

    expect(screen.getByRole("switch", { name: "Toggle Texas Inference" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByRole("switch", { name: "Toggle Acme Studio" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByRole("switch", { name: "Toggle Northstar Notes" })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    const pipeline = screen.getByRole("region", { name: "Marketing pipeline status" });
    expect(within(pipeline).getByText("Trend Scout")).toBeInTheDocument();
    expect(within(pipeline).getByText("Strategist")).toBeInTheDocument();
    expect(within(pipeline).getByText("X Writer")).toBeInTheDocument();
    expect(within(pipeline).getByText("LinkedIn Writer")).toBeInTheDocument();
    expect(within(pipeline).getByText("Quality Gate")).toBeInTheDocument();
    expect(within(pipeline).getByText("Human Approval Queue")).toBeInTheDocument();

    expect(screen.getByText("X staging (3)")).toBeInTheDocument();
    expect(screen.getByText("LinkedIn staging (3)")).toBeInTheDocument();
    expect(
      screen.getByText(/Drafts stay in pending review until you approve them/),
    ).toBeInTheDocument();
  });

  it("toggles project folders and connects a new project folder", () => {
    render(<MarketingCoordinatorPanel />);

    fireEvent.click(screen.getByRole("switch", { name: "Toggle Northstar Notes" }));
    expect(screen.getByText("X staging (2)")).toBeInTheDocument();
    expect(screen.getByText("LinkedIn staging (2)")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Add project folder/ }));
    const form = screen.getByRole("region", { name: "Add project folder form" });
    fireEvent.change(within(form).getByLabelText("Project name"), {
      target: { value: "Vault Ops" },
    });
    fireEvent.change(within(form).getByLabelText("Project path"), {
      target: { value: "~/Desktop/vault-ops" },
    });
    fireEvent.change(within(form).getByLabelText("Recent shipped milestone"), {
      target: { value: "Shipped deterministic vault linter" },
    });
    fireEvent.click(within(form).getByRole("button", { name: "Connect folder" }));

    expect(screen.getByRole("switch", { name: "Toggle Vault Ops" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByText("X staging (3)")).toBeInTheDocument();
    expect(screen.getByRole("article", { name: "Vault Ops X draft" })).toBeInTheDocument();
  });

  it("blocks approval when inline edit introduces slop, then allows approval once revised clean", () => {
    render(<MarketingCoordinatorPanel />);

    const card = screen.getByRole("article", { name: "Texas Inference X draft" });
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));

    fireEvent.change(within(card).getByLabelText("Draft hook"), {
      target: { value: "Texas Inference — a game-changer;" },
    });
    expect(within(card).getByText(/Quality Gate: Blocked/)).toBeInTheDocument();

    fireEvent.click(within(card).getByRole("button", { name: "Save revision" }));
    expect(within(card).getByText("Needs revision")).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Approve" })).toBeDisabled();

    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(card).getByLabelText("Draft hook"), {
      target: { value: "Texas Inference shipped local approval gates." },
    });
    fireEvent.click(within(card).getByRole("button", { name: "Save revision" }));

    expect(within(card).getByText("Pending review")).toBeInTheDocument();
    const approveBtn = within(card).getByRole("button", { name: "Approve" });
    expect(approveBtn).toBeEnabled();
    fireEvent.click(approveBtn);
    expect(within(card).getByText("Approved")).toBeInTheDocument();
  });

  it("supports reject and 1-click copy controls", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    render(<MarketingCoordinatorPanel />);

    const card = screen.getByRole("article", { name: "Acme Studio LinkedIn draft" });
    fireEvent.click(within(card).getByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText.mock.calls[0]?.[0]).toContain("Acme Studio");

    fireEvent.click(within(card).getByRole("button", { name: "Reject" }));
    expect(within(card).getByText("Rejected")).toBeInTheDocument();
  });

  it("is wired into SettingsModal under the Marketing team section", () => {
    useProjects.getState().setProjects(team.projects);
    const client = fixtureClient(team, { speed: 0, os: "macos" });
    render(<SettingsModal client={client} initial="agent" onClose={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "Marketing team" }));
    expect(screen.getByRole("heading", { name: "Marketing Coordinator" })).toBeInTheDocument();
  });
});
