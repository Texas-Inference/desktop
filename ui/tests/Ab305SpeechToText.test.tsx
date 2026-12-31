import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Composer } from "../src/components/Composer";
import {
  CoreError,
  type CoreClient,
  type TranscriptResult,
  type VoiceStatus,
} from "../src/core/client";
import { fixtureClient } from "../src/core/fixtureClient";
import {
  SpeechController,
  encodePcm16Wav,
  pcmChunksToWavBase64,
  sanitizeTranscript,
  stitchTranscript,
  type AudioCaptureSession,
  type SpeechRecognitionErrorEventLike,
  type SpeechRecognitionEventLike,
  type SpeechRecognitionLike,
  type SpeechRecognitionResultLike,
} from "../src/lib/speech";
import type { Timeline } from "../src/core/timeline";

const EMPTY_TIMELINE: Timeline = {
  description: "voice test",
  projects: [],
  chats: [],
  activeChatId: "",
  files: {},
  snapshots: {},
  trees: {},
  steps: [],
};

interface Deferred<T> {
  promise: Promise<T>;
  resolve(value: T): void;
  reject(err: unknown): void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface TrackSpy {
  id: number;
  stopped: boolean;
  stop: ReturnType<typeof vi.fn>;
}

interface AudioContextSpy {
  id: number;
  closed: boolean;
  sampleRate: number;
  emitPcm(samples: Float32Array): void;
}

class MockSpeechRecognition implements SpeechRecognitionLike {
  continuous = false;
  interimResults = false;
  lang = "";
  onresult: ((event: SpeechRecognitionEventLike) => void) | null = null;
  onerror: ((event: SpeechRecognitionErrorEventLike) => void) | null = null;
  onend: (() => void) | null = null;
  started = false;
  stopped = false;
  aborted = false;

  start(): void {
    this.started = true;
  }

  stop(): void {
    this.stopped = true;
  }

  abort(): void {
    this.aborted = true;
  }

  emitResults(items: Array<{ transcript: string; isFinal: boolean }>): void {
    const results: Record<number, SpeechRecognitionResultLike> & { length: number } = {
      length: items.length,
    };
    items.forEach((item, idx) => {
      results[idx] = {
        isFinal: item.isFinal,
        length: 1,
        0: { transcript: item.transcript },
      };
    });
    this.onresult?.({ resultIndex: 0, results });
  }

  emitError(code: string): void {
    this.onerror?.({ error: code });
  }

  emitEnd(): void {
    this.onend?.();
  }
}

/** Installs tracked getUserMedia + AudioContext mocks on globalThis for end-to-end WAV tests. */
function installMediaMocks(options?: { delayGetUserMedia?: boolean; rejectGetUserMedia?: Error }) {
  const tracks: TrackSpy[] = [];
  const audioContexts: AudioContextSpy[] = [];
  const pendingStreams: Array<Deferred<MediaStream>> = [];
  let seq = 0;

  const originalMediaDevices = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  const g = globalThis as Record<string, unknown>;
  const originalAudioContext = g.AudioContext;

  const makeStream = (): MediaStream => {
    const track: TrackSpy = {
      id: ++seq,
      stopped: false,
      stop: vi.fn(),
    };
    track.stop.mockImplementation(() => {
      track.stopped = true;
    });
    tracks.push(track);
    return {
      getTracks: () => [track as unknown as MediaStreamTrack],
    } as unknown as MediaStream;
  };

  const getUserMedia = vi.fn(async () => {
    if (options?.rejectGetUserMedia) {
      throw options.rejectGetUserMedia;
    }
    if (options?.delayGetUserMedia) {
      const d = deferred<MediaStream>();
      pendingStreams.push(d);
      return d.promise;
    }
    return makeStream();
  });

  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: { getUserMedia },
  });

  class FakeAudioContext {
    sampleRate = 48_000;
    state: AudioContextState = "running";
    destination = {} as AudioDestinationNode;
    private processorCallback: ((ev: AudioProcessingEvent) => void) | null = null;
    private spy: AudioContextSpy;

    constructor() {
      this.spy = {
        id: ++seq,
        closed: false,
        sampleRate: this.sampleRate,
        emitPcm: (samples: Float32Array) => {
          this.processorCallback?.({
            inputBuffer: {
              getChannelData: () => samples,
            },
          } as unknown as AudioProcessingEvent);
        },
      };
      audioContexts.push(this.spy);
    }

    createMediaStreamSource(): MediaStreamAudioSourceNode {
      return {
        connect: vi.fn(),
        disconnect: vi.fn(),
      } as unknown as MediaStreamAudioSourceNode;
    }

    createScriptProcessor(): ScriptProcessorNode {
      const setCallback = (fn: ((ev: AudioProcessingEvent) => void) | null) => {
        this.processorCallback = fn;
      };
      const getCallback = () => this.processorCallback;
      const node = {
        connect: vi.fn(),
        disconnect: vi.fn(),
        set onaudioprocess(fn: ((ev: AudioProcessingEvent) => void) | null) {
          setCallback(fn);
        },
        get onaudioprocess() {
          return getCallback();
        },
      };
      return node as unknown as ScriptProcessorNode;
    }

    createGain(): GainNode {
      return {
        gain: { value: 1 },
        connect: vi.fn(),
        disconnect: vi.fn(),
      } as unknown as GainNode;
    }

    close = vi.fn(async () => {
      this.state = "closed";
      this.spy.closed = true;
    });
  }

  g.AudioContext = FakeAudioContext;

  const restore = () => {
    if (originalMediaDevices) {
      Object.defineProperty(navigator, "mediaDevices", originalMediaDevices);
    } else {
      delete (navigator as unknown as Record<string, unknown>).mediaDevices;
    }
    if (originalAudioContext === undefined) {
      delete g.AudioContext;
    } else {
      g.AudioContext = originalAudioContext;
    }
  };

  return {
    tracks,
    audioContexts,
    pendingStreams,
    getUserMedia,
    makeStream,
    restore,
  };
}

