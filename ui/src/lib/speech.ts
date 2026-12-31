import { useEffect, useLayoutEffect, useState, useSyncExternalStore } from "react";
import { CoreError, type CoreClient, type VoiceStatus } from "../core/client";

/** Target sample rate for Whisper-compatible PCM16 WAV payloads. */
export const TARGET_SAMPLE_RATE = 16_000;

/** Maximum WAV payload size matching Rust `ti_core::voice::MAX_AUDIO_BYTES`. */
export const MAX_WAV_BYTES = 10 * 1024 * 1024;

/** Active speech engine mode. */
export type SpeechEngineMode = "local" | "browser";

/** Lifecycle state of a dictation session. */
export type SpeechState = "idle" | "starting" | "recording" | "transcribing";

export const DEFAULT_VOICE_STATUS: VoiceStatus = {
  localAvailable: false,
  engine: null,
  modelConfigured: false,
};

/** Minimal typed surface for browser Web Speech API (`SpeechRecognition`). */
export interface SpeechRecognitionAlternativeLike {
  readonly transcript: string;
}

export interface SpeechRecognitionResultLike {
  readonly isFinal: boolean;
  readonly length: number;
  [index: number]: SpeechRecognitionAlternativeLike | undefined;
}

export interface SpeechRecognitionResultListLike {
  readonly length: number;
  [index: number]: SpeechRecognitionResultLike | undefined;
}

export interface SpeechRecognitionEventLike {
  readonly resultIndex?: number;
  readonly results: SpeechRecognitionResultListLike;
}

export interface SpeechRecognitionErrorEventLike {
  readonly error: string;
  readonly message?: string;
}

export interface SpeechRecognitionLike {
  continuous: boolean;
  interimResults: boolean;
  lang: string;
  onresult: ((event: SpeechRecognitionEventLike) => void) | null;
  onerror: ((event: SpeechRecognitionErrorEventLike) => void) | null;
  onend: (() => void) | null;
  start(): void;
  stop(): void;
  abort(): void;
}

export type SpeechRecognitionConstructor = new () => SpeechRecognitionLike;

interface GlobalWithSpeech {
  SpeechRecognition?: SpeechRecognitionConstructor;
  webkitSpeechRecognition?: SpeechRecognitionConstructor;
  AudioContext?: typeof AudioContext;
  webkitAudioContext?: typeof AudioContext;
}

/** Handle to an active local microphone WAV recording. */
export interface AudioCaptureSession {
  /** Stops recording, releases microphone tracks, and returns base64 RIFF/WAVE. */
  stop(): Promise<string>;
  /** Aborts recording and immediately releases all microphone tracks & audio nodes. */
  cancel(): void;
}

export type AudioCaptureFactory = () => Promise<AudioCaptureSession>;

/** Returns the browser Web Speech API constructor if present in this runtime. */
export function getSpeechRecognitionCtor(): SpeechRecognitionConstructor | null {
  const g = globalThis as unknown as GlobalWithSpeech;
  return g.SpeechRecognition ?? g.webkitSpeechRecognition ?? null;
}

/** Strips ASCII C0/C1 control characters (preserving newlines, tabs, Unicode, and RTL). */
export function sanitizeTranscript(raw: string): string {
  let out = "";
  for (let i = 0; i < raw.length; i++) {
    const code = raw.charCodeAt(i);
    const keep =
      code === 0x09 || // tab
      code === 0x0a || // newline
      (code >= 0x20 && code !== 0x7f && (code < 0x80 || code > 0x9f));
    if (keep) out += raw[i];
  }
  return out;
}

/**
 * Stitches a dictated transcript into an existing composer draft at `caret`
 * (or at the end when omitted) with clean spacing, never wiping typed text.
 */
export function stitchTranscript(
  existing: string,
  incoming: string,
  caret?: number,
): { text: string; caret: number } {
  const cleaned = sanitizeTranscript(incoming).trim();
  const pos = Math.max(0, Math.min(existing.length, caret ?? existing.length));
  if (!cleaned) {
    return { text: existing, caret: pos };
  }
  const before = existing.slice(0, pos);
  const after = existing.slice(pos);
  const needsLeadSpace = before.length > 0 && !/\s$/.test(before) && !/^[.,!?;:)\]}]/.test(cleaned);
  const needsTrailSpace = after.length > 0 && !/^\s/.test(after) && !/^[.,!?;:)\]}]/.test(after);
  const lead = needsLeadSpace ? " " : "";
  const trail = needsTrailSpace ? " " : "";
  const text = `${before}${lead}${cleaned}${trail}${after}`;
  const nextCaret = before.length + lead.length + cleaned.length;
  return { text, caret: nextCaret };
}

