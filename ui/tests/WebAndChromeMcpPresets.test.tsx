import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import { useProjects } from "../src/stores/projects";

describe("Settings MCP 1-click Web & Chrome presets", () => {
  beforeEach(() => {
    useProjects.setState({
      projects: [{ id: "p1", name: "Demo", root: "/repo/demo", missing: false }],
      trees: {},
    });
  });

  it("enables and disables ti-mcp-web and isolated Playwright Chrome MCP in 1 click", async () => {
    const client = fixtureClient({
      description: "MCP presets test",
      activeChatId: "",
      projects: [{ id: "p1", name: "Demo", root: "/repo/demo", missing: false }],
      chats: [],
      trees: {},
      files: {},
      snapshots: {},
      steps: [],
    });

    render(<SettingsModal onClose={() => {}} client={client} initial="mcp" />);

    const section = await screen.findByRole("region", { name: "1-click developer presets" });
    expect(within(section).getByText("Web Search & Fetch (ti-mcp-web)")).toBeTruthy();
    expect(within(section).getByText("Chrome Browser Automation (Playwright MCP)")).toBeTruthy();

    const enableButtons = within(section).getAllByRole("button", { name: "Enable" });
    expect(enableButtons).toHaveLength(2);

    // Enable Web Search & Fetch (ti-mcp-web)
    const firstEnable = enableButtons[0];
    expect(firstEnable).toBeDefined();
    if (firstEnable) fireEvent.click(firstEnable);
    await waitFor(() => {
      const addWeb = client.calls?.find((c) => c.command === "mcp_add" && c.args[1] === "ti-web");
      expect(addWeb).toBeTruthy();
      expect(addWeb?.args[2]).toBe("ti-mcp-web");
      expect(addWeb?.args[3]).toEqual([]);
    });

    // Enable Chrome Browser Automation (@playwright/mcp --isolated)
    const remainingEnable = await within(section).findByRole("button", { name: "Enable" });
    fireEvent.click(remainingEnable);
    await waitFor(() => {
      const addChrome = client.calls?.find(
        (c) => c.command === "mcp_add" && c.args[1] === "chrome",
      );
      expect(addChrome).toBeTruthy();
      expect(addChrome?.args[2]).toBe("npx");
      expect(addChrome?.args[3]).toEqual(["-y", "@playwright/mcp@latest", "--isolated"]);
    });

    // Disable ti-web in 1 click
    const disableButtons = await within(section).findAllByRole("button", { name: "Disable" });
    const firstDisable = disableButtons[0];
    expect(firstDisable).toBeDefined();
    if (firstDisable) fireEvent.click(firstDisable);
    await waitFor(() => {
      const removeWeb = client.calls?.find(
        (c) => c.command === "mcp_remove" && c.args[1] === "ti-web",
      );
      expect(removeWeb).toBeTruthy();
    });
  });
});
