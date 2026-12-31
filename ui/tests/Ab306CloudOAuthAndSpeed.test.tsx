import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AssistantMessage, formatAssistantSpeedMeta } from "../src/components/AssistantMessage";
import { FirstRun } from "../src/components/FirstRun";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import { advanceClock } from "../src/stores/clock";
import { useEvents } from "../src/stores/events";
import { resetStores } from "../src/stores/reset";

const EMPTY_TIMELINE: Timeline = {
  description: "ab306 test",
  projects: [],
  chats: [],
  activeChatId: "",
  files: {},
  snapshots: {},
  trees: {},
  steps: [],
};

describe("AB-306: Cloud OAuth onboarding and Thought/Speed readout", () => {
  beforeEach(() => {
    resetStores();
  });

  afterEach(() => {
    cleanup();
    resetStores();
  });

  it("completes 1-click Sign in with Texas Inference on FirstRun and unlocks Step 2", async () => {
    const client = fixtureClient(EMPTY_TIMELINE, { firstRun: true });
    const onDone = vi.fn();
    render(<FirstRun client={client} onDone={onDone} />);

    fireEvent.click(screen.getByRole("button", { name: /Sign in with Texas Inference/i }));

    await waitFor(() => {
      expect(screen.getByText(/Key validated and saved in the keychain/i)).toBeTruthy();
    });

    const createBtn = screen.getByRole("button", { name: /Create project/i });
    expect((createBtn as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(createBtn);

    await waitFor(() => {
      expect(onDone).toHaveBeenCalledTimes(1);
    });
  });

  it("exposes copyable authorize URL fallback and cancel when browser open fails", async () => {
    const base = fixtureClient(EMPTY_TIMELINE, { firstRun: true });
    const deferred: { resolve?: () => void } = {};
    const cancelSpy = vi.fn().mockResolvedValue(undefined);
    const client = {
      ...base,
      oauthStart: vi.fn().mockResolvedValue({
        sessionId: "sid-headless",
        authorizeUrl: "https://console.texasinference.ai/oauth/authorize?client_id=ti-desktop",
        browserOpened: false,
        expiresAtMs: Date.now() + 300_000,
      }),
      oauthComplete: vi.fn(
        () =>
          new Promise<{ signedIn: boolean }>((resolve) => {
            deferred.resolve = () => resolve({ signedIn: true });
          }),
      ),
      oauthCancel: cancelSpy,
    };

    render(<FirstRun client={client} />);
    fireEvent.click(screen.getByRole("button", { name: /Sign in with Texas Inference/i }));

    await waitFor(() => {
      expect(screen.getByTestId("oauth-authorize-url").textContent).toContain(
        "https://console.texasinference.ai/oauth/authorize",
      );
    });
    expect(screen.getByText(/Could not open your browser automatically/i)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /^Cancel$/i }));
    expect(cancelSpy).toHaveBeenCalledWith("sid-headless");
    deferred.resolve?.();
  });

  it("cancels pending OAuth session on mode switch, unmount, and SettingsModal close", async () => {
    const base = fixtureClient(EMPTY_TIMELINE, { firstRun: true });
    const cancelSpy = vi.fn().mockResolvedValue(undefined);
    const makeClient = (sid: string) => ({
      ...base,
      oauthStart: vi.fn().mockResolvedValue({
        sessionId: sid,
        authorizeUrl: "https://console.texasinference.ai/oauth/authorize?client_id=ti-desktop",
        browserOpened: true,
        expiresAtMs: Date.now() + 300_000,
      }),
      oauthComplete: vi.fn(() => new Promise<{ signedIn: boolean }>(() => {})),
      oauthCancel: cancelSpy,
    });

    // 1. Switching FirstRun mode to Local cancels pending OAuth session.
    const c1 = makeClient("sid-mode-switch");
    const r1 = render(<FirstRun client={c1} />);
    fireEvent.click(screen.getByRole("button", { name: /Sign in with Texas Inference/i }));
    await waitFor(() => {
      expect(screen.getByTestId("oauth-authorize-url")).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("tab", { name: /Connect to Local/i }));
    expect(cancelSpy).toHaveBeenCalledWith("sid-mode-switch");
    r1.unmount();

    // 2. Unmounting FirstRun cancels pending OAuth session.
    const c2 = makeClient("sid-unmount");
    const r2 = render(<FirstRun client={c2} />);
    fireEvent.click(screen.getByRole("button", { name: /Sign in with Texas Inference/i }));
    await waitFor(() => {
      expect(screen.getByTestId("oauth-authorize-url")).toBeTruthy();
    });
    r2.unmount();
    expect(cancelSpy).toHaveBeenCalledWith("sid-unmount");

    // 3. Closing SettingsModal (unmounting AccountSection) cancels pending OAuth session.
    const c3 = makeClient("sid-settings-close");
    const r3 = render(<SettingsModal client={c3} initial="account" onClose={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: /Sign in with Texas Inference/i }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Waiting for browser sign-in/i })).toBeTruthy();
    });
    r3.unmount();
    expect(cancelSpy).toHaveBeenCalledWith("sid-settings-close");
  });

  it("tracks thoughtDurationMs and tokensPerSec across streaming and renders compact speed pills", () => {
    const events = useEvents.getState();
    events.appendText("c1", "thought", "t1", "Analyzing the OAuth loopback flow...");
    advanceClock(2400);
    // 472 chars -> ~118 tokens over 1000ms -> 118 t/s
    const body = "a".repeat(472);
    events.appendText("c1", "assistant", "m1", body.slice(0, 200));
    advanceClock(1000);
    events.finishAssistant("c1", "m1", body);

    const log = useEvents.getState().logs.c1;
    const assistant = log?.items.find((i) => i.kind === "assistant" && i.id === "m1");
    expect(assistant?.kind).toBe("assistant");
    if (assistant?.kind === "assistant") {
      expect(assistant.thoughtDurationMs).toBeGreaterThanOrEqual(2400);
      expect(assistant.thoughtDurationMs).toBeLessThan(2600);
      expect(assistant.tokensPerSec).toBeGreaterThanOrEqual(100);
      expect(assistant.tokensPerSec).toBeLessThanOrEqual(125);
    }

    // Format helper edge cases:
    expect(formatAssistantSpeedMeta(2400, 118)).toBe("Thought for 2.4s · 118 t/s");
    expect(formatAssistantSpeedMeta(undefined, 118)).toBe("118 t/s");
    expect(formatAssistantSpeedMeta(2400, undefined)).toBe("Thought for 2.4s");
    expect(formatAssistantSpeedMeta(undefined, undefined)).toBeNull();
    expect(formatAssistantSpeedMeta(Number.NaN, Number.POSITIVE_INFINITY)).toBeNull();

    // Rendered pill hidden while streaming, visible when completed:
    const { rerender } = render(
      <AssistantMessage
        text="Hello"
        streaming={true}
        thoughtDurationMs={2400}
        tokensPerSec={118}
      />,
    );
    expect(screen.queryByTestId("assistant-speed-meta")).toBeNull();

    rerender(
      <AssistantMessage
        text="Hello"
        streaming={false}
        thoughtDurationMs={2400}
        tokensPerSec={118}
      />,
    );
    expect(screen.getByTestId("assistant-speed-meta").textContent).toBe(
      "Thought for 2.4s · 118 t/s",
    );
  });
});
