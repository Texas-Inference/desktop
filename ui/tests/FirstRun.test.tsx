// Step 7: the real first run (spec 10.1) through the core client.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { FirstRun, PRIVACY_TEXT, keyErrorText } from "../src/components/FirstRun";
import { CoreError } from "../src/core/client";
import { fixtureClient } from "../src/core/fixtureClient";
import { Root } from "../src/screens/Root";
import { team } from "./replay";

function client() {
  return fixtureClient(team, { firstRun: true, speed: 0 });
}

describe("first run", () => {
  it("shows the privacy line and keeps the project step closed until the key is saved", async () => {
    const c = client();
    render(<FirstRun client={c} />);
    expect(screen.getByText(PRIVACY_TEXT)).toBeInTheDocument();
    const project = screen.getByRole("listitem", { name: "Project" });
    expect(within(project).getByRole("button", { name: "Create project" })).toBeDisabled();
    expect(within(project).getByRole("button", { name: /Open a folder/ })).toBeDisabled();
  });

  it("shows a rejected key, then validates a good one through the core", async () => {
    const c = client();
    render(<FirstRun client={c} />);
    const input = screen.getByLabelText("Paste your Texas Inference API key");
    fireEvent.change(input, { target: { value: "bad-key" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The API rejected this key");
    fireEvent.change(input, { target: { value: "tik_live_good" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and save" }));
    expect(await screen.findByText(/Key validated and saved/)).toBeInTheDocument();
    expect(c.calls?.filter((x) => x.command === "set_api_key")).toHaveLength(2);
  });

  it("creates the first project in the picked folder, only after the key", async () => {
    const c = client();
    const done = vi.fn();
    render(<FirstRun client={c} onDone={done} />);
    await waitFor(() =>
      expect(screen.getByTestId("project-location")).toHaveTextContent(
        "/Users/demo/Documents/Texas Inference",
      ),
    );
    fireEvent.change(screen.getByLabelText("Paste your Texas Inference API key"), {
      target: { value: "tik_live_good" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Validate and save" }));
    await screen.findByText(/Key validated and saved/);
    fireEvent.click(screen.getByRole("button", { name: "Choose" }));
    await waitFor(() =>
      expect(screen.getByTestId("project-location")).toHaveTextContent("/Users/demo/Projects"),
    );
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "acme" } });
    fireEvent.click(screen.getByRole("button", { name: "Create project" }));
    await waitFor(() => expect(done).toHaveBeenCalled());
    const order = (c.calls ?? []).map((x) => x.command);
    expect(order.indexOf("set_api_key")).toBeLessThan(order.indexOf("create_project"));
    expect(c.calls).toContainEqual({
      command: "create_project",
      args: ["/Users/demo/Projects", "acme"],
    });
    expect(done.mock.calls[0]?.[0]).toMatchObject({ name: "acme" });
  });

  it("opens an existing folder through the picker", async () => {
    const c = client();
    const done = vi.fn();
    render(<FirstRun client={c} onDone={done} />);
    fireEvent.change(screen.getByLabelText("Paste your Texas Inference API key"), {
      target: { value: "tik_live_good" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Validate and save" }));
    await screen.findByText(/Key validated and saved/);
    fireEvent.click(screen.getByRole("button", { name: /Open a folder/ }));
    await waitFor(() => expect(done).toHaveBeenCalled());
    expect(c.calls).toContainEqual({ command: "open_project", args: ["/Users/demo/Projects"] });
  });

  it("maps the core's key errors to spec 10.1's texts", () => {
    expect(keyErrorText(new CoreError("api_key", "upstream answered 401"))).toMatch(/rejected/);
    expect(keyErrorText(new CoreError("api_key", "could not reach the upstream"))).toMatch(
      /Cannot reach/,
    );
    expect(keyErrorText(new CoreError("keychain", "access denied"))).toMatch(/denied/);
    expect(keyErrorText(new CoreError("keychain", "keychain unavailable"))).toMatch(
      /not available/,
    );
  });

  it("is what the app shows until there is a key and a project", async () => {
    render(<Root client={client()} />);
    expect(await screen.findByText("Welcome to Texas Inference")).toBeInTheDocument();
  });
});
