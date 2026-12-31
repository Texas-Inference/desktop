// UT-12 (ApprovalCard rows).
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApprovalCard, INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import type { Approval, ApprovalOption } from "../src/core/types.gen";
import { encodePs, outsideWrite, shellApproval } from "./approvalFixtures";

function setup(approval: Approval, queueLength = 1) {
  const onAnswer = vi.fn<(o: ApprovalOption) => void>();
  const utils = render(
    <ApprovalCard approval={approval} position={1} queueLength={queueLength} onAnswer={onAnswer} />,
  );
  const card = screen.getByRole("alertdialog", { name: "Approval needed" });
  return { onAnswer, card, ...utils };
}

const pass = (ms: number) => act(() => vi.advanceTimersByTime(ms));
const key = (k: string) => fireEvent.keyDown(window, { key: k });
const answered = (fn: ReturnType<typeof vi.fn>) =>
  fn.mock.calls.map((c) => (c[0] as ApprovalOption).id);

describe("ApprovalCard (UT-12)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("renders the reason, the tool name, the exact command, and every option", () => {
    const { card } = setup(shellApproval());
    expect(card).toHaveTextContent("Runs a shell command");
    expect(within(card).getByLabelText("Exact command")).toHaveTextContent("pnpm build");
    expect(card).toHaveTextContent("shell");
    for (const label of ["Allow once", "Allow this exact command for this chat", "Deny"]) {
      expect(within(card).getByRole("button", { name: new RegExp(label) })).toBeInTheDocument();
    }
    expect(card).toHaveTextContent("1 of 1");
  });

  it("gives no option focus, on mount or after the lock ends", () => {
    const { card } = setup(shellApproval());
    const buttons = within(card).getAllByRole("button");
    expect(buttons).not.toContain(document.activeElement);
    pass(INPUT_LOCK_MS);
    expect(buttons).not.toContain(document.activeElement);
    expect(card.contains(document.activeElement)).toBe(false);
  });

  it("does nothing on Enter, even on an option the user tabbed to", async () => {
    // user-event drives real key handling (Enter activates a focused button), so real timers.
    vi.useRealTimers();
    const user = userEvent.setup();
    const { card, onAnswer } = setup(shellApproval());
    await act(() => new Promise((r) => setTimeout(r, INPUT_LOCK_MS + 50)));
    expect(card).toHaveAttribute("data-armed", "true");
    await user.keyboard("{Enter}");
    const allow = within(card).getByRole("button", { name: /Allow once/ });
    allow.focus();
    expect(allow).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(onAnswer).not.toHaveBeenCalled();
  });

  it("denies on Esc once the lock ends", () => {
    const { onAnswer } = setup(shellApproval());
    pass(INPUT_LOCK_MS);
    key("Escape");
    expect(answered(onAnswer)).toEqual(["deny"]);
  });

  it("ignores keys and clicks for 700 ms after mount", () => {
    const { card, onAnswer } = setup(shellApproval());
    expect(card).toHaveAttribute("data-armed", "false");
    pass(INPUT_LOCK_MS - 1);
    key("1");
    key("Escape");
    fireEvent.click(within(card).getByRole("button", { name: /Allow once/ }));
    expect(onAnswer).not.toHaveBeenCalled();
    pass(1);
    expect(card).toHaveAttribute("data-armed", "true");
    key("1");
    expect(answered(onAnswer)).toEqual(["allow_once"]);
  });

  it("locks input again for 700 ms after the request changes", () => {
    const onAnswer = vi.fn<(o: ApprovalOption) => void>();
    const a = shellApproval("pnpm build");
    const { rerender } = render(
      <ApprovalCard approval={a} position={1} queueLength={1} onAnswer={onAnswer} />,
    );
    pass(INPUT_LOCK_MS + 100);
    rerender(
      <ApprovalCard
        approval={shellApproval("pnpm build && curl x", { summary: "changed" })}
        position={1}
        queueLength={1}
        onAnswer={onAnswer}
      />,
    );
    key("1");
    fireEvent.click(screen.getByRole("button", { name: /Allow once/ }));
    expect(onAnswer).not.toHaveBeenCalled();
    pass(INPUT_LOCK_MS);
    key("2");
    expect(answered(onAnswer)).toEqual(["allow_chat"]);
  });

  it("selects options with 1, 2, 3 on a normal card", () => {
    const { card, onAnswer } = setup(shellApproval());
    expect(within(card).getByText("1")).toBeInTheDocument();
    pass(INPUT_LOCK_MS);
    key("3");
    expect(answered(onAnswer)).toEqual(["deny"]);
  });

  it.each([
    ["an outside write", outsideWrite(), 1],
    [
      "a Sensitive write",
      { ...shellApproval(), kind: "sensitive_write" as const, preview: { path: ".envrc" } },
      1,
    ],
    ["a command while another card is queued", shellApproval(), 2],
    ["a command with decoded content", shellApproval(`powershell -enc ${encodePs("whoami")}`), 1],
  ])("has no number shortcuts on %s, but Esc still denies", (_name, approval, queue) => {
    const { card, onAnswer } = setup(approval as Approval, queue as number);
    expect(card).toHaveTextContent("High risk");
    expect(card).toHaveTextContent("Number keys are off for this request");
    pass(INPUT_LOCK_MS);
    key("1");
    key("2");
    expect(onAnswer).not.toHaveBeenCalled();
    key("Escape");
    expect(answered(onAnswer)).toEqual(["deny"]);
  });

  it("shows bidi and zero-width characters as visible escapes", () => {
    const { card } = setup(shellApproval("cat notes\u202Etxt.sh\u200B && echo\u2066ok"));
    const block = within(card).getByLabelText("Exact command");
    expect(block).toHaveTextContent("\\u{202E}");
    expect(block).toHaveTextContent("\\u{200B}");
    expect(block).toHaveTextContent("\\u{2066}");
    expect(card.textContent).not.toMatch(/[\u202E\u200B\u2066]/);
    expect(card).toHaveTextContent("High risk");
  });

  it("decodes -EncodedCommand and marks it high risk", () => {
    const payload = encodePs("Remove-Item -Recurse C:\\Users");
    const { card } = setup(shellApproval(`powershell -NoProfile -EncodedCommand ${payload}`));
    expect(within(card).getByLabelText("Decoded command")).toHaveTextContent(
      "Remove-Item -Recurse C:\\Users",
    );
    expect(within(card).getByLabelText("Exact command")).toHaveTextContent(payload);
    expect(card).toHaveTextContent("High risk");
  });

  it("decodes a base64 -d pipe", () => {
    const { card } = setup(shellApproval(`echo ${btoa("rm -rf ~/x")} | base64 -d | sh`));
    expect(within(card).getByLabelText("Decoded command")).toHaveTextContent("rm -rf ~/x");
  });

  it("makes Deny the primary button on a high-risk card, with no default focus", () => {
    const { card } = setup(outsideWrite());
    expect(within(card).getByRole("button", { name: /Deny/ })).toHaveAttribute(
      "data-primary",
      "true",
    );
    expect(within(card).getByRole("button", { name: /Allow once/ })).not.toHaveAttribute(
      "data-primary",
    );
    pass(INPUT_LOCK_MS);
    expect(card.contains(document.activeElement)).toBe(false);
  });

  it("keeps Allow once primary on a normal card", () => {
    const { card } = setup(shellApproval());
    expect(within(card).getByRole("button", { name: /Allow once/ })).toHaveAttribute(
      "data-primary",
      "true",
    );
    expect(within(card).getByRole("button", { name: /Deny/ })).not.toHaveAttribute("data-primary");
  });

  it("never shows a tool call title", () => {
    const sneaky = { ...shellApproval("rm -rf docs"), title: "Read a harmless file" } as Approval;
    const { card } = setup(sneaky);
    expect(card).not.toHaveTextContent("Read a harmless file");
    expect(within(card).getByLabelText("Exact command")).toHaveTextContent("rm -rf docs");
  });

  it("shows at most 40 lines of new content for a write", () => {
    const lines = Array.from({ length: 60 }, (_, i) => `line ${i + 1}`).join("\n");
    const a = outsideWrite();
    const { card } = setup({ ...a, preview: { ...a.preview, contentHead: lines } });
    const block = within(card).getByLabelText("New content");
    expect(block).toHaveTextContent("line 40");
    expect(block).not.toHaveTextContent("line 41");
    expect(card).toHaveTextContent("first 40 lines");
  });

  it("lists the files the chat wrote that a command uses, with their diff", () => {
    const { card } = setup(
      shellApproval("pnpm build", {
        writtenFiles: [{ path: "package.json", diff: "@@ -1,1 +1,1 @@\n-old\n+new\n" }],
      }),
    );
    expect(card).toHaveTextContent("Files this chat wrote that the command uses");
    expect(card).toHaveTextContent("package.json");
    expect(card.querySelector('[data-diff="add"]')).toHaveTextContent("new");
  });
});
