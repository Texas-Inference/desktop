import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { AppShell } from "../src/components/AppShell";
import { Main } from "../src/screens/Main";

function regionNames(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll<HTMLElement>("[data-region]")).map(
    (el) => el.dataset.region ?? "",
  );
}

describe("AppShell", () => {
  it("renders the sidebar, chat, and right panel regions in order", () => {
    const { container } = render(<Main />);
    expect(regionNames(container)).toEqual(["sidebar", "chat", "rightPanel"]);
  });

  it("uses the right elements and placeholder text", () => {
    const { container } = render(<Main />);
    expect(container.querySelector('aside[data-region="sidebar"]')).toHaveTextContent("Projects");
    expect(container.querySelector('main[data-region="chat"]')).toHaveTextContent(
      "No chat selected",
    );
    expect(container.querySelector('aside[data-region="rightPanel"]')).toHaveTextContent("Files");
  });

  it("gives the sidebar 240 px and the right panel 360 px by default", () => {
    const { container } = render(<Main />);
    expect(container.querySelector<HTMLElement>('[data-region="sidebar"]')?.style.width).toBe(
      "240px",
    );
    expect(container.querySelector<HTMLElement>('[data-region="rightPanel"]')?.style.width).toBe(
      "360px",
    );
  });

  it("resizes the right panel by dragging the handle, clamped to 360 to 720 px", () => {
    const { container } = render(
      <AppShell sidebar={<p>s</p>} chat={<p>c</p>} rightPanel={<p>r</p>} />,
    );
    const panel = container.querySelector<HTMLElement>('[data-region="rightPanel"]');
    const handle = screen.getByRole("separator", { name: "Resize right panel" });

    // Dragging left widens the right panel.
    fireEvent.pointerDown(handle, { clientX: 1000, pointerId: 1 });
    fireEvent.pointerMove(window, { clientX: 900, pointerId: 1 });
    expect(panel?.style.width).toBe("460px");

    fireEvent.pointerMove(window, { clientX: 0, pointerId: 1 });
    expect(panel?.style.width).toBe("720px");

    fireEvent.pointerMove(window, { clientX: 2000, pointerId: 1 });
    expect(panel?.style.width).toBe("360px");

    fireEvent.pointerUp(window, { pointerId: 1 });
    fireEvent.pointerMove(window, { clientX: 500, pointerId: 1 });
    expect(panel?.style.width).toBe("360px");
  });

  it("renders no right panel and no resize handle when the panel is closed", () => {
    const { container } = render(<AppShell sidebar={<p>s</p>} chat={<p>c</p>} />);
    expect(regionNames(container)).toEqual(["sidebar", "chat"]);
    expect(screen.queryByRole("separator")).toBeNull();
  });

  it("resizes the right panel with the arrow keys, clamped", () => {
    const { container } = render(<Main />);
    const panel = container.querySelector<HTMLElement>('[data-region="rightPanel"]');
    const handle = screen.getByRole("separator", { name: "Resize right panel" });
    expect(handle).toHaveAttribute("aria-valuemin", "360");
    expect(handle).toHaveAttribute("aria-valuemax", "720");
    fireEvent.keyDown(handle, { key: "ArrowRight" });
    expect(panel?.style.width).toBe("360px");
    fireEvent.keyDown(handle, { key: "ArrowLeft" });
    expect(panel?.style.width).toBe("376px");
  });
});
