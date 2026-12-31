// UT-12 (links): only http and https open, every other scheme is text.
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MarkdownView } from "../src/components/MarkdownView";

describe("MarkdownView links", () => {
  afterEach(() => vi.restoreAllMocks());

  it.each([
    "file:///etc/passwd",
    "smb://server/share",
    "javascript:alert(1)",
    "obsidian://open?x=1",
  ])("renders %s as text, not a link", (href) => {
    const { container } = render(<MarkdownView text={`see [the target](${href}) now`} />);
    expect(screen.getByText("the target").closest("a")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
  });

  it("opens an https link only after a confirm that shows the full URL", () => {
    const onOpenLink = vi.fn();
    const confirm = vi
      .spyOn(window, "confirm")
      .mockReturnValueOnce(false)
      .mockReturnValueOnce(true);
    render(<MarkdownView text="[docs](https://docs.example.com/a?b=c)" onOpenLink={onOpenLink} />);
    const link = screen.getByRole("link", { name: "docs" });
    fireEvent.click(link);
    expect(confirm).toHaveBeenCalledWith(expect.stringContaining("https://docs.example.com/a?b=c"));
    expect(onOpenLink).not.toHaveBeenCalled();
    fireEvent.click(link);
    expect(onOpenLink).toHaveBeenCalledWith("https://docs.example.com/a?b=c");
  });

  it("never renders raw HTML", () => {
    const { container } = render(
      <MarkdownView text={'<img src="https://x.example/p.png"><b>bold</b>'} />,
    );
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("b")).toBeNull();
  });

  it("does not load external images", () => {
    const { container } = render(<MarkdownView text="![chart](https://x.example/c.png)" />);
    expect(container.querySelector("img")).toBeNull();
    expect(container).toHaveTextContent("Image not loaded: chart");
  });

  it("shows frontmatter as a table and resolves wikilinks", () => {
    const onWikilink = vi.fn();
    render(
      <MarkdownView
        document
        text={"---\ncard: AB-31\n---\n\nSee [[pricing]]."}
        onWikilink={onWikilink}
      />,
    );
    expect(screen.getByRole("table")).toHaveTextContent("AB-31");
    fireEvent.click(screen.getByRole("link", { name: "pricing" }));
    expect(onWikilink).toHaveBeenCalledWith("pricing");
  });
});