/** Downsamples mono float PCM chunks to `targetRate` (default 16 kHz). */
export function downsampleTo16k(
  chunks: ReadonlyArray<Float32Array>,
  inputSampleRate: number,
  targetRate = TARGET_SAMPLE_RATE,
): Float32Array {
  let totalLength = 0;
  for (const chunk of chunks) totalLength += chunk.length;
  if (totalLength === 0) return new Float32Array(0);

  const merged = new Float32Array(totalLength);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.length;
  }

  if (!Number.isFinite(inputSampleRate) || inputSampleRate <= 0 || inputSampleRate === targetRate) {
    return merged;
  }

  const ratio = inputSampleRate / targetRate;
  const outLength = Math.max(1, Math.round(totalLength / ratio));
  const out = new Float32Array(outLength);
  for (let i = 0; i < outLength; i++) {
    const srcIdx = i * ratio;
    const low = Math.floor(srcIdx);
    const high = Math.min(totalLength - 1, low + 1);
    const frac = srcIdx - low;
    out[i] = (merged[low] ?? 0) * (1 - frac) + (merged[high] ?? 0) * frac;
  }
  return out;
}

/** Encodes mono float samples (`[-1, 1]`) into a standard RIFF/WAVE PCM16 buffer. */
export function encodePcm16Wav(samples: Float32Array, sampleRate = TARGET_SAMPLE_RATE): Uint8Array {
  const numChannels = 1;
  const bitsPerSample = 16;
  const blockAlign = numChannels * (bitsPerSample / 8);
  const byteRate = sampleRate * blockAlign;
  const dataSize = samples.length * blockAlign;
  const buffer = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buffer);

  const writeAscii = (offset: number, value: string) => {
    for (let i = 0; i < value.length; i++) {
      view.setUint8(offset + i, value.charCodeAt(i));
    }
  };

  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + dataSize, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true); // PCM fmt chunk size
  view.setUint16(20, 1, true); // PCM format
  view.setUint16(22, numChannels, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, byteRate, true);
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, bitsPerSample, true);
  writeAscii(36, "data");
  view.setUint32(40, dataSize, true);

  let byteOffset = 44;
  for (let i = 0; i < samples.length; i++) {
    const clamped = Math.max(-1, Math.min(1, samples[i] ?? 0));
    const int16 = clamped < 0 ? Math.round(clamped * 0x8000) : Math.round(clamped * 0x7fff);
    view.setInt16(byteOffset, int16, true);
    byteOffset += 2;
  }

  return new Uint8Array(buffer);
}

/** Encodes bytes to standard base64 in chunks (avoids argument stack limits). */
export function bytesToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, Math.min(bytes.length, i + chunkSize));
    let part = "";
    for (let j = 0; j < slice.length; j++) {
      part += String.fromCharCode(slice[j] ?? 0);
    }
    binary += part;
  }
  return btoa(binary);
}

/** Encodes mono PCM chunks directly into base64 RIFF/WAVE. */
export function pcmChunksToWavBase64(
  chunks: ReadonlyArray<Float32Array>,
  inputSampleRate: number,
): string {
  const downsampled = downsampleTo16k(chunks, inputSampleRate, TARGET_SAMPLE_RATE);
  const pcm = downsampled.length > 0 ? downsampled : new Float32Array(160);
  const wav = encodePcm16Wav(pcm, TARGET_SAMPLE_RATE);
  if (wav.byteLength > MAX_WAV_BYTES) {
    throw new CoreError("audio_too_large", "Recording exceeded the 10 MiB limit.");
  }
  return bytesToBase64(wav);
}

/** Stops every track on a `MediaStream` safely and idempotently. */
export function stopMediaStream(stream: MediaStream | null | undefined): void {
  if (!stream) return;
  for (const track of stream.getTracks()) {
    try {
      track.stop();
    } catch {
      // Ignore already-stopped track errors during cleanup.
    }
  }
}

