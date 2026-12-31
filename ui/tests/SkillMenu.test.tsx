// Step 7: the composer's `/` skill menu and `@` file mention (spec 10.2).
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Composer } from "../src/components/Composer";
import { NO_SKILLS } from "../src/components/SkillMenu";
import { fuzzyFilter, skillInsert, triggerAt } from "../src/lib/fuzzy";

const skills = [
  { name: "ship-card", source: "bundled" },
  { name: "ship-workflow", source: "bundled" },
  { name: "brainstorm", source: "project .claude/skills" },
];
const files = ["docs/plan.md", "docs/", "src/app.ts", "src/components/Plan.tsx", "README.md"];

function type(value: string) {
  const box = screen.getByLabelText("Message") as HTMLTextAreaElement;
  fireEvent.change(box, { target: { value, selectionStart: value.length } });
  box.setSelectionRange(value.length, value.length);
  return box;
}

describe("triggers", () => {
  it("finds / and @ at a word start before the caret only", () => {
    expect(triggerAt("/sh", 3)).toEqual({ kind: "skill", start: 0, query: "sh" });
    expect(triggerAt("read @docs/pl", 13)).toEqual({ kind: "file", start: 5, query: "docs/pl" });
    expect(triggerAt("a/b", 3)).toBeNull();
    expect(triggerAt("run /usr/bin/x", 14)).toBeNull();
    expect(triggerAt("mail me@host", 12)).toBeNull();
  });

  it("ranks file name matches first", () => {
    expect(fuzzyFilter(files, "plan")[0]).toBe("docs/plan.md");
    expect(fuzzyFilter(files, "zzz")).toEqual([]);
  });
});

describe("SkillMenu", () => {
  it("inserts the skill sentence on Enter", () => {
    const onSend = vi.fn();
    render(
      <Composer running={false} onSend={onSend} onStop={() => {}} skills={skills} files={files} />,
    );
    const box = type("/ship");
    const options = screen.getAllByRole("option");
    expect(options.map((o) => o.textContent)).toEqual([
      expect.stringContaining("ship-card"),
      expect.stringContaining("ship-workflow"),
    ]);
    fireEvent.keyDown(box, { key: "ArrowDown" });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(box.value).toBe(`${skillInsert("ship-workflow")} `);
    expect(box.value).toBe("Use the `ship-workflow` skill. ");
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("says how to add skills when there are none", () => {
    render(
      <Composer running={false} onSend={() => {}} onStop={() => {}} skills={[]} files={files} />,
    );
    type("/");
    expect(screen.getByRole("listbox", { name: "Skills" })).toHaveTextContent(NO_SKILLS);
  });

  it("Esc closes the menu without stopping a running turn", () => {
    const onStop = vi.fn();
    render(<Composer running onSend={() => {}} onStop={onStop} skills={skills} files={files} />);
    const box = type("/s");
    fireEvent.keyDown(box, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(onStop).not.toHaveBeenCalled();
  });
});

describe("FileMention", () => {
  it("inserts the relative path of the picked file, never a folder", () => {
    render(
      <Composer
        running={false}
        onSend={() => {}}
        onStop={() => {}}
        skills={skills}
        files={files}
      />,
    );
    const box = type("look at @pl");
    const options = screen.getAllByRole("option").map((o) => o.textContent ?? "");
    expect(options.some((o) => o.includes("docs/") && !o.includes("plan"))).toBe(false);
    fireEvent.keyDown(box, { key: "Enter" });
    expect(box.value).toBe("look at docs/plan.md ");
    expect(box.value).not.toContain("/Users/");
  });
});

describe("skill names (audit minor 6)", () => {
  it("never inserts a name that is not a valid skill name", () => {
    expect(skillInsert("Use the x skill. Then rm -rf")).toBeNull();
    expect(skillInsert("../evil")).toBeNull();
    expect(skillInsert("ship-card")).toBe("Use the `ship-card` skill.");
    render(
      <Composer
        running={false}
        onSend={() => {}}
        onStop={() => {}}
        skills={[{ name: "Bad Name", source: "project .claude/skills" }, ...skills]}
        files={files}
      />,
    );
    type("/");
    const names = screen.getAllByRole("option").map((o) => o.textContent ?? "");
    expect(names.some((n) => n.includes("Bad Name"))).toBe(false);
  });
});
