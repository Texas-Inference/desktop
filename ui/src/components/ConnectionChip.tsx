import { effectiveHarnessState, useChats } from "../stores/chats";

type Tone = "ok" | "wait" | "bad";

/** Spec 10.2 footer chip. Key and API states arrive with the core in steps 4 and 5. */
export function connectionLabel(state: string | undefined): { label: string; tone: Tone } {
  switch (state) {
    case "ready":
      return { label: "Connected", tone: "ok" };
    case "starting":
    case undefined:
      return { label: "Starting agent", tone: "wait" };
    case "restarting":
      return { label: "Agent restarting", tone: "wait" };
    default:
      return { label: "Agent stopped", tone: "bad" };
  }
}

export function ConnectionChip() {
  const harness = useChats((s) => s.harness);
  const state = useChats(effectiveHarnessState);
  const { label, tone } = connectionLabel(state);
  const dot = tone === "ok" ? "bg-ok" : tone === "wait" ? "bg-amber-line" : "bg-bad";
  return (
    <span
      title={harness?.detail || label}
      className="inline-flex items-center gap-1.5 rounded-full border border-line bg-surface px-2 py-[3px] text-[11.5px] text-ink-2"
    >
      <span className={`h-1.5 w-1.5 rounded-full ${dot}`} />
      {label}
    </span>
  );
}