/** Formats microphone or local IPC transcription errors for `<p role="alert">`. */
export function formatVoiceError(err: unknown): string {
  if (err instanceof CoreError) {
    switch (err.code) {
      case "stt_unavailable":
        return "Local Whisper is not configured. Set TI_WHISPER_BIN and TI_WHISPER_MODEL for local private dictation.";
      case "audio_too_large":
        return "Recording is too large (10 MiB maximum). Try a shorter dictation.";
      case "audio_invalid":
        return "Recorded audio was invalid. Please try dictating again.";
      case "stt_timeout":
        return "Local transcription timed out. Try a shorter recording.";
      default:
        return err.message || "Transcription failed.";
    }
  }
  if (err && typeof err === "object") {
    const name = "name" in err ? String((err as { name?: unknown }).name ?? "") : "";
    if (name === "NotAllowedError" || name === "PermissionDeniedError") {
      return "Microphone permission was denied. Allow microphone access to dictate.";
    }
    if (name === "NotFoundError" || name === "DevicesNotFoundError") {
      return "No microphone was found on this device.";
    }
    if (name === "NotReadableError" || name === "TrackStartError") {
      return "Microphone could not be opened because another app is using it.";
    }
    if ("message" in err && typeof (err as { message?: unknown }).message === "string") {
      return (err as { message: string }).message;
    }
  }
  return "Could not capture microphone audio.";
}

/** Formats Web Speech API error codes into clear user-facing alerts. */
export function formatSpeechRecognitionError(code: string): string | null {
  switch (code) {
    case "aborted":
      return null;
    case "not-allowed":
    case "service-not-allowed":
      return "Microphone permission was denied. Allow microphone access to dictate.";
    case "no-speech":
      return "No speech was detected. Try speaking closer to the microphone.";
    case "audio-capture":
      return "No microphone was detected or audio capture failed.";
    case "network":
      return "Browser speech hit a network error. Configure Local Whisper for offline dictation.";
    default:
      return `Browser speech failed (${code}).`;
  }
}

/**
 * Captures live microphone audio locally and encodes it to 16 kHz PCM16 WAV.
 * Uses `AudioContext` when available, falling back to `MediaRecorder`, and
 * guarantees every `MediaStreamTrack` and `AudioContext` is released on stop or cancel.
 */
