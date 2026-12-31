import { render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const smokeReady = vi.fn<(regions: string[]) => Promise<void>>(() => Promise.resolve());
vi.mock("../src/core/ipc", () => ({ smokeReady }));

const { Main } = await import("../src/screens/Main");

describe("smoke hook", () => {
  beforeEach(() => {
    smokeReady.mockClear();
  });

  afterEach(() => {
    delete window.__TI_SMOKE__;
  });

  it("calls smokeReady with exactly the rendered regions when the flag is set", () => {
    window.__TI_SMOKE__ = true;
    render(<Main />);
    expect(smokeReady).toHaveBeenCalledTimes(1);
    expect(smokeReady).toHaveBeenCalledWith(["sidebar", "chat", "rightPanel"]);
  });

  it("never calls smokeReady when the flag is not set", () => {
    render(<Main />);
    expect(smokeReady).not.toHaveBeenCalled();
  });

  it("never calls smokeReady when the flag is set to something other than true", () => {
    (window as unknown as Record<string, unknown>).__TI_SMOKE__ = "true";
    render(<Main />);
    expect(smokeReady).not.toHaveBeenCalled();
  });
});
