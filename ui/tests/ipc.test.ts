import { describe, expect, it, vi } from "vitest";

const invoke = vi.fn(() => Promise.resolve());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const { smokeReady } = await import("../src/core/ipc");

describe("ipc", () => {
  it("smokeReady invokes smoke_ready with the regions", async () => {
    await smokeReady(["sidebar", "chat", "rightPanel"]);
    expect(invoke).toHaveBeenCalledWith("smoke_ready", {
      regions: ["sidebar", "chat", "rightPanel"],
    });
  });
});