export async function captureMicrophoneWav(): Promise<AudioCaptureSession> {
  const mediaDevices = globalThis.navigator?.mediaDevices;
  if (!mediaDevices || typeof mediaDevices.getUserMedia !== "function") {
    throw new Error("Microphone capture is not supported in this runtime.");
  }

  const stream = await mediaDevices.getUserMedia({ audio: true });
  const g = globalThis as unknown as GlobalWithSpeech;
  const AudioCtx = g.AudioContext ?? g.webkitAudioContext;

  if (AudioCtx) {
    let audioCtx: AudioContext | null = null;
    let source: MediaStreamAudioSourceNode | null = null;
    let processor: ScriptProcessorNode | null = null;
    let silenceGain: GainNode | null = null;
    const chunks: Float32Array[] = [];
    let capturedBytes = 0;
    let released = false;

    const release = () => {
      if (released) return;
      released = true;
      if (processor) {
        processor.onaudioprocess = null;
        try {
          processor.disconnect();
        } catch {
          // ignore
        }
      }
      if (source) {
        try {
          source.disconnect();
        } catch {
          // ignore
        }
      }
      if (silenceGain) {
        try {
          silenceGain.disconnect();
        } catch {
          // ignore
        }
      }
      stopMediaStream(stream);
      if (audioCtx && audioCtx.state !== "closed") {
        void audioCtx.close().catch(() => {});
      }
    };

    try {
      audioCtx = new AudioCtx();
      const sampleRate = audioCtx.sampleRate || 48_000;
      source = audioCtx.createMediaStreamSource(stream);
      processor = audioCtx.createScriptProcessor(4096, 1, 1);
      silenceGain = audioCtx.createGain();
      silenceGain.gain.value = 0;

      // Bound captured samples to avoid exceeding the 10 MiB WAV limit.
      const maxInputSamples = Math.floor(
        ((MAX_WAV_BYTES - 44) / 2) * (sampleRate / TARGET_SAMPLE_RATE),
      );

      processor.onaudioprocess = (event: AudioProcessingEvent) => {
        if (released) return;
        const input = event.inputBuffer.getChannelData(0);
        if (!input || input.length === 0) return;
        if (capturedBytes + input.length > maxInputSamples) return;
        chunks.push(new Float32Array(input));
        capturedBytes += input.length;
      };

      source.connect(processor);
      processor.connect(silenceGain);
      silenceGain.connect(audioCtx.destination);

      return {
        async stop(): Promise<string> {
          release();
          return pcmChunksToWavBase64(chunks, sampleRate);
        },
        cancel(): void {
          chunks.length = 0;
          release();
        },
      };
    } catch (err) {
      release();
      throw err;
    }
  }

  // Fallback path when AudioContext is absent but MediaRecorder exists.
  if (typeof globalThis.MediaRecorder !== "undefined") {
    const blobs: Blob[] = [];
    let released = false;
    let recorder: MediaRecorder | null = null;
    let rejectPendingStop: ((err: Error) => void) | null = null;

    const release = () => {
      if (released) return;
      released = true;
      if (recorder) {
        recorder.ondataavailable = null;
        recorder.onstop = null;
        recorder.onerror = null;
        if (recorder.state !== "inactive") {
          try {
            recorder.stop();
          } catch {
            // ignore
          }
        }
      }
      stopMediaStream(stream);
      if (rejectPendingStop) {
        const rejectFn = rejectPendingStop;
        rejectPendingStop = null;
        rejectFn(new CoreError("audio_invalid", "Recording was cancelled."));
      }
    };

    try {
      recorder = new MediaRecorder(stream);
      recorder.ondataavailable = (ev: BlobEvent) => {
        if (ev.data && ev.data.size > 0) blobs.push(ev.data);
      };
      recorder.onerror = () => {
        release();
      };
      recorder.start();
    } catch (err) {
      release();
      throw err;
    }

    return {
      async stop(): Promise<string> {
        if (released || !recorder) {
          throw new CoreError("audio_invalid", "Recording was already stopped or cancelled.");
        }
        const activeRecorder = recorder;
        try {
          await new Promise<void>((resolve, reject) => {
            rejectPendingStop = reject;
            activeRecorder.onstop = () => {
              rejectPendingStop = null;
              resolve();
            };
            activeRecorder.onerror = () => {
              rejectPendingStop = null;
              reject(new CoreError("audio_invalid", "Audio recording failed."));
            };
            if (activeRecorder.state !== "inactive") {
              activeRecorder.stop();
            } else {
              rejectPendingStop = null;
              resolve();
            }
          });
        } finally {
          release();
        }
        if (blobs.length === 0) {
          throw new CoreError("audio_invalid", "No audio was captured.");
        }
        const combined = new Blob(blobs);
        const raw = new Uint8Array(await combined.arrayBuffer());
        // Require genuine RIFF/WAVE bytes; never silently ship blank silence for WebM/Opus/MP4.
        const isRiffWave =
          raw.byteLength >= 44 &&
          raw[0] === 0x52 &&
          raw[1] === 0x49 &&
          raw[2] === 0x46 &&
          raw[3] === 0x46 &&
          raw[8] === 0x57 &&
          raw[9] === 0x41 &&
          raw[10] === 0x56 &&
          raw[11] === 0x45;
        if (!isRiffWave) {
          throw new CoreError(
            "audio_invalid",
            "Recorded audio was not RIFF/WAVE. Enable AudioContext for local Whisper dictation.",
          );
        }
        if (raw.byteLength > MAX_WAV_BYTES) {
          throw new CoreError("audio_too_large", "Recording exceeded the 10 MiB limit.");
        }
        return bytesToBase64(raw);
      },
      cancel(): void {
        blobs.length = 0;
        release();
      },
    };
  }

  stopMediaStream(stream);
  throw new Error("Audio recording APIs are unavailable in this runtime.");
}

export interface SpeechSnapshot {
  status: SpeechState;
  activeEngine: SpeechEngineMode | null;
  engineLabel: string | null;
  voiceStatus: VoiceStatus;
  browserAvailable: boolean;
  browserConsent: boolean;
  needsBrowserConsent: boolean;
  interimText: string;
  error: string | null;
}

export interface SpeechControllerOptions {
  client?: CoreClient | null;
  language?: string | null;
  disabled?: boolean;
  onTranscript(text: string, originContextKey: string): void;
  captureFactory?: AudioCaptureFactory;
  recognitionFactory?: () => SpeechRecognitionLike | null;
}

