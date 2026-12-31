import { ArrowUp, Check, Loader2, Mic, Square, X, Zap } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import type { CoreClient, SkillInfo } from "../core/client";
import {
  applyPick,
  fuzzyFilter,
  skillInsert,
  triggerAt,
  validSkillName,
  type Trigger,
} from "../lib/fuzzy";
import {
  stitchTranscript,
  useSpeechToText,
  type AudioCaptureFactory,
  type SpeechRecognitionLike,
} from "../lib/speech";
import { useUi } from "../stores/ui";
import { FileMention, SkillMenu } from "./SkillMenu";

export interface ComposerProps {
  /** Key for persisting unsent drafts per chat (isolated across projects) and locking dictation (AB-305). */
  chatId?: string | null;
  /** Active project id for cross-project dictation locking (AB-305). */
  projectId?: string;
  /** Core client for local Whisper speech-to-text IPC (AB-305). */
  client?: CoreClient | null;
  /** Optional BCP-47 language tag for dictation (AB-305). */
  speechLanguage?: string | null;
  /** Optional capture factory override for deterministic tests. */
  captureFactory?: AudioCaptureFactory;
  /** Optional SpeechRecognition factory override for deterministic tests. */
  recognitionFactory?: () => SpeechRecognitionLike | null;
  disabled?: boolean;
  running: boolean;
  onSend(text: string): void | Promise<void>;
  onStop(): void;
  /** Auto mode for this chat (spec 6.8.1). Leave out to hide the switch. */
  autoMode?: boolean;
  onAutoMode?(on: boolean): void;
  /** Height in lines: starts at minRows and grows with the text up to maxRows. */
  minRows?: number;
  maxRows?: number;
  /** Discovered skills for the `/` menu (spec 10.2). */
  skills?: SkillInfo[];
  /** Project files (relative paths) for the `@` list. */
  files?: string[];
  /** Incrementing counter to focus the message textarea programmatically. */
  focusSignal?: number;
}

const LINE_PX = 22.75;

/** What auto mode does, in the switch's tooltip. */
export const AUTO_MODE_EXPLAINER =
  "Auto mode approves edits and commands that stay inside this project, so work keeps going while you are away. It still asks for anything outside the project, new network hosts, protected files, deletes and history rewrites, and decisions like a budget.";

/** The per-chat Auto switch in the composer footer, with a short explainer. */
export function AutoSwitch({ on, onChange }: { on: boolean; onChange(on: boolean): void }) {
  return (
    <span className="group/auto relative inline-flex">
      <button
        type="button"
        role="switch"
        aria-checked={on}
        aria-label="Auto mode"
        aria-describedby="auto-mode-explainer"
        onClick={() => onChange(!on)}
        className={`inline-flex h-6 items-center gap-1.5 rounded-full border pr-2 pl-1 text-[11.5px] font-medium transition ${
          on
            ? "border-accent/40 bg-accent-soft text-accent"
            : "border-line-strong bg-surface text-ink-3 hover:text-ink"
        }`}
      >
        <span
          aria-hidden
          className={`relative h-3.5 w-6 rounded-full transition ${on ? "bg-accent" : "bg-line-strong"}`}
        >
          <span
            className={`absolute top-[2px] h-2.5 w-2.5 rounded-full bg-surface shadow-sm transition-all ${on ? "left-[12px]" : "left-[2px]"}`}
          />
        </span>
        <Zap size={11} className={on ? "" : "opacity-60"} />
        Auto
      </button>
      <span
        id="auto-mode-explainer"
        role="tooltip"
        className="pointer-events-none invisible absolute bottom-[calc(100%+8px)] left-0 z-30 w-[300px] rounded-lg border border-line-strong bg-surface px-3 py-2 text-[11.5px] leading-relaxed text-ink-2 opacity-0 shadow-card transition group-focus-within/auto:visible group-focus-within/auto:opacity-100 group-hover/auto:visible group-hover/auto:opacity-100"
      >
        {AUTO_MODE_EXPLAINER}
      </span>
    </span>
  );
}

/**
 * Multi-line prompt box. Enter sends, Shift+Enter adds a line. While a turn
 * runs, the send button becomes Stop in the same spot, and Esc stops the
 * turn when the composer has focus. Supports local-first speech dictation
 * (`Local Whisper`) with explicit opt-in `Browser speech` fallback.
 */
