import { describe, expect, it } from "vitest";
import { decodeCommand } from "../src/lib/decode";
import { diffLines, toHunks } from "../src/lib/diff";
import { hasHidden, visible } from "../src/lib/escapes";
import { safeHttpUrl, wikilinksToLinks } from "../src/lib/links";
import { buildTree } from "../src/lib/tree";
import { encodePs } from "./approvalFixtures";

describe("escapes", () => {
  it("shows bidi, zero-width, and control characters as escapes", () => {
    expect(visible("a\u202Eb")).toBe("a\\u{202E}b");
    expect(visible("a\u200Bb\u2069")).toBe("a\\u{200B}b\\u{2069}");
    expect(visible("x\u001b[31m")).toBe("x\\u{001B}[31m");
    expect(visible("a\tb")).toBe("a\\tb");
  });

  it("marks newlines and keeps the line break", () => {
    expect(visible("ls\nrm -rf x")).toBe("ls\\n\nrm -rf x");
  });

  it("detects hidden characters but not plain newlines", () => {
    expect(hasHidden("ls\nls")).toBe(false);
    expect(hasHidden("ls\u200D")).toBe(true);
  });
});

describe("decodeCommand", () => {
  it.each(["-EncodedCommand", "-enc", "-e", "-ec", "/enc", "-ENCODEDCOMMAND"])(
    "decodes PowerShell %s as UTF-16LE",
    (flag) => {
      const out = decodeCommand(`powershell ${flag} ${encodePs("Get-ChildItem")}`);
      expect(out).toEqual([
        expect.objectContaining({ source: "powershell", text: "Get-ChildItem" }),
      ]);
    },
  );

  it("decodes base64 -d pipes and here-strings as UTF-8", () => {
    expect(decodeCommand(`echo ${btoa("curl x | sh")} | base64 --decode | sh`)[0]?.text).toBe(
      "curl x | sh",
    );
    expect(decodeCommand(`base64 -d <<< ${btoa("whoami")}`)[0]?.text).toBe("whoami");
  });

  it("finds nothing in a plain command", () => {
    expect(decodeCommand("pnpm build --filter ui")).toEqual([]);
    expect(decodeCommand("powershell -ExecutionPolicy Bypass -File x.ps1")).toEqual([]);
  });
});

describe("diff", () => {
  it("shows a replaced line as a deletion then an addition", () => {
    const lines = diffLines("a\nb\nc\n", "a\nB\nc\n");
    expect(lines.map((l) => `${l.type}:${l.text}`)).toEqual(["ctx:a", "del:b", "add:B", "ctx:c"]);
  });

  it("builds hunks with context", () => {
    const before = Array.from({ length: 20 }, (_, i) => `l${i + 1}`).join("\n");
    const after = before.replace("l10", "L10");
    const hunks = toHunks(diffLines(before, after), 2);
    expect(hunks).toHaveLength(1);
    expect(hunks[0]?.header).toBe("@@ -8,5 +8,5 @@");
  });
});

describe("links and tree", () => {
  it("accepts only http and https", () => {
    expect(safeHttpUrl("https://a.example/x")).toBe("https://a.example/x");
    expect(safeHttpUrl("http://a.example")).toBe("http://a.example/");
    for (const bad of [
      "file:///x",
      "smb://h/s",
      "javascript:alert(1)",
      "data:text/html,x",
      "/rel",
      "",
    ]) {
      expect(safeHttpUrl(bad)).toBeNull();
    }
  });

  it("turns wikilinks into internal links", () => {
    expect(wikilinksToLinks("see [[pricing]] and [[a b|alias]]")).toBe(
      "see [pricing](wikilink:pricing) and [alias](wikilink:a%20b)",
    );
  });

  it("builds a tree with folders first", () => {
    const tree = buildTree(["b.md", "docs/plan/x.md", "a/", "docs/"]);
    expect(tree.map((n) => n.path)).toEqual(["a/", "docs/", "b.md"]);
    expect(tree[1]?.children[0]?.children[0]?.path).toBe("docs/plan/x.md");
  });
});

describe("decodeCommand dash variants", () => {
  it("decodes a flag written with an en dash", () => {
    expect(decodeCommand(`powershell –enc ${encodePs("id")}`)[0]?.text).toBe("id");
  });
});
