// Step 7: Settings (spec 10.3) through the core client.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { SettingsModal, unavailableReason } from "../src/components/SettingsModal";
import { KEEP_SECRET } from "../src/core/client";
import { fixtureClient } from "../src/core/fixtureClient";
import { UI_NOTICES } from "../src/lib/notices";
import { useProjects } from "../src/stores/projects";
import pkg from "../package.json";
import { team } from "./replay";

function open(section: Parameters<typeof SettingsModal>[0]["initial"], os = "macos") {
  useProjects.getState().setProjects(team.projects);
  const client = fixtureClient(team, { speed: 0, os });
  render(<SettingsModal client={client} initial={section} onClose={() => {}} />);
  return client;
}

describe("Settings, Agent", () => {
  it("saves auto mode, the turn limit, and the model, and lists Responses-API models as unavailable", async () => {
    const client = open("agent");
    const auto = await screen.findByRole("switch", { name: "Auto mode for new projects" });
    expect(auto).toHaveAttribute("aria-checked", "true");
    fireEvent.click(auto);
    await waitFor(() => expect(auto).toHaveAttribute("aria-checked", "false"));
    const turns = screen.getByLabelText("Subagent turn limit");
    fireEvent.change(turns, { target: { value: "80" } });
    fireEvent.blur(turns);
    await waitFor(() =>
      expect(client.calls).toContainEqual({
        command: "set_agent_settings",
        args: [false, 80, { approvals: true, finished: true, failures: true }],
      }),
    );
    const model = screen.getByLabelText("Model");
    await waitFor(() => expect(within(model).getAllByRole("option").length).toBe(3));
    expect(within(model).getByRole("option", { name: /gpt-5-preview/ })).toBeDisabled();
    fireEvent.change(model, { target: { value: "ti-fast" } });
    await waitFor(() =>
      expect(client.calls).toContainEqual({ command: "set_model", args: ["ti-fast"] }),
    );
    expect(unavailableReason("o3-mini")).not.toBeNull();
    expect(unavailableReason("ti-large")).toBeNull();
  });

  it("shows the Windows command switch on Windows only", async () => {
    open("agent", "macos");
    await screen.findByRole("switch", { name: "Auto mode for new projects" });
    expect(screen.queryByRole("switch", { name: /Allow agent commands/ })).toBeNull();
  });

  it("turns the Windows switch through the core (which confirms natively)", async () => {
    const client = open("agent", "windows");
    const win = await screen.findByRole("switch", { name: /Allow agent commands/ });
    fireEvent.click(win);
    await waitFor(() =>
      expect(client.calls).toContainEqual({ command: "set_windows_commands", args: [false] }),
    );
  });
});

describe("Settings, Skills", () => {
  it("lists skills with sources and notes, imports through the picker, and removes imported ones", async () => {
    const client = open("skills");
    const list = await screen.findByRole("list", { name: "Skills" });
    expect(within(list).getByText(/Names Claude Code-only tools/)).toBeInTheDocument();
    expect(within(list).queryByRole("button", { name: "Remove brainstorm" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Import skill folder/ }));
    expect(
      await screen.findByText(
        (_, el) => el?.tagName === "P" && el.textContent === "Imported release-notes.",
      ),
    ).toBeInTheDocument();
    expect(client.calls?.map((c) => c.command)).toContain("import_skill");
    await screen.findByText("release-notes", { selector: "p" });
    fireEvent.click(screen.getByRole("button", { name: "Remove ship-card" }));
    await waitFor(() => expect(screen.queryByText("ship-card", { selector: "p" })).toBeNull());
  });
});

describe("Settings, MCP servers", () => {
  it("adds a server, and an edit keeps keychain values without seeing them", async () => {
    const client = open("mcp");
    const list = await screen.findByRole("list", { name: "MCP servers" });
    expect(within(list).getByText("In the keychain: GITHUB_TOKEN")).toBeInTheDocument();
    fireEvent.click(within(list).getByRole("button", { name: "Edit github" }));
    const form = screen.getByRole("region", { name: "Edit server" });
    const values = within(form).getAllByLabelText("Variable value") as HTMLInputElement[];
    expect(values.some((v) => v.placeholder.includes("Kept in the keychain"))).toBe(true);
    fireEvent.click(within(form).getByRole("button", { name: "Save changes" }));
    await waitFor(() => expect(client.calls?.map((c) => c.command)).toContain("mcp_add"));
    const add = client.calls?.find((c) => c.command === "mcp_add");
    expect((add?.args[4] as Record<string, string>).GITHUB_TOKEN).toBe(KEEP_SECRET);
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    const fresh = screen.getByRole("region", { name: "Add server" });
    fireEvent.change(within(fresh).getByLabelText("Server name"), { target: { value: "notes" } });
    fireEvent.change(within(fresh).getByLabelText("Command"), { target: { value: "notes-mcp" } });
    fireEvent.click(within(fresh).getByRole("button", { name: "Add server" }));
    await waitFor(() => expect(screen.getByText("notes")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Remove notes" }));
    await waitFor(() => expect(screen.queryByText("notes")).toBeNull());
  });
});

describe("Settings, Network", () => {
  it("lists saved and session hosts and revokes one", async () => {
    const client = open("network");
    const always = await screen.findByRole("list", { name: "Always allowed" });
    expect(within(always).getByText("github.com")).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "This app session" })).toHaveTextContent("pypi.org");
    fireEvent.click(within(always).getByRole("button", { name: "Revoke github.com" }));
    await waitFor(() => expect(screen.queryByText("github.com")).toBeNull());
    expect(client.calls).toContainEqual({
      command: "revoke_egress_grant",
      args: ["proj_acme", "github.com"],
    });
  });
});

describe("Settings, Notifications, Diagnostics, About", () => {
  it("saves each notification switch", async () => {
    const client = open("notifications");
    fireEvent.click(await screen.findByRole("switch", { name: "Turn finished" }));
    await waitFor(() =>
      expect(client.calls).toContainEqual({
        command: "set_agent_settings",
        args: [true, 50, { approvals: true, finished: false, failures: true }],
      }),
    );
  });

  it("exports diagnostics through the save dialog and shows where", async () => {
    const client = open("diagnostics");
    fireEvent.click(screen.getByRole("button", { name: /Export diagnostics/ }));
    expect(await screen.findByText(/texas-inference-diagnostics.zip/)).toBeInTheDocument();
    expect(client.calls).toContainEqual({ command: "export_diagnostics", args: [] });
    expect(screen.getByText(/Never included/)).toBeInTheDocument();
  });

  it("shows the version, the mark, Updates not configured, and collapsible Third-party notices", async () => {
    open("about");
    expect((await screen.findAllByText(/Version 0\.1\.5/)).length).toBeGreaterThan(0);
    expect(document.querySelector("[data-brand=mark]")).not.toBeNull();
    expect(await screen.findByText("Updates not configured")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Check for updates/ }));
    expect(await screen.findByText("Updates not configured")).toBeInTheDocument();
    const notices = screen.getByRole("region", { name: "Third-party notices" });
    expect(within(notices).queryByText(/React Flow by xyflow/)).toBeNull();
    fireEvent.click(within(notices).getByRole("button", { name: /Third-party notices/ }));
    expect(within(notices).getByText(/React Flow by xyflow/)).toBeInTheDocument();
  });

  it("lists every production UI dependency in the notices", () => {
    const names = UI_NOTICES.map((n) => n.name);
    for (const dep of Object.keys(pkg.dependencies)) expect(names).toContain(dep);
  });
});
