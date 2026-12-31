// Step 7: the Desk's Today and This week read list_reports and report_ready.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ExecutiveDesk } from "../src/components/ExecutiveDesk";
import { applyEvent } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Report } from "../src/core/types.gen";
import deskJson from "../src/fixtures/desk.json";
import { useProjects } from "../src/stores/projects";
import { useReports } from "../src/stores/reports";
import { useUi } from "../src/stores/ui";
import { team } from "./replay";

const reports = (deskJson as unknown as { reports: Report[] }).reports;

describe("Desk on real reports", () => {
  it("starts empty and fills when the core sends report_ready", () => {
    useUi.getState().setDeskTab("today");
    render(<ExecutiveDesk client={null} onOpenChat={() => {}} />);
    expect(screen.getByText("No report for today yet")).toBeInTheDocument();
    const day = reports.find((r) => r.id === "rep_day_all_1128") as Report;
    applyEvent({ type: "report_ready", report: day });
    return waitFor(() => expect(screen.queryByText("No report for today yet")).toBeNull());
  });

  it("Generate now and Regenerate ask the core for the period", async () => {
    useProjects.getState().setProjects(team.projects);
    useUi.getState().setDeskTab("today");
    const client = fixtureClient(team, { reports, speed: 0 });
    client.subscribe({ event: applyEvent, userPrompt: () => {} });
    render(<ExecutiveDesk client={client} onOpenChat={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: "Generate now" }));
    await waitFor(() => expect(useReports.getState().reports.length).toBeGreaterThan(0));
    expect(client.calls).toContainEqual({ command: "generate_report", args: ["all", "day"] });
    const regen = await screen.findAllByRole("button", { name: /Regenerate/ });
    fireEvent.click(regen[0] as HTMLElement);
    expect(
      client.calls?.filter((c) => c.command === "generate_report").length,
    ).toBeGreaterThanOrEqual(2);
    fireEvent.click(
      within(screen.getByRole("tablist", { name: "Desk" })).getByRole("tab", { name: "This week" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Generate now" }));
    expect(client.calls).toContainEqual({ command: "generate_report", args: ["all", "week"] });
  });
});