function makeLocalVoiceClient(
  transcribe: (wavBase64: string, language?: string | null) => Promise<TranscriptResult>,
  status: VoiceStatus = {
    localAvailable: true,
    engine: "whisper-cli",
    modelConfigured: true,
  },
): CoreClient & { voiceStatusSpy: ReturnType<typeof vi.fn> } {
  const base = fixtureClient(EMPTY_TIMELINE, {
    voice: { status, transcribe },
  });
  const voiceStatusSpy = vi.fn(() => base.voiceStatus());
  return {
    ...base,
    voiceStatus: voiceStatusSpy,
    voiceStatusSpy,
  };
}

function decodeBase64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
  return out;
}

function hasDisallowedControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    const bad =
      (code >= 0 && code <= 0x08) ||
      code === 0x0b ||
      code === 0x0c ||
      (code >= 0x0e && code <= 0x1f) ||
      code === 0x7f;
    if (bad) return true;
  }
  return false;
}

/** Deterministic Mulberry32 PRNG for reproducible chaos fuzzing. */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const cleanups: Array<() => void> = [];

afterEach(() => {
  cleanup();
  while (cleanups.length > 0) {
    cleanups.pop()?.();
  }
  const g = globalThis as Record<string, unknown>;
  delete g.SpeechRecognition;
  delete g.webkitSpeechRecognition;
});

describe("AB-305: WAV encoder & transcript stitcher", () => {
  it("encodes valid RIFF/WAVE 16kHz mono PCM16 payloads", () => {
    const samples = new Float32Array(4800);
    for (let i = 0; i < samples.length; i++) {
      samples[i] = Math.sin((2 * Math.PI * 440 * i) / 48_000);
    }
    const b64 = pcmChunksToWavBase64([samples], 48_000);
    const bytes = decodeBase64ToBytes(b64);
    const ascii = (start: number, end: number) => String.fromCharCode(...bytes.slice(start, end));
    const view = new DataView(bytes.buffer);

    expect(ascii(0, 4)).toBe("RIFF");
    expect(ascii(8, 12)).toBe("WAVE");
    expect(ascii(12, 16)).toBe("fmt ");
    expect(view.getUint16(20, true)).toBe(1); // PCM
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(16_000); // downsampled 16 kHz
    expect(view.getUint16(34, true)).toBe(16); // 16-bit
    expect(ascii(36, 40)).toBe("data");
    expect(view.getUint32(40, true)).toBe(3200); // 1600 samples * 2 bytes
    expect(bytes.byteLength).toBe(44 + 3200);
  });

  it("stitches transcripts with punctuation, Unicode, RTL, and strips control chars", () => {
    expect(stitchTranscript("Hello", "world")).toEqual({ text: "Hello world", caret: 11 });
    expect(stitchTranscript("Hello", ", world!")).toEqual({ text: "Hello, world!", caret: 13 });
    expect(stitchTranscript("Start end", "middle", 5)).toEqual({
      text: "Start middle end",
      caret: 12,
    });

    const longEdge =
      "Shipping AB-305 desktop dictation with Unicode 🚀 日本語 and RTL مرحبا بالعالم\u0000\u0007\u001b today.";
    expect(longEdge.length).toBeGreaterThan(52);
    const cleaned = sanitizeTranscript(longEdge);
    expect(hasDisallowedControlChars(cleaned)).toBe(false);
    expect(cleaned).toContain("🚀 日本語");
    expect(cleaned).toContain("مرحبا بالعالم");

    const stitched = stitchTranscript("Context:", longEdge);
    expect(stitched.text).toBe(
      "Context: Shipping AB-305 desktop dictation with Unicode 🚀 日本語 and RTL مرحبا بالعالم today.",
    );
  });

  it("produces deterministic PCM16 bytes from encodePcm16Wav", () => {
    const wav = encodePcm16Wav(new Float32Array([0, 1, -1]), 16_000);
    const view = new DataView(wav.buffer);
    expect(view.getInt16(44, true)).toBe(0);
    expect(view.getInt16(46, true)).toBe(32767);
    expect(view.getInt16(48, true)).toBe(-32768);
  });
});

