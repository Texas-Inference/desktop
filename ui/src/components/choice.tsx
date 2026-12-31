import { useEffect, useState } from "react";
import { INPUT_LOCK_MS } from "./ApprovalCard";

/** The small cards for egress and spend pause share the 700 ms input lock. */
export function useArmed(key?: unknown): boolean {
  // Armed for one key: a new key (a changed card) locks input again.
  const [armedFor, setArmedFor] = useState<{ key: unknown } | null>(null);
  useEffect(() => {
    const t = setTimeout(() => setArmedFor({ key }), INPUT_LOCK_MS);
    return () => clearTimeout(t);
  }, [key]);
  return armedFor !== null && Object.is(armedFor.key, key);
}

/** A button that ignores input until `armed`. No default focus, so Enter never answers. */
export function Choice({
  label,
  primary = false,
  armed,
  disabled = false,
  onClick,
}: {
  label: string;
  primary?: boolean;
  armed: boolean;
  disabled?: boolean;
  onClick(): void;
}) {
  const active = armed && !disabled;
  return (
    <button
      type="button"
      disabled={disabled}
      aria-disabled={!active}
      onClick={() => active && onClick()}
      className={`rounded-lg px-3 py-1.5 text-[12.5px] font-medium ${
        primary ? "bg-bad text-white" : "border border-line-strong bg-surface text-ink"
      } ${active ? "" : "cursor-wait opacity-55"}`}
    >
      {label}
    </button>
  );
}