export function Composer({
  chatId,
  projectId,
  client = null,
  speechLanguage = null,
  captureFactory,
  recognitionFactory,
  disabled = false,
  running,
  onSend,
  onStop,
  autoMode,
  onAutoMode,
  minRows = 2,
  maxRows = 12,
  skills,
  files,
  focusSignal = 0,
}: ComposerProps) {
  const [localText, setLocalText] = useState("");
  const storedDraft = useUi((s) => (chatId ? (s.drafts[chatId] ?? "") : ""));
  const setDraft = useUi((s) => s.setDraft);
  const text = chatId ? storedDraft : localText;
  const setText = (next: string) => {
    if (chatId) setDraft(chatId, next);
    else setLocalText(next);
  };
  const draftKey = chatId ?? "__local__";
  const contextKey = `${projectId ?? ""}::${chatId ?? ""}`;
  const area = useRef<HTMLTextAreaElement>(null);
  const activeContextRef = useRef(contextKey);
  const localTextRef = useRef(localText);
  const [triggerState, setTriggerState] = useState<{ key: string; trigger: Trigger } | null>(null);
  const [active, setActive] = useState(0);
  const [caretAfter, setCaretAfter] = useState<number | null>(null);
  const [sendingByKey, setSendingByKey] = useState<Record<string, boolean>>({});
  const [errorByKey, setErrorByKey] = useState<Record<string, string>>({});
  const trigger = triggerState?.key === draftKey ? triggerState.trigger : null;
  const setTrigger = (next: Trigger | null) =>
    setTriggerState(next ? { key: draftKey, trigger: next } : null);
  const sending = Boolean(sendingByKey[draftKey]);
  const error = errorByKey[draftKey] ?? null;
  const clearError = (key: string) =>
    setErrorByKey((prev) => {
      if (!(key in prev)) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([k]) => k !== key));
    });

  useLayoutEffect(() => {
    activeContextRef.current = contextKey;
  }, [contextKey]);

  useLayoutEffect(() => {
    localTextRef.current = localText;
  }, [localText]);

  const handleTranscript = useCallback(
    (incoming: string, originContextKey: string) => {
      // Defense-in-depth active-chat/project lock: drop any late transcript if context changed.
      if (originContextKey !== activeContextRef.current) return;
      const el = area.current;
      const selection = el && document.activeElement === el ? el.selectionStart : undefined;
      if (chatId) {
        const existing = useUi.getState().drafts[chatId] ?? "";
        const stitched = stitchTranscript(existing, incoming, selection ?? existing.length);
        useUi.getState().setDraft(chatId, stitched.text);
        setCaretAfter(stitched.caret);
      } else {
        const existing = localTextRef.current;
        const stitched = stitchTranscript(existing, incoming, selection ?? existing.length);
        setLocalText(stitched.text);
        setCaretAfter(stitched.caret);
      }
    },
    [chatId],
  );

  const speech = useSpeechToText({
    client,
    chatId: chatId ?? undefined,
    projectId,
    disabled: disabled || sending,
    language: speechLanguage,
    onTranscript: handleTranscript,
    captureFactory,
    recognitionFactory,
  });

  const isDictating = speech.status === "recording";
  const isVoiceBusy = speech.status === "starting" || speech.status === "transcribing";
  const showVoiceBar = isDictating || isVoiceBusy;

  const skillMatches = useMemo(() => {
    if (trigger?.kind !== "skill" || !skills) return [];
    const q = trigger.query.toLowerCase();
    return skills
      .filter((s) => validSkillName(s.name) && s.name.toLowerCase().includes(q))
      .slice(0, 10);
  }, [trigger, skills]);
  const filePaths = useMemo(() => (files ? files.filter((f) => !f.endsWith("/")) : []), [files]);
  const fileMatches = useMemo(() => {
    if (trigger?.kind !== "file" || filePaths.length === 0) return [];
    return fuzzyFilter(filePaths, trigger.query);
  }, [trigger, filePaths]);
  const menuOpen =
    (trigger?.kind === "skill" && skills !== undefined) ||
    (trigger?.kind === "file" && files !== undefined);
  const menuCount = trigger?.kind === "skill" ? skillMatches.length : fileMatches.length;
  const sync = (value: string, caret: number) => {
    const next = triggerAt(value, caret);
    setTrigger(next);
    if (next?.kind !== trigger?.kind || next?.query !== trigger?.query) setActive(0);
  };
  const pick = (insert: string | null) => {
    const el = area.current;
    if (!el || !trigger || insert === null) return;
    const result = applyPick(text, el.selectionStart ?? text.length, trigger, insert);
    setText(result.text);
    setTrigger(null);
    setCaretAfter(result.caret);
  };
  useEffect(() => {
    if (focusSignal > 0) area.current?.focus();
  }, [focusSignal]);

  useLayoutEffect(() => {
    if (caretAfter === null || !area.current) return;
    area.current.focus();
    area.current.setSelectionRange(caretAfter, caretAfter);
    setCaretAfter(null);
  }, [caretAfter]);
  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "auto";
    const min = minRows * LINE_PX + 12;
    const max = maxRows * LINE_PX + 12;
    el.style.height = `${Math.min(max, Math.max(min, el.scrollHeight))}px`;
  }, [text, minRows, maxRows]);
  const canSend = !disabled && !running && !sending && text.trim().length > 0;
  const clearDraftFor = (targetChatId: string | null | undefined, expectedTrimmed: string) => {
    if (targetChatId) {
      if ((useUi.getState().drafts[targetChatId] ?? "").trim() === expectedTrimmed) {
        useUi.getState().setDraft(targetChatId, "");
      }
    } else {
      setLocalText((cur) => (cur.trim() === expectedTrimmed ? "" : cur));
    }
  };
  const send = () => {
    if (!canSend) return;
    if (showVoiceBar) speech.cancel();
    const trimmed = text.trim();
    const targetChatId = chatId ?? null;
    const targetKey = draftKey;
    clearError(targetKey);
    setTrigger(null);
    let result: void | Promise<void>;
    try {
      result = onSend(trimmed);
    } catch (err: unknown) {
      setErrorByKey((prev) => ({
        ...prev,
        [targetKey]: err instanceof Error ? err.message : String(err),
      }));
      return;
    }
    if (result && typeof (result as Promise<void>).then === "function") {
      setSendingByKey((prev) => ({ ...prev, [targetKey]: true }));
      void Promise.resolve(result).then(
        () => {
          clearDraftFor(targetChatId, trimmed);
          setSendingByKey((prev) => ({ ...prev, [targetKey]: false }));
        },
        (err: unknown) => {
          setSendingByKey((prev) => ({ ...prev, [targetKey]: false }));
          setErrorByKey((prev) => ({
            ...prev,
            [targetKey]: err instanceof Error ? err.message : String(err),
          }));
        },
      );
    } else {
      clearDraftFor(targetChatId, trimmed);
    }
  };
  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "m") {
      e.preventDefault();
      speech.toggle();
      return;
    }
    if (menuOpen) {
      if (e.key === "Escape") {
        e.preventDefault();
        setTrigger(null);
        return;
      }
      if (menuCount > 0 && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        setActive((a) => (a + step + menuCount) % menuCount);
        return;
      }
      if (menuCount > 0 && (e.key === "Enter" || e.key === "Tab") && !e.shiftKey) {
        e.preventDefault();
        if (trigger?.kind === "skill") {
          const s = skillMatches[active];
          if (s) pick(skillInsert(s.name));
        } else {
          const f = fileMatches[active];
          if (f) pick(f);
        }
        return;
      }
    }
    if (e.key === "Escape" && running) {
      e.preventDefault();
      onStop();
      return;
    }
    if (e.key === "Escape" && showVoiceBar) {
      e.preventDefault();
      speech.cancel();
      return;
    }
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };
  return (
    <div className="relative rounded-xl border border-line-strong bg-surface shadow-card transition focus-within:border-ink-3">
      {menuOpen && trigger?.kind === "skill" && (
        <SkillMenu
          skills={skillMatches}
          active={active}
          onHover={setActive}
          onPick={(s) => pick(skillInsert(s.name))}
        />
      )}
      {menuOpen && trigger?.kind === "file" && (
        <FileMention files={fileMatches} active={active} onHover={setActive} onPick={pick} />
      )}
      {showVoiceBar && (
        <div
          data-testid="voice-dictation-bar"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-3 py-2 text-[12px]"
        >
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <span
              aria-hidden
              className={`h-2 w-2 shrink-0 rounded-full ${
                isDictating ? "animate-pulse bg-danger" : "bg-accent"
              }`}
            />
            <span className="shrink-0 font-medium text-ink">
              {speech.status === "starting"
                ? "Starting microphone..."
                : speech.status === "transcribing"
                  ? "Transcribing..."
                  : "Listening..."}
            </span>
            {speech.engineLabel && (
              <span className="shrink-0 rounded-full border border-line-strong bg-raised px-2 py-0.5 text-[10.5px] font-medium text-ink-2">
                {speech.engineLabel}
              </span>
            )}
            {speech.interimText && (
              <span aria-live="polite" className="truncate text-ink-2 italic">
                {speech.interimText}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              aria-label="Cancel dictation"
              onClick={speech.cancel}
              className="inline-flex h-6 items-center gap-1 rounded-md border border-line-strong bg-surface px-2 text-[11.5px] font-medium text-ink-2 transition hover:text-ink"
            >
              <X size={12} />
              Cancel
            </button>
            <button
              type="button"
              aria-label="Stop and insert"
              disabled={!isDictating}
              onClick={speech.stopAndInsert}
              className="inline-flex h-6 items-center gap-1 rounded-md bg-accent px-2 text-[11.5px] font-medium text-accent-ink transition disabled:opacity-50"
            >
              {speech.status === "transcribing" ? (
                <Loader2 size={12} className="animate-spin" />
              ) : (
                <Check size={12} />
              )}
              Stop &amp; insert
            </button>
          </div>
        </div>
      )}
      {speech.needsBrowserConsent && !showVoiceBar && (
        <div
          data-testid="voice-browser-consent"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-raised/60 px-3 py-2 text-[12px] text-ink-2"
        >
          <span>
            Local Whisper is not configured. Use <strong>Browser speech</strong>? Your browser or OS
            may process voice audio.
          </span>
          <span className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={speech.dismissBrowserConsent}
              className="inline-flex h-6 items-center rounded-md border border-line-strong bg-surface px-2 text-[11.5px] font-medium text-ink-2 hover:text-ink"
            >
              Cancel
            </button>
            <button
              type="button"
              onClick={speech.acceptBrowserAndStart}
              className="inline-flex h-6 items-center rounded-md bg-ink px-2 text-[11.5px] font-medium text-canvas hover:opacity-90"
            >
              Use Browser speech
            </button>
          </span>
        </div>
      )}
      {speech.error && (
        <div className="flex items-center justify-between gap-2 border-b border-danger/30 bg-danger/10 px-3 py-1.5 text-[12px] text-danger">
          <p role="alert" className="min-w-0 flex-1">
            {speech.error}
          </p>
          <button
            type="button"
            aria-label="Dismiss voice error"
            onClick={speech.clearError}
            className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded hover:bg-danger/15"
          >
            <X size={12} />
          </button>
        </div>
      )}
      <textarea
        ref={area}
        aria-label="Message"
        rows={minRows}
        value={text}
        disabled={disabled || sending}
        onChange={(e) => {
          setText(e.target.value);
          clearError(draftKey);
          sync(e.target.value, e.target.selectionStart ?? e.target.value.length);
        }}
        onKeyDown={onKeyDown}
        onBlur={() => setTrigger(null)}
        placeholder={
          running ? "The agent is working. Esc or Stop ends the turn." : "Message the agent"
        }
        className="block w-full resize-none overflow-y-auto bg-transparent px-3.5 pt-3 text-[14px] leading-relaxed text-ink outline-none placeholder:text-ink-3"
      />
      {error && (
        <p role="alert" className="px-3.5 pb-1.5 text-[12px] text-bad">
          {error}
        </p>
      )}
      <div className="flex items-center justify-between px-2.5 pb-2">
        <span className="flex items-center gap-2.5">
          {onAutoMode && <AutoSwitch on={autoMode ?? false} onChange={onAutoMode} />}
          <span className="pl-1 text-[11px] text-ink-3">
            <span className="font-mono">/</span> skills{" "}
            <span className="mx-1.5 text-line-strong">|</span>
            <span className="font-mono">@</span> files
          </span>
        </span>
        <span className="flex items-center gap-1.5">
          <button
            type="button"
            aria-label={isDictating ? "Stop dictation" : "Dictate message"}
            aria-pressed={isDictating}
            title="Dictate message (Cmd/Ctrl+Shift+M)"
            disabled={disabled || sending || isVoiceBusy}
            onClick={speech.toggle}
            className={`inline-flex h-7 w-7 items-center justify-center rounded-lg border transition disabled:opacity-40 ${
              isDictating
                ? "border-danger/50 bg-danger/15 text-danger"
                : "border-transparent text-ink-3 hover:border-line-strong hover:bg-raised hover:text-ink"
            }`}
          >
            {isVoiceBusy ? (
              <Loader2 size={14} className="animate-spin" />
            ) : (
              <Mic size={14} strokeWidth={2.1} />
            )}
          </button>
          {running ? (
            <button
              type="button"
              aria-label="Stop"
              title="Stop the turn (Esc)"
              onClick={onStop}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg bg-ink pr-2.5 pl-2 text-[12px] font-medium text-canvas transition hover:opacity-90"
            >
              <Square size={10} fill="currentColor" strokeWidth={0} />
              Stop
            </button>
          ) : (
            <button
              type="button"
              aria-label="Send"
              disabled={!canSend}
              onClick={send}
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg bg-accent text-accent-ink transition disabled:bg-raised disabled:text-ink-3"
            >
              <ArrowUp size={15} strokeWidth={2.4} />
            </button>
          )}
        </span>
      </div>
    </div>
  );
}
