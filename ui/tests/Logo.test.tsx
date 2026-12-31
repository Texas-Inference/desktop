// Founder, 28 Nov: "the TI logo is wrong. why the star and not the TI?"
import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FirstRun } from "../src/components/FirstRun";
import { Sidebar } from "../src/components/Sidebar";

const STAR = [/mark-star/, /lone-star/i, /clip-path:\s*polygon\(\s*50% 0%/];

const source = import.meta.glob("../src/**/*.{ts,tsx,css}", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;
const html = import.meta.glob("../index.html", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;
// The built bundle, when `pnpm --filter ui build` has run.
const bundle = import.meta.glob("../dist/**/*.{js,css,html}", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

function starsIn(files: Record<string, string>): string[] {
  return Object.entries(files)
    .filter(([, text]) => STAR.some((re) => re.test(text)))
    .map(([name]) => name);
}

describe("the TI logo", () => {
  it("has no star left in the source", () => {
    expect(Object.keys(source).length).toBeGreaterThan(40);
    expect(starsIn(source)).toEqual([]);
    expect(starsIn(html)).toEqual([]);
  });

  it("has no star in the built bundle, when one exists", () => {
    expect(starsIn(bundle)).toEqual([]);
  });

  it("uses the locked brand files: the glyph in the sidebar, the square mark on first run", () => {
    const { container, unmount } = render(
      <Sidebar onSelectChat={() => {}} onOpenDesk={() => {}} deskActive={false} />,
    );
    const glyphs = [...container.querySelectorAll("[data-brand=glyph] img")].map((i) =>
      i.getAttribute("src"),
    );
    expect(glyphs.some((s) => s?.includes("ti-glyph-ink"))).toBe(true);
    expect(glyphs.some((s) => s?.includes("ti-glyph-light"))).toBe(true);
    unmount();
    const first = render(<FirstRun client={null} />);
    const marks = [...first.container.querySelectorAll("[data-brand=mark] img")].map((i) =>
      i.getAttribute("src"),
    );
    expect(marks.some((s) => s?.includes("ti-mark.svg") || s?.includes("ti-mark-"))).toBe(true);
    expect(marks.some((s) => s?.includes("ti-mark-reversed"))).toBe(true);
  });

  it("sets the favicon to the square mark", () => {
    expect(Object.values(html)[0]).toMatch(/<link rel="icon"[^>]*ti-mark\.svg/);
  });
});
