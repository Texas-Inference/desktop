import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FirstRun } from "../src/components/FirstRun";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import { resetStores } from "../src/stores/reset";

const EMPTY_TIMELINE: Timeline = {
  description: "local server onboarding test",
  projects: [],
  chats: [],
  activeChatId: "",
  files: {},
  snapshots: {},
  trees: {},
  steps: [],
};

describe("Local / GPU Server (127.0.0.1) onboarding", () => {
  beforeEach(() => {
    resetStores();
  });

  afterEach(() => {
    cleanup();
    resetStores();
  });

  it("connects to a tunneled 127.0.0.1 GPU server with optional Bearer key and unlocks project setup", async () => {
    const client = fixtureClient(EMPTY_TIMELINE, { firstRun: true });
    const onDone = vi.fn();
    render(<FirstRun client={client} onDone={onDone} />);

    fireEvent.click(screen.getByRole("tab", { name: /Connect to Local \/ GPU Server/i }));

    const urlInput = screen.getByLabelText(/Loopback Base URL/i);
    const keyInput = screen.getByLabelText(/Bearer API Key/i);
    fireEvent.change(urlInput, { target: { value: "http://127.0.0.1:8001/v1" } });
    fireEvent.change(keyInput, { target: { value: "glm-api-key" } });

    fireEvent.click(screen.getByRole("button", { name: /Connect and verify/i }));

    await waitFor(() => {
      expect(
        screen.getByText(
          /Connected to http:\/\/127\.0\.0\.1:8001\/v1 \(texas-foundry\/glm-5\.3-uncensored\)/i,
        ),
      ).toBeTruthy();
    });

    // Step 2 (Project) is now unlocked and can complete onboarding into chat.
    const createBtn = screen.getByRole("button", { name: /Create project/i });
    expect((createBtn as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(createBtn);

    await waitFor(() => {
      expect(onDone).toHaveBeenCalledTimes(1);
    });
  });

  it("shows clear errors when the loopback tunnel is closed or a non-loopback host is entered", async () => {
    const client = fixtureClient(EMPTY_TIMELINE, { firstRun: true });
    render(<FirstRun client={client} />);

    fireEvent.click(screen.getByRole("tab", { name: /Connect to Local \/ GPU Server/i }));

    const urlInput = screen.getByLabelText(/Loopback Base URL/i);
    fireEvent.change(urlInput, { target: { value: "http://127.0.0.1:9999/v1" } });
    fireEvent.click(screen.getByRole("button", { name: /Connect and verify/i }));

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "Cannot reach http://127.0.0.1:9999/v1",
      );
    });

    fireEvent.change(urlInput, { target: { value: "https://example.com/v1" } });
    fireEvent.click(screen.getByRole("button", { name: /Connect and verify/i }));

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("127.0.0.1");
    });
  });
});