/**
 * Deterministic, race-safe speech-to-text controller.
 *
 * Guarantees:
 * - Monotonic session token (`sessionSeq`) drops any late-resolving IPC or
 *   `getUserMedia` or `SpeechRecognition` callback after cancel, chat switch,
 *   disable, or unmount.
 * - Active-chat lock (`originContextKey`) aborts immediately when the active
 *   chat/project changes and never emits transcripts into a different chat.
 * - Explicit consent gate before using Browser Web Speech API fallback.
 * - Zero leaked `MediaStreamTrack`s, `AudioContext`s, or recognition listeners.
 */
export class SpeechController {
  private listeners = new Set<() => void>();
  private options: SpeechControllerOptions;
  private contextKey = "::";
  private mounted = false;
  private sessionSeq = 0;
  private statusProbeSeq = 0;

  private activeCapture: AudioCaptureSession | null = null;
  private stoppingCapture: AudioCaptureSession | null = null;
  private activeRecognition: SpeechRecognitionLike | null = null;
  private activeBrowserFinals: string[] = [];
  private activeBrowserInterim = "";
  private activeBrowserCommitted = false;

  private snapshot: SpeechSnapshot;

  constructor(options: SpeechControllerOptions) {
    this.options = options;
    this.snapshot = {
      status: "idle",
      activeEngine: null,
      engineLabel: null,
      voiceStatus: DEFAULT_VOICE_STATUS,
      browserAvailable: this.hasBrowserSpeech(),
      browserConsent: false,
      needsBrowserConsent: false,
      interimText: "",
      error: null,
    };
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): SpeechSnapshot => this.snapshot;

  private emit(patch: Partial<SpeechSnapshot>): void {
    const next: SpeechSnapshot = { ...this.snapshot, ...patch };
    next.engineLabel =
      next.activeEngine === "local"
        ? "Local Whisper"
        : next.activeEngine === "browser"
          ? "Browser speech"
          : null;
    this.snapshot = next;
    for (const listener of this.listeners) listener();
  }

  private hasBrowserSpeech(): boolean {
    if (this.options.recognitionFactory) return true;
    return getSpeechRecognitionCtor() !== null;
  }

  mount(): void {
    this.mounted = true;
    const browserAvailable = this.hasBrowserSpeech();
    if (browserAvailable !== this.snapshot.browserAvailable) {
      this.emit({ browserAvailable });
    }
  }

  unmount(): void {
    this.mounted = false;
    this.statusProbeSeq += 1;
    this.cancelInternal(false);
  }

  setOptions(options: SpeechControllerOptions): void {
    const wasDisabled = Boolean(this.options.disabled);
    this.options = options;
    const isDisabled = Boolean(options.disabled);
    if (!wasDisabled && isDisabled) {
      this.cancelInternal(true);
    }
  }

  /**
   * Updates the active `(projectId, chatId)` lock. Changing context aborts any
   * in-flight recording/transcription immediately so spoken words can never
   * bleed into a different chat.
   */
  setContext(nextContextKey: string): void {
    if (nextContextKey === this.contextKey) return;
    this.contextKey = nextContextKey;
    this.cancelInternal(true);
  }

  /** Probes local Whisper availability from the core client. */
  async refreshVoiceStatus(client: CoreClient | null | undefined): Promise<VoiceStatus> {
    const probeId = ++this.statusProbeSeq;
    const browserAvailable = this.hasBrowserSpeech();
    if (!client) {
      if (this.mounted) {
        this.emit({ voiceStatus: DEFAULT_VOICE_STATUS, browserAvailable });
      }
      return DEFAULT_VOICE_STATUS;
    }
    try {
      const status = await client.voiceStatus();
      if (this.mounted && probeId === this.statusProbeSeq) {
        this.emit({ voiceStatus: status, browserAvailable });
      }
      return status;
    } catch {
      if (this.mounted && probeId === this.statusProbeSeq) {
        this.emit({ voiceStatus: DEFAULT_VOICE_STATUS, browserAvailable });
      }
      return DEFAULT_VOICE_STATUS;
    }
  }

  clearError(): void {
    if (this.snapshot.error !== null) {
      this.emit({ error: null });
    }
  }

  dismissBrowserConsent(): void {
    if (this.snapshot.needsBrowserConsent) {
      this.emit({ needsBrowserConsent: false });
    }
  }

