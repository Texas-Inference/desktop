import {
  CloudOff,
  KeyRound,
  OctagonX,
  RefreshCw,
  ShieldAlert,
  Timer,
  X,
  type LucideIcon,
} from "lucide-react";
import { useEffect } from "react";
import { useApprovals } from "../stores/approvals";
import { useBanners, type BannerItem, type BannerKind } from "../stores/banners";
import { SpendPause } from "./EgressPrompt";

type Tone = "bad" | "amber" | "info";

interface BannerSpec {
  tone: Tone;
  Icon: LucideIcon;
  title: string;
  body: string;
  action?: { label: string; run: "settings" | "diagnostics" | "compact" };
  dismissible: boolean;
}

/** Texts are the app's own. The core's message adds detail where it has some. */
export const BANNERS: Record<BannerKind, BannerSpec> = {
  api_key_rejected: {
    tone: "bad",
    Icon: KeyRound,
    title: "The API key was rejected",
    body: "Texas Inference refused the saved key. Replace it in Settings, Account.",
    action: { label: "Open Settings", run: "settings" },
    dismissible: false,
  },
  rate_limited: {
    tone: "amber",
    Icon: Timer,
    title: "Requests are being limited",
    body: "Texas Inference is limiting requests right now. The agent waits and tries again.",
    dismissible: true,
  },
  context_exceeded: {
    tone: "amber",
    Icon: OctagonX,
    title: "This chat is out of context",
    body: "The chat is longer than the model's context. Compact it, or start a new chat with a summary.",
    action: { label: "Compact", run: "compact" },
    dismissible: true,
  },
  harness_failed: {
    tone: "bad",
    Icon: OctagonX,
    title: "The agent stopped",
    body: "It restarted five times in five minutes and gave up. Export diagnostics and send them to support.",
    action: { label: "Export diagnostics", run: "diagnostics" },
    dismissible: false,
  },
  harness_restarting: {
    tone: "info",
    Icon: RefreshCw,
    title: "The agent is restarting",
    body: "A running turn was interrupted. Chats continue when it is back.",
    dismissible: false,
  },
  app_data_tampered: {
    tone: "bad",
    Icon: ShieldAlert,
    title: "Some app data failed its integrity check",
    body: "A settings file was changed outside the app, so it was set aside and safe defaults apply. Saved grants and auto mode may be off until you set them again.",
    dismissible: true,
  },
  offline: {
    tone: "amber",
    Icon: CloudOff,
    title: "This computer is offline",
    body: "Chats wait until the connection is back. Files and history stay available.",
    dismissible: false,
  },
};

const TONE: Record<Tone, string> = {
  bad: "border-bad/35 bg-bad-soft text-bad",
  amber: "border-amber-line bg-amber-soft text-amber",
  info: "border-line-strong bg-sunken text-ink-2",
};

export function Banner({
  item,
  onAction,
  onDismiss,
}: {
  item: BannerItem;
  onAction?(run: "settings" | "diagnostics" | "compact"): void;
  onDismiss?(): void;
}) {
  const spec = BANNERS[item.kind];
  const { Icon, action } = spec;
  return (
    <div
      role={spec.tone === "bad" ? "alert" : "status"}
      data-banner={item.kind}
      className={`flex items-start gap-3 rounded-xl border px-3.5 py-2.5 ${TONE[spec.tone]}`}
    >
      <Icon
        size={15}
        className={`mt-px shrink-0 ${item.kind === "harness_restarting" ? "animate-spin [animation-duration:2.4s]" : ""}`}
      />
      <div className="min-w-0 flex-1 text-[12.5px] leading-relaxed">
        <p className="font-semibold">
          {spec.title}
          {item.count > 1 && (
            <span className="ml-1.5 font-normal opacity-70 tabular-nums">({item.count} times)</span>
          )}
        </p>
        <p className="text-ink-2">{spec.body}</p>
      </div>
      {action && onAction && (
        <button
          type="button"
          onClick={() => onAction(action.run)}
          className="shrink-0 rounded-md border border-current/30 bg-surface px-2.5 py-1 text-[12px] font-medium text-ink hover:border-ink-3"
        >
          {action.label}
        </button>
      )}
      {spec.dismissible && onDismiss && (
        <button
          type="button"
          aria-label="Dismiss"
          onClick={onDismiss}
          className="shrink-0 rounded p-0.5 opacity-70 hover:opacity-100"
        >
          <X size={13} />
        </button>
      )}
    </div>
  );
}

/** Follows the browser's online state into the offline banner. */
export function useOfflineBanner(): void {
  useEffect(() => {
    const sync = () => {
      const b = useBanners.getState();
      if (navigator.onLine) b.clear("offline");
      else b.show("offline");
    };
    sync();
    window.addEventListener("online", sync);
    window.addEventListener("offline", sync);
    return () => {
      window.removeEventListener("online", sync);
      window.removeEventListener("offline", sync);
    };
  }, []);
}

/**
 * The banner stack above the center view, and the spend pause as the real
 * SpendPause card (spec 6.4), which holds every chat until answered.
 */
export function Banners({
  onAction,
  onSpendPause,
}: {
  onAction(run: "settings" | "diagnostics" | "compact"): void;
  onSpendPause(resume: boolean): void;
}) {
  const items = useBanners((s) => s.items);
  const clear = useBanners((s) => s.clear);
  const spend = useApprovals((s) => s.spendPause);
  const setSpendPause = useApprovals((s) => s.setSpendPause);
  if (items.length === 0 && !spend) return null;
  return (
    <div aria-label="Notices" className="shrink-0 space-y-2 px-6 pt-3">
      {spend && (
        <div className="mx-auto max-w-[760px]">
          <SpendPause
            requests={spend.requests}
            window={spend.window}
            onAnswer={(resume) => {
              onSpendPause(resume);
              setSpendPause(null);
            }}
          />
        </div>
      )}
      {items.map((item) => (
        <div key={item.kind} className="mx-auto max-w-[760px]">
          <Banner item={item} onAction={onAction} onDismiss={() => clear(item.kind)} />
        </div>
      ))}
    </div>
  );
}
