// Step 7: banners from real events, and the spend pause card.
import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Banners, useOfflineBanner } from "../src/components/Banners";
import { INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import { applyEvent } from "../src/core/dispatch";
import { useApprovals } from "../src/stores/approvals";

function renderBanners() {
  const onAction = vi.fn();
  const onSpendPause = vi.fn();
  function Host() {
    useOfflineBanner();
    return <Banners onAction={onAction} onSpendPause={onSpendPause} />;
  }
  render(<Host />);
  return { onAction, onSpendPause };
}

const error = (code: string) =>
  act(() => applyEvent({ type: "error", code, message: `core says ${code}` }));

describe("banners", () => {
  it("shows rate limiting and clears it after a turn that worked", () => {
    renderBanners();
    error("rate_limited");
    expect(document.querySelector('[data-banner="rate_limited"]')).toHaveTextContent(
      "Requests are being limited",
    );
    error("rate_limited");
    expect(screen.getByText("(2 times)")).toBeInTheDocument();
    act(() => applyEvent({ type: "turn_ended", chatId: "c", stopReason: "end_turn" }));
    expect(document.querySelector('[data-banner="rate_limited"]')).toBeNull();
  });

  it("sends a rejected key to Settings and an exceeded context to Compact", () => {
    const { onAction } = renderBanners();
    error("api_key_rejected");
    error("context_exceeded");
    fireEvent.click(screen.getByRole("button", { name: "Open Settings" }));
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));
    expect(onAction.mock.calls.map((c) => c[0])).toEqual(["settings", "compact"]);
    // A rejected key cannot be dismissed, the context banner can.
    const key = document.querySelector('[data-banner="api_key_rejected"]') as HTMLElement;
    expect(key.querySelector('[aria-label="Dismiss"]')).toBeNull();
  });

  it("follows harness status: restarting, failed, then ready", () => {
    const { onAction } = renderBanners();
    act(() => applyEvent({ type: "harness_status", state: "restarting", detail: "" }));
    expect(screen.getByText("The agent is restarting")).toBeInTheDocument();
    act(() => applyEvent({ type: "harness_status", state: "failed", detail: "crashed" }));
    expect(screen.queryByText("The agent is restarting")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Export diagnostics" }));
    expect(onAction).toHaveBeenCalledWith("diagnostics");
    act(() => applyEvent({ type: "harness_status", state: "ready", detail: "" }));
    expect(screen.queryByText("The agent stopped")).toBeNull();
  });

  it("shows tampered app data and integrity errors", () => {
    renderBanners();
    error("integrity_rollback");
    expect(document.querySelector('[data-banner="app_data_tampered"]')).not.toBeNull();
  });

  it("shows offline while the browser is offline", () => {
    renderBanners();
    expect(document.querySelector('[data-banner="offline"]')).toBeNull();
    const online = vi.spyOn(navigator, "onLine", "get").mockReturnValue(false);
    act(() => void window.dispatchEvent(new Event("offline")));
    expect(document.querySelector('[data-banner="offline"]')).toHaveTextContent("offline");
    online.mockReturnValue(true);
    act(() => void window.dispatchEvent(new Event("online")));
    expect(document.querySelector('[data-banner="offline"]')).toBeNull();
    online.mockRestore();
  });

  it("holds every chat on the real SpendPause card, with the input lock", () => {
    vi.useFakeTimers();
    const { onSpendPause } = renderBanners();
    act(() => applyEvent({ type: "spend_pause", requests: 150, window: 600 }));
    const card = screen.getByRole("region", { name: "Spend pause" });
    expect(card).toHaveTextContent("150 model requests in 10 minutes");
    fireEvent.click(screen.getByRole("button", { name: "Stop all chats" }));
    expect(onSpendPause).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(INPUT_LOCK_MS));
    fireEvent.click(screen.getByRole("button", { name: "Stop all chats" }));
    expect(onSpendPause).toHaveBeenCalledWith(false);
    expect(useApprovals.getState().spendPause).toBeNull();
    vi.useRealTimers();
  });
});