  /** User explicitly accepted Browser speech fallback. */
  acceptBrowserAndStart(): void {
    if (this.options.disabled || this.snapshot.status !== "idle") return;
    this.emit({ browserConsent: true, needsBrowserConsent: false, error: null });
    this.startBrowser();
  }

  /** Starts dictation in Local Whisper mode when available, otherwise prompts for Browser speech consent. */
  start(): void {
    if (this.options.disabled) return;
    if (this.snapshot.status !== "idle") return;

    const browserAvailable = this.hasBrowserSpeech();
    if (this.snapshot.voiceStatus.localAvailable && this.options.client) {
      this.startLocal();
      return;
    }

    if (browserAvailable) {
      if (!this.snapshot.browserConsent) {
        this.emit({
          browserAvailable: true,
          needsBrowserConsent: true,
          error: null,
        });
        return;
      }
      this.startBrowser();
      return;
    }

    const msg = this.snapshot.voiceStatus.engine
      ? "Local Whisper was found, but TI_WHISPER_MODEL is not set. Browser speech is also unavailable."
      : "Speech-to-text is unavailable in this runtime. Set TI_WHISPER_BIN and TI_WHISPER_MODEL for Local Whisper.";
    this.emit({
      browserAvailable: false,
      needsBrowserConsent: false,
      error: msg,
    });
  }

  toggle(): void {
    if (this.snapshot.status === "recording") {
      this.stopAndInsert();
    } else if (this.snapshot.status === "idle") {
      this.start();
    }
  }

  /** Stops an active recording and inserts its transcript into the originating chat. */
  stopAndInsert(): void {
    if (this.snapshot.status !== "recording") return;

    if (this.snapshot.activeEngine === "local") {
      void this.finishLocal();
    } else if (this.snapshot.activeEngine === "browser") {
      this.finishBrowser();
    }
  }

  /** Cancels any active or pending dictation without inserting text. */
  cancel(): void {
    this.cancelInternal(true);
  }

  private isSessionValid(sessionId: number, originContext: string): boolean {
    return (
      this.mounted &&
      this.sessionSeq === sessionId &&
      this.contextKey === originContext &&
      !this.options.disabled
    );
  }

  private detachRecognition(): void {
    const rec = this.activeRecognition;
    this.activeRecognition = null;
    if (!rec) return;
    rec.onresult = null;
    rec.onerror = null;
    rec.onend = null;
    try {
      rec.abort();
    } catch {
      // ignore
    }
  }

  private cancelInternal(notify: boolean): void {
    this.sessionSeq += 1;
    const capture = this.activeCapture;
    this.activeCapture = null;
    if (capture) {
      try {
        capture.cancel();
      } catch {
        // ignore
      }
    }
    const stopping = this.stoppingCapture;
    this.stoppingCapture = null;
    if (stopping) {
      try {
        stopping.cancel();
      } catch {
        // ignore
      }
    }
    this.detachRecognition();
    this.activeBrowserFinals = [];
    this.activeBrowserInterim = "";
    this.activeBrowserCommitted = false;

    const changed =
      this.snapshot.status !== "idle" ||
      this.snapshot.activeEngine !== null ||
      this.snapshot.interimText !== "" ||
      this.snapshot.needsBrowserConsent ||
      this.snapshot.error !== null;

    if (notify && changed) {
      this.emit({
        status: "idle",
        activeEngine: null,
        interimText: "",
        needsBrowserConsent: false,
        error: null,
      });
    } else if (!notify && changed) {
      this.snapshot = {
        ...this.snapshot,
        status: "idle",
        activeEngine: null,
        engineLabel: null,
        interimText: "",
        needsBrowserConsent: false,
        error: null,
      };
    }
  }

  private startLocal(): void {
    const sessionId = ++this.sessionSeq;
    const originContext = this.contextKey;
    const factory = this.options.captureFactory ?? captureMicrophoneWav;

    this.emit({
      status: "starting",
      activeEngine: "local",
      interimText: "",
      needsBrowserConsent: false,
      error: null,
    });

    void factory()
      .then((session) => {
        if (!this.isSessionValid(sessionId, originContext)) {
          // Stale capture (chat switched, cancelled, or unmounted while awaiting getUserMedia).
          session.cancel();
          return;
        }
        this.activeCapture = session;
        this.emit({
          status: "recording",
          activeEngine: "local",
          error: null,
        });
      })
      .catch((err: unknown) => {
        if (!this.isSessionValid(sessionId, originContext)) return;
        this.emit({
          status: "idle",
          activeEngine: null,
          interimText: "",
          error: formatVoiceError(err),
        });
      });
  }

