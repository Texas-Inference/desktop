// UT-12 (fixtures): TaskList, DiffView, and the restore buttons.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DiffView } from "../src/components/DiffView";
import { FilePreview } from "../src/components/FilePreview";
import { TaskList } from "../src/components/TaskList";
import type { CoreClient } from "../src/core/client";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import type { Task } from "../src/core/types.gen";
import shipRun from "../src/fixtures/ship-run.json";

const timeline = shipRun as unknown as Timeline;

describe("TaskList", () => {
  const tasks: Task[] = [
    { id: "1", text: "Plan", state: "done", depth: 0 },
    { id: "2", text: "Read the card", state: "done", depth: 1 },
    { id: "3", text: "Build", state: "in_progress", depth: 0 },
    { id: "4", text: "Page", state: "pending", depth: 1 },
    { id: "5", text: "Monthly prices only.", state: "note", depth: 0 },
  ];

  it("renders states, nesting, notes, and progress", () => {
    render(<TaskList tasks={tasks} />);
    const items = screen.getAllByRole("listitem");
    expect(items.map((li) => li.dataset.state)).toEqual([
      "done",
      "done",
      "in_progress",
      "pending",
      "note",
    ]);
    expect(items[1]?.style.paddingLeft).toBe("22px");
    expect(items[0]?.style.paddingLeft).toBe("4px");
    expect(screen.getByText("Monthly prices only.")).toBeInTheDocument();
    expect(screen.getByText(/of/).textContent).toMatch(/2 of 4 done/);
    expect(screen.getAllByLabelText("Done")).toHaveLength(2);
    expect(screen.getByLabelText("In progress")).toBeInTheDocument();
  });

  it("shows an empty state", () => {
    render(<TaskList tasks={[]} />);
    expect(screen.getByText("No tasks yet.")).toBeInTheDocument();
  });
});

describe("DiffView", () => {
  it("renders the fixture's index.md change with line numbers", () => {
    const before = timeline.snapshots.proj_acme?.["src/pages/index.md"] ?? "";
    const after = timeline.files.proj_acme?.["src/pages/index.md"] ?? "";
    const { container } = render(<DiffView before={before} after={after} />);
    const adds = [...container.querySelectorAll('[data-diff="add"]')].map((r) => r.textContent);
    const dels = [...container.querySelectorAll('[data-diff="del"]')].map((r) => r.textContent);
    expect(adds.some((t) => t?.includes("[Pricing](/pricing)"))).toBe(true);
    expect(dels.some((t) => t?.includes("pay as you go"))).toBe(true);
    expect(container).toHaveTextContent("@@ -8,6 +8,7 @@");
  });

  it("renders a unified diff from the core", () => {
    const { container } = render(<DiffView unified={"@@ -3,2 +3,2 @@\n ctx\n-old\n+new\n"} />);
    expect(container.querySelectorAll('[data-diff="ctx"]')).toHaveLength(1);
    expect(container.querySelector('[data-diff="del"]')).toHaveTextContent("4");
  });
});

describe("restore buttons", () => {
  function preview(client: CoreClient, path: string, change?: "added" | "modified") {
    return render(
      <FilePreview
        client={client}
        projectId="proj_acme"
        path={path}
        change={change}
        showDiff={false}
        onShowDiff={() => {}}
        onClose={() => {}}
      />,
    );
  }

  it("offers Restore previous version for a file with a snapshot, through a confirm", async () => {
    const client = fixtureClient(timeline);
    const restore = vi.spyOn(client, "restoreFile");
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    preview(client, "src/pages/index.md", "modified");
    const button = await screen.findByRole("button", { name: /Restore previous version/ });
    expect(screen.queryByRole("button", { name: /Move to trash/ })).toBeNull();
    expect(screen.getByRole("switch", { name: /Show changes/ })).toBeInTheDocument();
    await act(async () => fireEvent.click(button));
    expect(confirm).toHaveBeenCalled();
    expect(restore).toHaveBeenCalledWith("proj_acme", "src/pages/index.md");
    confirm.mockRestore();
  });

  it("offers Move to trash for a file the agent created in this chat", async () => {
    const client = fixtureClient(timeline);
    const restore = vi.spyOn(client, "restoreFile");
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    preview(client, "src/pages/pricing.md", "added");
    const button = await screen.findByRole("button", { name: /Move to trash/ });
    expect(screen.queryByRole("button", { name: /Restore previous version/ })).toBeNull();
    fireEvent.click(button);
    expect(confirm).toHaveBeenCalled();
    expect(restore).not.toHaveBeenCalled();
    confirm.mockRestore();
  });

  it("offers neither for a file the chat did not change", async () => {
    const client = fixtureClient(timeline);
    preview(client, "README.md");
    await waitFor(() => expect(screen.getByLabelText("Preview")).toHaveTextContent("acme-site"));
    expect(
      screen.queryByRole("button", { name: /Restore previous version|Move to trash/ }),
    ).toBeNull();
  });
});
