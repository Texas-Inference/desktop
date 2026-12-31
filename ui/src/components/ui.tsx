import type { ButtonHTMLAttributes, ReactNode } from "react";
import glyphInk from "../assets/brand/ti-glyph-ink.svg";
import glyphLight from "../assets/brand/ti-glyph-light.svg";
import markInk from "../assets/brand/ti-mark.svg";
import markReversed from "../assets/brand/ti-mark-reversed.svg";

/*
 * The Texas Inference logo, from the locked master files in
 * ui/src/assets/brand (README there): used as they are, never redrawn,
 * stretched, recolored, or given effects. Ink on light grounds, the light
 * version on dark grounds, swapped by the OS theme.
 */

/** The TI glyph alone: `ti-glyph-ink.svg` on light, `ti-glyph-light.svg` on dark. */
export function BrandGlyph({ size = 20 }: { size?: number }) {
  return (
    <span className="inline-flex shrink-0" style={{ width: size, height: size }} data-brand="glyph">
      <img src={glyphInk} alt="" width={size} height={size} className="block dark:hidden" />
      <img src={glyphLight} alt="" width={size} height={size} className="hidden dark:block" />
    </span>
  );
}

/** The square mark: `ti-mark.svg` on light, `ti-mark-reversed.svg` on dark. Square corners. */
export function BrandMark({ size = 48 }: { size?: number }) {
  return (
    <span className="inline-flex shrink-0" style={{ width: size, height: size }} data-brand="mark">
      <img
        src={markInk}
        alt="Texas Inference"
        width={size}
        height={size}
        className="block dark:hidden"
      />
      <img
        src={markReversed}
        alt="Texas Inference"
        width={size}
        height={size}
        className="hidden dark:block"
      />
    </span>
  );
}

export function Spinner({ size = 12, className = "" }: { size?: number; className?: string }) {
  return (
    <svg
      role="status"
      aria-label="Running"
      width={size}
      height={size}
      viewBox="0 0 16 16"
      className={`shrink-0 animate-spin ${className}`}
    >
      <circle
        cx="8"
        cy="8"
        r="6"
        fill="none"
        stroke="currentColor"
        strokeOpacity="0.2"
        strokeWidth="2.2"
      />
      <path
        d="M8 2a6 6 0 0 1 6 6"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
      />
    </svg>
  );
}

export function Kbd({ children }: { children: ReactNode }) {
  return (
    <kbd className="inline-flex h-[18px] min-w-[18px] items-center justify-center rounded border border-line-strong bg-surface px-1 font-mono text-[10.5px] leading-none text-ink-2">
      {children}
    </kbd>
  );
}

export function IconButton({
  label,
  children,
  active = false,
  className = "",
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; active?: boolean }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className={`inline-flex h-7 w-7 items-center justify-center rounded-md text-ink-2 transition-colors hover:bg-raised hover:text-ink ${active ? "bg-raised text-ink" : ""} ${className}`}
      {...rest}
    >
      {children}
    </button>
  );
}

export function Code({ children, className = "" }: { children: ReactNode; className?: string }) {
  return (
    <code
      className={`rounded bg-raised px-[5px] py-[1px] font-mono text-[0.86em] text-ink ${className}`}
    >
      {children}
    </code>
  );
}

/** A change marker: A, M, or D. */
export function ChangeBadge({ kind }: { kind: "added" | "modified" | "deleted" }) {
  const letter = kind === "added" ? "A" : kind === "modified" ? "M" : "D";
  const color =
    kind === "added"
      ? "text-ok bg-ok-soft"
      : kind === "modified"
        ? "text-amber bg-amber-soft"
        : "text-bad bg-bad-soft";
  return (
    <span
      aria-label={kind}
      className={`inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-[3px] font-mono text-[10px] font-bold ${color}`}
    >
      {letter}
    </span>
  );
}

export function Toggle({
  label,
  on,
  onChange,
  disabled = false,
}: {
  label: string;
  on: boolean;
  onChange(on: boolean): void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!on)}
      className={`relative h-[22px] w-[38px] rounded-full transition disabled:opacity-50 ${on ? "bg-accent" : "bg-line-strong"}`}
    >
      <span
        className={`absolute top-[3px] h-4 w-4 rounded-full bg-surface shadow-sm transition-all ${on ? "left-[19px]" : "left-[3px]"}`}
      />
    </button>
  );
}