  private async finishLocal(): Promise<void> {
    const sessionId = this.sessionSeq;
    const originContext = this.contextKey;
    const capture = this.activeCapture;
    const client = this.options.client;
    this.activeCapture = null;

    if (!capture || !client) {
      this.cancelInternal(true);
      return;
    }

    this.stoppingCapture = capture;
    this.emit({
      status: "transcribing",
      activeEngine: "local",
      error: null,
    });

    try {
      const wavBase64 = await capture.stop();
      if (this.stoppingCapture === capture) this.stoppingCapture = null;
      if (!this.isSessionValid(sessionId, originContext)) return;

      const result = await client.transcribeAudio(wavBase64, this.options.language ?? null);
      if (!this.isSessionValid(sessionId, originContext)) return;

      const cleaned = sanitizeTranscript(result.text).trim();
      this.emit({
        status: "idle",
        activeEngine: null,
        interimText: "",
        error: cleaned ? null : "No speech was detected. Try dictating again.",
      });
      if (cleaned) {
        this.options.onTranscript(cleaned, originContext);
      }
    } catch (err: unknown) {
      if (this.stoppingCapture === capture) this.stoppingCapture = null;
      if (!this.isSessionValid(sessionId, originContext)) return;
      this.emit({
        status: "idle",
        activeEngine: null,
        interimText: "",
        error: formatVoiceError(err),
      });
    }
  }

  private startBrowser(): void {
    this.detachRecognition();
    const sessionId = ++this.sessionSeq;
    const originContext = this.contextKey;

    const ctor = getSpeechRecognitionCtor();
    let rec: SpeechRecognitionLike | null;
    try {
      rec = this.options.recognitionFactory
        ? this.options.recognitionFactory()
        : ctor
          ? new ctor()
          : null;
    } catch (err: unknown) {
      this.emit({
        status: "idle",
        activeEngine: null,
        error: formatVoiceError(err),
      });
      return;
    }

    if (!rec) {
      this.emit({
        status: "idle",
        activeEngine: null,
        browserAvailable: false,
        error: "Browser speech recognition is unavailable in this runtime.",
      });
      return;
    }

    rec.continuous = true;
    rec.interimResults = true;
    if (this.options.language) {
      rec.lang = this.options.language;
    }

    this.activeRecognition = rec;
    this.activeBrowserFinals = [];
    this.activeBrowserInterim = "";
    this.activeBrowserCommitted = false;

    rec.onresult = (event: SpeechRecognitionEventLike) => {
      if (!this.isSessionValid(sessionId, originContext)) return;
      const finals: string[] = [];
      let interim = "";
      for (let i = 0; i < event.results.length; i++) {
        const result = event.results[i];
        const alt = result?.[0];
        const piece = sanitizeTranscript(alt?.transcript ?? "").trim();
        if (!piece) continue;
        if (result?.isFinal) finals.push(piece);
        else interim = interim ? `${interim} ${piece}` : piece;
      }
      this.activeBrowserFinals = finals;
      this.activeBrowserInterim = interim;
      const preview = [...finals, interim].filter(Boolean).join(" ").trim();
      this.emit({ interimText: preview });
    };

    rec.onerror = (event: SpeechRecognitionErrorEventLike) => {
      if (!this.isSessionValid(sessionId, originContext)) return;
      const current = this.activeRecognition;
      this.activeRecognition = null;
      if (current) {
        current.onresult = null;
        current.onerror = null;
        current.onend = null;
        try {
          current.abort();
        } catch {
          // ignore
        }
      }
      this.activeBrowserCommitted = true;
      const message = formatSpeechRecognitionError(event.error);
      this.emit({
        status: "idle",
        activeEngine: null,
        interimText: "",
        error: message,
      });
    };

    rec.onend = () => {
      rec.onresult = null;
      rec.onerror = null;
      rec.onend = null;
      if (!this.isSessionValid(sessionId, originContext)) return;
      if (this.activeBrowserCommitted) return;
      this.commitBrowserTranscript(originContext, false);
    };

    this.emit({
      status: "recording",
      activeEngine: "browser",
      interimText: "",
      needsBrowserConsent: false,
      error: null,
    });

    try {
      rec.start();
    } catch (err: unknown) {
      this.detachRecognition();
      this.emit({
        status: "idle",
        activeEngine: null,
        interimText: "",
        error: formatVoiceError(err),
      });
    }
  }