describe("AB-305: Local Whisper End-to-End Flow", () => {
  it("records WAV via AudioContext, invokes transcribe_audio IPC, stops tracks immediately, and stitches transcript", async () => {
    const media = installMediaMocks();
    cleanups.push(media.restore);

    const ipcDeferred = deferred<TranscriptResult>();
    const receivedWavs: string[] = [];
    const client = makeLocalVoiceClient(async (wavBase64) => {
      receivedWavs.push(wavBase64);
      return ipcDeferred.promise;
    });

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        speechLanguage="en-US"
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.change(box, { target: { value: "Existing note:" } });

    // Wait for initial voiceStatus probe to settle.
    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    // Start via keyboard shortcut Cmd+Shift+M.
    fireEvent.keyDown(box, { key: "M", metaKey: true, shiftKey: true });

    await waitFor(() => {
      expect(screen.getByText("Listening...")).toBeInTheDocument();
    });
    expect(screen.getByText("Local Whisper")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Stop dictation" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // Feed real PCM frames through the AudioContext ScriptProcessor.
    media.audioContexts[0]?.emitPcm(new Float32Array(2048).fill(0.25));

    // Stop & insert: tracks and AudioContext must close IMMEDIATELY even while IPC is still pending.
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));

    await waitFor(() => {
      expect(screen.getByText("Transcribing...")).toBeInTheDocument();
    });
    expect(media.tracks).toHaveLength(1);
    expect(media.tracks[0]?.stopped).toBe(true);
    expect(media.audioContexts[0]?.closed).toBe(true);
    expect(receivedWavs).toHaveLength(1);

    // Verify the WAV sent across IPC has a real RIFF/WAVE header.
    const wavBytes = decodeBase64ToBytes(receivedWavs[0] ?? "");
    expect(String.fromCharCode(...wavBytes.slice(0, 4))).toBe("RIFF");
    expect(String.fromCharCode(...wavBytes.slice(8, 12))).toBe("WAVE");

    // Resolve slow local Whisper IPC.
    await act(async () => {
      ipcDeferred.resolve({
        text: "ship local voice dictation\u0007 today!",
        engine: "local_whisper",
        durationMs: 42,
      });
    });

    await waitFor(() => {
      expect(box).toHaveValue("Existing note: ship local voice dictation today!");
    });
    expect(screen.queryByTestId("voice-dictation-bar")).toBeNull();
  });

  it("recovers cleanly from IPC failure and mic permission denial with role=alert", async () => {
    const media = installMediaMocks({
      rejectGetUserMedia: Object.assign(new Error("denied"), { name: "NotAllowedError" }),
    });
    cleanups.push(media.restore);

    const client = makeLocalVoiceClient(async () => {
      throw new CoreError("stt_failed", "whisper crashed");
    });

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/Microphone permission was denied/i);
    });

    fireEvent.click(screen.getByRole("button", { name: "Dismiss voice error" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("recovers cleanly when transcribe_audio rejects after recording", async () => {
    const media = installMediaMocks();
    cleanups.push(media.restore);

    let attempt = 0;
    const client = makeLocalVoiceClient(async () => {
      attempt += 1;
      if (attempt === 1) {
        throw new CoreError("stt_timeout", "Local transcription timed out.");
      }
      return { text: "recovered cleanly", engine: "local_whisper", durationMs: 12 };
    });

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/timed out/i);
    });

    // Second attempt succeeds cleanly.
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));

    await waitFor(() => {
      expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("recovered cleanly");
    });
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("AB-305: Browser Web Speech API Fallback & Privacy Gate", () => {
  it("requires explicit user opt-in before using Browser speech and stitches interim/final + punctuation", async () => {
    const instances: MockSpeechRecognition[] = [];
    const g = globalThis as Record<string, unknown>;
    g.webkitSpeechRecognition = class extends MockSpeechRecognition {
      constructor() {
        super();
        instances.push(this);
      }
    };

    const client = fixtureClient(EMPTY_TIMELINE); // localAvailable: false

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.change(box, { target: { value: "Hello" } });

    // Clicking mic must NOT silently start browser speech!
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    expect(instances).toHaveLength(0);
    expect(screen.getByTestId("voice-browser-consent")).toBeInTheDocument();

    // Explicit opt-in starts Browser speech clearly labeled "Browser speech".
    fireEvent.click(screen.getByRole("button", { name: "Use Browser speech" }));
    expect(instances).toHaveLength(1);
    expect(instances[0]?.started).toBe(true);
    expect(screen.getByText("Browser speech")).toBeInTheDocument();
    expect(screen.queryByText("Local Whisper")).toBeNull();

    // Live interim preview renders cleanly.
    act(() => {
      instances[0]?.emitResults([
        { transcript: ", check the build", isFinal: true },
        { transcript: "status right now", isFinal: false },
      ]);
    });
    expect(screen.getByText(", check the build status right now")).toBeInTheDocument();

    // Stop & insert commits final + punctuation cleanly without wiping existing draft.
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));
    expect(box).toHaveValue("Hello, check the build status right now");
    expect(instances[0]?.stopped).toBe(true);
    expect(instances[0]?.onresult).toBeNull();
  });

  it("handles not-allowed, no-speech, audio-capture, and network errors cleanly", () => {
    const instances: MockSpeechRecognition[] = [];
    const client = fixtureClient(EMPTY_TIMELINE);

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        recognitionFactory={() => {
          const rec = new MockSpeechRecognition();
          instances.push(rec);
          return rec;
        }}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    fireEvent.click(screen.getByRole("button", { name: "Use Browser speech" }));

    const cases: Array<[string, RegExp]> = [
      ["not-allowed", /permission was denied/i],
      ["no-speech", /No speech was detected/i],
      ["audio-capture", /audio capture failed/i],
      ["network", /network error/i],
    ];

    for (const [code, pattern] of cases) {
      const current = instances[instances.length - 1];
      expect(current).toBeDefined();
      act(() => {
        current?.emitError(code);
      });
      expect(screen.getByRole("alert")).toHaveTextContent(pattern);
      expect(current?.onresult).toBeNull();
      expect(current?.onerror).toBeNull();
      expect(current?.onend).toBeNull();

      // Restart for next error check (consent already granted).
      fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    }
  });

  it("shows alert when neither Local Whisper nor Browser speech is available", () => {
    const client = fixtureClient(EMPTY_TIMELINE);
    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/Speech-to-text is unavailable/i);
  });
});

