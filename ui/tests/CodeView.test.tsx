// Step 7: CodeMirror previews and the @codemirror/merge diff (spec 10.2).
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { CodeDiff, CodeView, languageFor } from "../src/components/CodeView";

describe("CodeView", () => {
  it("renders the file read only in CodeMirror", () => {
    render(<CodeView path="src/app.ts" text={"const a = 1;\nexport default a;"} />);
    const region = screen.getByRole("region", { name: "File content" });
    const editor = region.querySelector(".cm-editor");
    expect(editor).not.toBeNull();
    expect(region.querySelector(".cm-content")?.getAttribute("contenteditable")).toBe("false");
    expect(region.textContent).toContain("export default a;");
    expect(region.querySelector(".cm-lineNumbers")).not.toBeNull();
  });

  it("picks a language by extension", () => {
    expect(languageFor("a.tsx")).toHaveLength(1);
    expect(languageFor("a.json")).toHaveLength(1);
    expect(languageFor("notes.txt")).toHaveLength(0);
  });
});

describe("CodeDiff", () => {
  it("shows deleted and inserted lines with @codemirror/merge", () => {
    render(
      <CodeDiff path="docs/plan.md" before={"one\ntwo\nthree\n"} after={"one\n2\nthree\nfour\n"} />,
    );
    const region = screen.getByRole("region", { name: "Diff" });
    const deleted = region.querySelector(".cm-deletedChunk");
    expect(deleted).not.toBeNull();
    expect(deleted?.textContent).toContain("two");
    expect(region.querySelectorAll(".cm-changedLine, .cm-insertedLine").length).toBeGreaterThan(0);
    expect(region.textContent).toContain("four");
  });

  it("says there are no changes for identical text", () => {
    render(<CodeDiff path="a.md" before="same" after="same" />);
    expect(screen.getByText("No changes.")).toBeInTheDocument();
  });
});
