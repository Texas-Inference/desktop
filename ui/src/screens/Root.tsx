import { useEffect, useState } from "react";
import { FirstRun } from "../components/FirstRun";
import { BrandMark, Spinner } from "../components/ui";
import type { CoreClient, InitialState } from "../core/client";
import { isSmokeMode } from "../core/smoke";
import { useNativeContextMenuGuard } from "../lib/contextMenu";
import { useChats } from "../stores/chats";
import { Main } from "./Main";

type Phase = "loading" | "first_run" | "main";

/**
 * The app shows first run (spec 10.1) until the core has an API key and a
 * project, then the main window. Smoke mode has no core and goes straight
 * to the main window (CI-05 looks for its regions).
 */
export function Root({ client }: { client: CoreClient }) {
  useNativeContextMenuGuard();
  const [phase, setPhase] = useState<Phase>(isSmokeMode() ? "main" : "loading");
  const [bootState, setBootState] = useState<InitialState | null>(null);
  useEffect(() => {
    if (phase !== "loading") return;
    let cancelled = false;
    let tries = 0;
    const check = async () => {
      try {
        const [status, state] = await Promise.all([client.appStatus(), client.initialState()]);
        if (cancelled) return;
        useChats.getState().setHarness(status.harness, "");
        if (status.apiKeySet && state.projects.length > 0) {
          setBootState(state);
          setPhase("main");
        } else {
          setBootState(null);
          setPhase("first_run");
        }
      } catch {
        // The core starts in the background: ask again for up to a minute.
        if (!cancelled && ++tries < 120) setTimeout(() => void check(), 500);
        else if (!cancelled) setPhase("main");
      }
    };
    void check();
    return () => {
      cancelled = true;
    };
  }, [client, phase]);
  if (phase === "loading") {
    return (
      <div className="flex h-screen w-screen flex-col items-center justify-center gap-4 bg-canvas">
        <BrandMark size={44} />
        <Spinner />
      </div>
    );
  }
  if (phase === "first_run") {
    return (
      <FirstRun
        client={client}
        onDone={() => {
          setBootState(null);
          setPhase("main");
        }}
      />
    );
  }
  return <Main client={client} initialState={bootState} />;
}