describe("AB-305: Cross-Chat Lock, StrictMode Cleanup, and Edge Cases", () => {
  it("aborts recording on chat switch and drops late-resolving IPC transcript so Chat B is 100% untouched", async () => {
    const media = installMediaMocks();
    cleanups.push(media.restore);

    const lateIpc = deferred<TranscriptResult>();
    const client = makeLocalVoiceClient(() => lateIpc.promise);

    const { rerender } = render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.change(box, { target: { value: "Secret draft A" } });

    // Pre-populate Chat B's draft, then switch back to Chat A.
    rerender(
      <Composer
        chatId="chat-b"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    fireEvent.change(box, { target: { value: "Untouched draft B" } });

    rerender(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    expect(box).toHaveValue("Secret draft A");

    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    // Start local dictation in Chat A and kick off IPC transcription.
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));
    await waitFor(() => expect(screen.getByText("Transcribing...")).toBeInTheDocument());

    // Switch to Chat B BEFORE transcribe_audio IPC resolves!
    rerender(
      <Composer
        chatId="chat-b"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    expect(box).toHaveValue("Untouched draft B");
    expect(screen.queryByTestId("voice-dictation-bar")).toBeNull();

    // Late IPC resolves for Chat A -> MUST BE DROPPED!
    await act(async () => {
      lateIpc.resolve({
        text: "CONFIDENTIAL WORDS FROM CHAT A",
        engine: "local_whisper",
        durationMs: 120,
      });
    });

    expect(box).toHaveValue("Untouched draft B");
    expect(media.tracks.every((t) => t.stopped)).toBe(true);
  });

  it("aborts active recording on project switch and stops every MediaStream track", async () => {
    const media = installMediaMocks();
    cleanups.push(media.restore);
    const client = makeLocalVoiceClient(async () => ({
      text: "should never insert",
      engine: "local_whisper",
      durationMs: 5,
    }));

    const { rerender } = render(
      <Composer
        chatId="chat-1"
        projectId="proj-alpha"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    expect(media.tracks).toHaveLength(1);
    expect(media.tracks[0]?.stopped).toBe(false);

    // Switch project while actively recording!
    rerender(
      <Composer
        chatId="chat-1"
        projectId="proj-beta"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    expect(screen.queryByTestId("voice-dictation-bar")).toBeNull();
    expect(media.tracks[0]?.stopped).toBe(true);
    expect(media.audioContexts[0]?.closed).toBe(true);
  });

  it("handles rapid double-clicks, disabled mid-recording, busy composer, and StrictMode unmount with 0 leaked tracks", async () => {
    const media = installMediaMocks({ delayGetUserMedia: true });
    cleanups.push(media.restore);
    const client = makeLocalVoiceClient(async () => ({
      text: "dictated while busy",
      engine: "local_whisper",
      durationMs: 10,
    }));

    const { rerender, unmount } = render(
      <StrictMode>
        <Composer
          chatId="chat-a"
          projectId="proj-1"
          client={client}
          running
          onSend={vi.fn()}
          onStop={vi.fn()}
        />
      </StrictMode>,
    );

    await waitFor(() => {
      expect(client.voiceStatusSpy).toHaveBeenCalled();
    });

    // Rapid double-click while getUserMedia is pending -> only 1 getUserMedia call!
    const mic = screen.getByRole("button", { name: "Dictate message" });
    fireEvent.click(mic);
    fireEvent.click(mic);
    expect(media.getUserMedia).toHaveBeenCalledTimes(1);

    // Resolve first stream while composer is busy (`running=true`) -> works cleanly.
    await act(async () => {
      media.pendingStreams[0]?.resolve(media.makeStream());
    });
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());

    // Disable composer mid-recording -> must immediately abort and stop track!
    rerender(
      <StrictMode>
        <Composer
          chatId="chat-a"
          projectId="proj-1"
          client={client}
          disabled
          running={false}
          onSend={vi.fn()}
          onStop={vi.fn()}
        />
      </StrictMode>,
    );
    expect(media.tracks[0]?.stopped).toBe(true);
    expect(screen.queryByTestId("voice-dictation-bar")).toBeNull();

    // Re-enable, start a second recording while getUserMedia is pending, then UNMOUNT before it resolves!
    rerender(
      <StrictMode>
        <Composer
          chatId="chat-a"
          projectId="proj-1"
          client={client}
          disabled={false}
          running={false}
          onSend={vi.fn()}
          onStop={vi.fn()}
        />
      </StrictMode>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    expect(media.pendingStreams).toHaveLength(2);

    unmount();

    // Resolving getUserMedia AFTER unmount must IMMEDIATELY stop the newly resolved track!
    await act(async () => {
      media.pendingStreams[1]?.resolve(media.makeStream());
    });
    expect(media.tracks).toHaveLength(2);
    expect(media.tracks.every((t) => t.stopped)).toBe(true);
    expect(media.audioContexts.every((ctx) => ctx.closed)).toBe(true);
  });

  it("aborts Browser speech on chat switch and drops late recognition events", () => {
    const instances: MockSpeechRecognition[] = [];
    const client = fixtureClient(EMPTY_TIMELINE);

    const { rerender } = render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        recognitionFactory={() => {
          const rec = new MockSpeechRecognition();
          instances.push(rec);
          return rec;
        }}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    fireEvent.click(screen.getByRole("button", { name: "Use Browser speech" }));

    const rec = instances[0];
    expect(rec).toBeDefined();
    act(() => {
      rec?.emitResults([{ transcript: "chat a private speech", isFinal: true }]);
    });
    expect(screen.getByText("chat a private speech")).toBeInTheDocument();

    // Switch to Chat B mid-dictation!
    rerender(
      <Composer
        chatId="chat-b"
        projectId="proj-1"
        client={client}
        recognitionFactory={() => {
          const next = new MockSpeechRecognition();
          instances.push(next);
          return next;
        }}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );

    expect(rec?.aborted).toBe(true);
    expect(rec?.onresult).toBeNull();
    expect(rec?.onend).toBeNull();
    // Even if old object tries to emit after abort, Chat B remains completely empty.
    act(() => {
      rec?.emitResults([{ transcript: "late bleed", isFinal: true }]);
      rec?.emitEnd();
    });
    expect(box).toHaveValue("");
  });

  it("stops tracks when MediaRecorder.start throws and rejects non-WAV blobs cleanly", async () => {
    const media = installMediaMocks();
    cleanups.push(media.restore);
    const g = globalThis as Record<string, unknown>;
    const originalMediaRecorder = g.MediaRecorder;
    // Remove AudioContext so captureMicrophoneWav uses the MediaRecorder fallback.
    delete g.AudioContext;
    delete g.webkitAudioContext;
    cleanups.push(() => {
      if (originalMediaRecorder === undefined) delete g.MediaRecorder;
      else g.MediaRecorder = originalMediaRecorder;
    });

    // 1) MediaRecorder.start() throws -> tracks MUST still be stopped immediately.
    class ThrowingMediaRecorder {
      state = "inactive";
      ondataavailable: ((ev: BlobEvent) => void) | null = null;
      onstop: (() => void) | null = null;
      onerror: (() => void) | null = null;
      start(): void {
        throw new Error("recorder start failed");
      }
      stop(): void {
        this.state = "inactive";
      }
    }
    g.MediaRecorder = ThrowingMediaRecorder;

    const client = makeLocalVoiceClient(async () => ({
      text: "should not be called",
      engine: "local_whisper",
      durationMs: 1,
    }));

    render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    await waitFor(() => expect(client.voiceStatusSpy).toHaveBeenCalled());

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/recorder start failed/i);
    });
    expect(media.tracks).toHaveLength(1);
    expect(media.tracks[0]?.stopped).toBe(true);

    // 2) MediaRecorder emits WebM/Opus (non-WAV) bytes -> must reject with audio_invalid, never send blank WAV.
    class WebmMediaRecorder {
      state = "inactive";
      ondataavailable: ((ev: BlobEvent) => void) | null = null;
      onstop: (() => void) | null = null;
      onerror: (() => void) | null = null;
      start(): void {
        this.state = "recording";
      }
      stop(): void {
        this.state = "inactive";
        const webmBytes = new Uint8Array(64);
        webmBytes.set([0x1a, 0x45, 0xdf, 0xa3]);
        const blob = {
          size: webmBytes.byteLength,
          arrayBuffer: async () => webmBytes.buffer,
        } as unknown as Blob;
        this.ondataavailable?.({ data: blob } as BlobEvent);
        this.onstop?.();
      }
    }
    g.MediaRecorder = WebmMediaRecorder;

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/invalid/i);
    });
    expect(media.tracks).toHaveLength(2);
    expect(media.tracks.every((t) => t.stopped)).toBe(true);
    expect(client.calls?.filter((c) => c.command === "transcribe_audio")).toHaveLength(0);
  });

  it("cancels capture mid-stop on chat switch, guards acceptBrowserAndStart re-entrancy, and aborts on rec.onerror", async () => {
    // 1) Chat switch while capture.stop() is awaiting -> must call capture.cancel() immediately.
    const stopDeferred = deferred<string>();
    const cancelSpy = vi.fn();
    const transcribeSpy = vi.fn(async () => ({
      text: "must never run",
      engine: "local_whisper",
      durationMs: 1,
    }));
    const client = makeLocalVoiceClient(transcribeSpy);

    const { rerender } = render(
      <Composer
        chatId="chat-a"
        projectId="proj-1"
        client={client}
        captureFactory={async () => ({
          stop: () => stopDeferred.promise,
          cancel: cancelSpy,
        })}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    await waitFor(() => expect(client.voiceStatusSpy).toHaveBeenCalled());

    fireEvent.click(screen.getByRole("button", { name: "Dictate message" }));
    await waitFor(() => expect(screen.getByText("Listening...")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Stop and insert" }));
    await waitFor(() => expect(screen.getByText("Transcribing...")).toBeInTheDocument());

    // Switch chat while capture.stop() is still pending!
    rerender(
      <Composer
        chatId="chat-b"
        projectId="proj-1"
        client={client}
        captureFactory={async () => ({
          stop: () => stopDeferred.promise,
          cancel: cancelSpy,
        })}
        running={false}
        onSend={vi.fn()}
        onStop={vi.fn()}
      />,
    );
    expect(cancelSpy).toHaveBeenCalledTimes(1);
    await act(async () => {
      stopDeferred.resolve(pcmChunksToWavBase64([new Float32Array(160)], 16_000));
    });
    expect(transcribeSpy).not.toHaveBeenCalled();

    // 2) acceptBrowserAndStart() re-entrancy creates only 1 recognition, and rec.onerror calls abort().
    const recs: MockSpeechRecognition[] = [];
    const ctrl = new SpeechController({
      client: fixtureClient(EMPTY_TIMELINE),
      disabled: false,
      onTranscript: vi.fn(),
      recognitionFactory: () => {
        const rec = new MockSpeechRecognition();
        recs.push(rec);
        return rec;
      },
    });
    ctrl.mount();
    ctrl.acceptBrowserAndStart();
    ctrl.acceptBrowserAndStart();
    expect(recs).toHaveLength(1);
    recs[0]?.emitError("no-speech");
    expect(recs[0]?.aborted).toBe(true);
    expect(recs[0]?.onresult).toBeNull();
    expect(recs[0]?.onerror).toBeNull();
    expect(recs[0]?.onend).toBeNull();
    ctrl.unmount();
  });
});

describe("AB-305: 200-Seed Deterministic Chaos Fuzzer", () => {
  it("passes 200/200 randomized chaos sequences with 0 leaked tracks, 0 uncaught errors, 0 leaked recognitions, and 0 cross-chat leaks", async () => {
    const contexts = ["proj-1::chat-a", "proj-1::chat-b", "proj-2::chat-c"];
    const browserErrors = ["not-allowed", "no-speech", "audio-capture", "network", "aborted"];
    const edgePhrases = [
      "ship it now",
      "Unicode 🚀 日本語 test",
      "RTL مرحبا بالعالم phrase",
      "ctrl\u0000\u0007\u001b stripped",
      "a very long fifty-two plus character engineering dictation payload for chaos verification",
    ];

    let totalTracksCreated = 0;
    let totalRecognitionsCreated = 0;

    for (let seed = 1; seed <= 200; seed++) {
      const rand = mulberry32(seed);
      const localMode = rand() < 0.6;
      const drafts: Record<string, string[]> = {
        "proj-1::chat-a": [],
        "proj-1::chat-b": [],
        "proj-2::chat-c": [],
      };
      let currentContext = contexts[0] ?? "proj-1::chat-a";
      let isDisabled = false;

      // Track every simulated hardware resource for leak verification.
      const tracks: Array<{ stopped: boolean }> = [];
      const pendingCaptures: Array<{
        deferred: Deferred<AudioCaptureSession>;
        track: { stopped: boolean };
        origin: string;
      }> = [];
      const pendingIpcs: Array<{
        deferred: Deferred<TranscriptResult>;
        origin: string;
        token: string;
      }> = [];
      const recognitions: Array<{ rec: MockSpeechRecognition; origin: string; token: string }> = [];

      let tokenSeq = 0;
      const client = makeLocalVoiceClient(
        async () => {
          const d = deferred<TranscriptResult>();
          const token = `[origin=${currentContext}#${++tokenSeq}]`;
          pendingIpcs.push({ deferred: d, origin: currentContext, token });
          return d.promise;
        },
        {
          localAvailable: localMode,
          engine: localMode ? "whisper-cli" : null,
          modelConfigured: localMode,
        },
      );

      const baseOptions = {
        client,
        onTranscript(text: string, originContextKey: string) {
          // Assert active-chat lock: controller must ONLY ever deliver to currentContext!
          expect(originContextKey).toBe(currentContext);
          // Assert zero cross-chat bleed: token tag embedded in transcript must match currentContext!
          const match = /\[origin=([^#\]]+)#/.exec(text);
          if (match) {
            expect(match[1]).toBe(currentContext);
          }
          // Assert control chars were stripped.
          expect(hasDisallowedControlChars(text)).toBe(false);
          drafts[currentContext]?.push(text);
        },
        captureFactory: () => {
          const track = { stopped: false };
          tracks.push(track);
          totalTracksCreated += 1;
          const d = deferred<AudioCaptureSession>();
          pendingCaptures.push({ deferred: d, track, origin: currentContext });
          return d.promise;
        },
        recognitionFactory: () => {
          const rec = new MockSpeechRecognition();
          const token = `[origin=${currentContext}#${++tokenSeq}]`;
          recognitions.push({ rec, origin: currentContext, token });
          totalRecognitionsCreated += 1;
          return rec;
        },
      };

      const controller = new SpeechController({
        ...baseOptions,
        disabled: isDisabled,
      });

      controller.mount();
      controller.setContext(currentContext);
      await controller.refreshVoiceStatus(client);

      const steps = 24;
      for (let step = 0; step < steps; step++) {
        const roll = rand();
        if (roll < 0.18) {
          // Start (and exercise acceptBrowserAndStart double-clicks when prompted).
          controller.start();
          if (controller.getSnapshot().needsBrowserConsent) {
            if (rand() < 0.8) {
              controller.acceptBrowserAndStart();
              if (rand() < 0.5) controller.acceptBrowserAndStart(); // re-entrancy stress
            } else {
              controller.dismissBrowserConsent();
            }
          }
        } else if (roll < 0.31 && pendingCaptures.length > 0) {
          const idx = Math.floor(rand() * pendingCaptures.length);
          const item = pendingCaptures.splice(idx, 1)[0];
          if (item) {
            if (rand() < 0.82) {
              item.deferred.resolve({
                async stop() {
                  item.track.stopped = true;
                  return pcmChunksToWavBase64([new Float32Array(320).fill(0.1)], 16_000);
                },
                cancel() {
                  item.track.stopped = true;
                },
              });
            } else {
              item.track.stopped = true;
              item.deferred.reject(
                Object.assign(new Error("mic denied"), { name: "NotAllowedError" }),
              );
            }
            await Promise.resolve();
          }
        } else if (roll < 0.44 && recognitions.length > 0) {
          const target = recognitions[Math.floor(rand() * recognitions.length)];
          if (target) {
            const phrase = edgePhrases[Math.floor(rand() * edgePhrases.length)] ?? "ok";
            if (rand() < 0.65) {
              target.rec.emitResults([
                { transcript: `${target.token} ${phrase}`, isFinal: rand() < 0.5 },
              ]);
            } else if (rand() < 0.85) {
              const errCode = browserErrors[Math.floor(rand() * browserErrors.length)] ?? "network";
              target.rec.emitError(errCode);
            } else {
              target.rec.emitEnd();
            }
          }
        } else if (roll < 0.58) {
          controller.stopAndInsert();
          await Promise.resolve();
        } else if (roll < 0.72 && pendingIpcs.length > 0) {
          const idx = Math.floor(rand() * pendingIpcs.length);
          const item = pendingIpcs.splice(idx, 1)[0];
          if (item) {
            const phrase = edgePhrases[Math.floor(rand() * edgePhrases.length)] ?? "ok";
            if (rand() < 0.8) {
              item.deferred.resolve({
                text: `${item.token} ${phrase}`,
                engine: "local_whisper",
                durationMs: 15,
              });
            } else {
              item.deferred.reject(new CoreError("stt_failed", "simulated failure"));
            }
            await Promise.resolve();
          }
        } else if (roll < 0.82) {
          // Switch active chat/project mid-flight!
          currentContext = contexts[Math.floor(rand() * contexts.length)] ?? "proj-1::chat-a";
          controller.setContext(currentContext);
        } else if (roll < 0.89) {
          // Flip disabled state mid-flight!
          isDisabled = !isDisabled;
          controller.setOptions({ ...baseOptions, disabled: isDisabled });
        } else if (roll < 0.95) {
          controller.cancel();
        } else {
          // Unmount & remount (StrictMode / view switch churn).
          controller.unmount();
          controller.mount();
          controller.setContext(currentContext);
        }
      }

      // Final unmount & flush all remaining late-resolving promises!
      controller.unmount();
      while (pendingCaptures.length > 0) {
        const item = pendingCaptures.pop();
        item?.deferred.resolve({
          async stop() {
            item.track.stopped = true;
            return pcmChunksToWavBase64([], 16_000);
          },
          cancel() {
            item.track.stopped = true;
          },
        });
      }
      while (pendingIpcs.length > 0) {
        const item = pendingIpcs.pop();
        item?.deferred.resolve({
          text: `${item.token} late after unmount`,
          engine: "local_whisper",
          durationMs: 5,
        });
      }
      // Flush microtasks thoroughly.
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();

      // Invariant 1: 0 leaked hardware tracks.
      const leakedTracks = tracks.filter((t) => !t.stopped);
      expect(leakedTracks, `seed ${seed} leaked tracks`).toHaveLength(0);

      // Invariant 2: 0 leaked SpeechRecognition listeners AND every instance stopped/aborted.
      for (const { rec } of recognitions) {
        expect(rec.onresult, `seed ${seed} leaked onresult`).toBeNull();
        expect(rec.onerror, `seed ${seed} leaked onerror`).toBeNull();
        expect(rec.onend, `seed ${seed} leaked onend`).toBeNull();
        expect(rec.aborted || rec.stopped, `seed ${seed} recognition never stopped/aborted`).toBe(
          true,
        );
      }

      // Invariant 3: 0 cross-chat draft leaks.
      for (const [ctx, items] of Object.entries(drafts)) {
        for (const item of items) {
          const match = /\[origin=([^#\]]+)#/.exec(item);
          if (match) {
            expect(match[1], `seed ${seed} leaked transcript into ${ctx}`).toBe(ctx);
          }
        }
      }
    }

    // Confirm the fuzzer meaningfully exercised both local and browser paths.
    expect(totalTracksCreated).toBeGreaterThan(50);
    expect(totalRecognitionsCreated).toBeGreaterThan(30);
  });

  it("passes 60/60 mounted <Composer> chaos seeds through real useSpeechToText, useLayoutEffect, AudioContext, and MediaRecorder", async () => {
    const contextPairs: Array<[string, string]> = [
      ["proj-1", "chat-a"],
      ["proj-1", "chat-b"],
      ["proj-2", "chat-c"],
    ];

    for (let seed = 1; seed <= 60; seed++) {
      const rand = mulberry32(seed + 10_000);
      const useMediaRecorder = seed % 4 === 0;
      const media = installMediaMocks({ delayGetUserMedia: rand() < 0.5 });
      const g = globalThis as Record<string, unknown>;
      const origMediaRecorder = g.MediaRecorder;

      if (useMediaRecorder) {
        delete g.AudioContext;
        delete g.webkitAudioContext;
        const validWav = encodePcm16Wav(new Float32Array(160).fill(0.1), 16_000);
        g.MediaRecorder = class {
          state = "inactive";
          ondataavailable: ((ev: BlobEvent) => void) | null = null;
          onstop: (() => void) | null = null;
          onerror: (() => void) | null = null;
          start(): void {
            this.state = "recording";
          }
          stop(): void {
            this.state = "inactive";
            const blob = {
              size: validWav.byteLength,
              arrayBuffer: async () => validWav.buffer,
            } as unknown as Blob;
            this.ondataavailable?.({ data: blob } as BlobEvent);
            this.onstop?.();
          }
        };
      }

      let activeIdx = 0;
      let isDisabled = false;
      let tokenSeq = 0;
      const pendingIpcs: Array<{ deferred: Deferred<TranscriptResult>; token: string }> = [];

      const activeKey = () => {
        const pair = contextPairs[activeIdx] ?? ["proj-1", "chat-a"];
        return `${pair[0]}::${pair[1]}`;
      };

      const client = makeLocalVoiceClient(async () => {
        const d = deferred<TranscriptResult>();
        pendingIpcs.push({ deferred: d, token: `[origin=${activeKey()}#${++tokenSeq}]` });
        return d.promise;
      });

      const renderProps = () => {
        const pair = contextPairs[activeIdx] ?? ["proj-1", "chat-a"];
        return (
          <Composer
            projectId={pair[0]}
            chatId={pair[1]}
            client={client}
            disabled={isDisabled}
            running={false}
            onSend={vi.fn()}
            onStop={vi.fn()}
          />
        );
      };

      const { rerender, unmount } = render(renderProps());
      await waitFor(() => expect(client.voiceStatusSpy).toHaveBeenCalled());

      for (let step = 0; step < 12; step++) {
        const roll = rand();
        if (roll < 0.25) {
          const mic =
            screen.queryByRole("button", { name: "Dictate message" }) ??
            screen.queryByRole("button", { name: "Stop dictation" });
          if (mic && !(mic as HTMLButtonElement).disabled) {
            fireEvent.click(mic);
          }
        } else if (roll < 0.42 && media.pendingStreams.length > 0) {
          const streamDeferred = media.pendingStreams.shift();
          await act(async () => {
            streamDeferred?.resolve(media.makeStream());
          });
        } else if (roll < 0.56) {
          const stopBtn = screen.queryByRole("button", { name: "Stop and insert" });
          if (stopBtn && !(stopBtn as HTMLButtonElement).disabled) {
            media.audioContexts[media.audioContexts.length - 1]?.emitPcm(
              new Float32Array(256).fill(0.2),
            );
            fireEvent.click(stopBtn);
          }
        } else if (roll < 0.72 && pendingIpcs.length > 0) {
          const item = pendingIpcs.shift();
          await act(async () => {
            if (rand() < 0.8) {
              item?.deferred.resolve({
                text: `${item.token} dictated`,
                engine: "local_whisper",
                durationMs: 9,
              });
            } else {
              item?.deferred.reject(new CoreError("stt_failed", "chaos error"));
            }
          });
        } else if (roll < 0.86) {
          activeIdx = Math.floor(rand() * contextPairs.length);
          rerender(renderProps());
        } else if (roll < 0.93) {
          isDisabled = !isDisabled;
          rerender(renderProps());
        } else {
          const cancelBtn = screen.queryByRole("button", { name: "Cancel dictation" });
          if (cancelBtn) fireEvent.click(cancelBtn);
        }

        // Check active textarea has zero cross-chat leaked origin tags!
        const box = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
        const currentCtx = activeKey();
        const matches = [...box.value.matchAll(/\[origin=([^#\]]+)#/g)];
        for (const m of matches) {
          expect(m[1], `mounted seed ${seed} leaked transcript into ${currentCtx}`).toBe(
            currentCtx,
          );
        }
      }

      unmount();
      // Flush all late promises after unmount.
      await act(async () => {
        while (media.pendingStreams.length > 0) {
          media.pendingStreams.shift()?.resolve(media.makeStream());
        }
        while (pendingIpcs.length > 0) {
          const item = pendingIpcs.shift();
          item?.deferred.resolve({
            text: `${item.token} post-unmount`,
            engine: "local_whisper",
            durationMs: 3,
          });
        }
      });

      expect(
        media.tracks.filter((t) => !t.stopped),
        `mounted seed ${seed} leaked tracks`,
      ).toHaveLength(0);
      expect(
        media.audioContexts.filter((c) => !c.closed),
        `mounted seed ${seed} leaked AudioContexts`,
      ).toHaveLength(0);

      media.restore();
      if (origMediaRecorder === undefined) delete g.MediaRecorder;
      else g.MediaRecorder = origMediaRecorder;
    }
  });
});