  private finishBrowser(): void {
    const originContext = this.contextKey;
    const rec = this.activeRecognition;
    this.activeRecognition = null;
    if (rec) {
      rec.onresult = null;
      rec.onerror = null;
      rec.onend = null;
      try {
        rec.stop();
      } catch {
        // ignore
      }
    }
    this.commitBrowserTranscript(originContext, true);
  }

  private commitBrowserTranscript(originContext: string, userStopped: boolean): void {
    if (this.activeBrowserCommitted) return;
    this.activeBrowserCommitted = true;
    const combined = [...this.activeBrowserFinals, this.activeBrowserInterim]
      .filter(Boolean)
      .join(" ")
      .trim();
    const cleaned = sanitizeTranscript(combined).trim();
    this.activeBrowserFinals = [];
    this.activeBrowserInterim = "";
    const rec = this.activeRecognition;
    this.activeRecognition = null;
    if (rec) {
      rec.onresult = null;
      rec.onerror = null;
      rec.onend = null;
      try {
        rec.stop();
      } catch {
        // ignore
      }
    }

    this.emit({
      status: "idle",
      activeEngine: null,
      interimText: "",
      error: !cleaned && userStopped ? "No speech was detected. Try dictating again." : null,
    });

    if (cleaned && this.contextKey === originContext && !this.options.disabled) {
      this.options.onTranscript(cleaned, originContext);
    }
  }
}

export interface UseSpeechToTextOptions {
  client?: CoreClient | null;
  chatId?: string;
  projectId?: string;
  disabled?: boolean;
  language?: string | null;
  onTranscript(text: string, originContextKey: string): void;
  captureFactory?: AudioCaptureFactory;
  recognitionFactory?: () => SpeechRecognitionLike | null;
}

export interface UseSpeechToTextResult extends SpeechSnapshot {
  start(): void;
  toggle(): void;
  stopAndInsert(): void;
  cancel(): void;
  acceptBrowserAndStart(): void;
  dismissBrowserConsent(): void;
  clearError(): void;
}

/**
 * React hook wrapping `SpeechController` with StrictMode-safe lifecycle,
 * synchronous active-chat locking, and zero leaked hardware tracks.
 */
export function useSpeechToText({
  client = null,
  chatId,
  projectId,
  disabled = false,
  language = null,
  onTranscript,
  captureFactory,
  recognitionFactory,
}: UseSpeechToTextOptions): UseSpeechToTextResult {
  const contextKey = `${projectId ?? ""}::${chatId ?? ""}`;
  const [controller] = useState(
    () =>
      new SpeechController({
        client,
        language,
        disabled,
        onTranscript,
        captureFactory,
        recognitionFactory,
      }),
  );

  const snapshot = useSyncExternalStore(
    controller.subscribe,
    controller.getSnapshot,
    controller.getSnapshot,
  );

  // Sync latest callbacks/client/disabled synchronously on commit.
  useLayoutEffect(() => {
    controller.setOptions({
      client,
      language,
      disabled,
      onTranscript,
      captureFactory,
      recognitionFactory,
    });
  }, [controller, client, language, disabled, onTranscript, captureFactory, recognitionFactory]);

  // Synchronous active-chat/project lock on commit: aborts dictation before any late microtask resolves.
  useLayoutEffect(() => {
    controller.setContext(contextKey);
  }, [controller, contextKey]);

  // StrictMode-safe mount/unmount track & listener cleanup.
  useEffect(() => {
    controller.mount();
    return () => {
      controller.unmount();
    };
  }, [controller]);

  // Probe local Whisper status when client attaches or changes.
  useEffect(() => {
    void controller.refreshVoiceStatus(client);
  }, [controller, client]);

  return {
    ...snapshot,
    start: () => controller.start(),
    toggle: () => controller.toggle(),
    stopAndInsert: () => controller.stopAndInsert(),
    cancel: () => controller.cancel(),
    acceptBrowserAndStart: () => controller.acceptBrowserAndStart(),
    dismissBrowserConsent: () => controller.dismissBrowserConsent(),
    clearError: () => controller.clearError(),
  };
}
