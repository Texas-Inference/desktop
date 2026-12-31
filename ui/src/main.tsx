import { isTauri } from "@tauri-apps/api/core";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import type { CoreClient } from "./core/client";
import { fixtureClient } from "./core/fixtureClient";
import { tauriClient } from "./core/tauriClient";
import type { Timeline } from "./core/timeline";
import { applyEvent } from "./core/dispatch";
import type { CoreEvent, Report } from "./core/types.gen";
import shipRun from "./fixtures/ship-run.json";
import desk from "./fixtures/desk.json";
import team from "./fixtures/team.json";
import waiting from "./fixtures/waiting.json";
import "./index.css";
import { Root } from "./screens/Root";

const root = document.getElementById("root");
if (!root) throw new Error("missing #root");

const params = new URLSearchParams(window.location.search);

declare global {
  interface Window {
    /** Browser demo only (never in the app): plays one event, for the screenshots. */
    __TI_DEMO__?: { emit(event: CoreEvent): void };
  }
}

function pickClient(): CoreClient {
  if (isTauri()) return tauriClient();
  window.__TI_DEMO__ = { emit: applyEvent };
  // Browser dev and preview builds replay the scripted ship-card run.
  const speed = Number(params.get("speed") ?? "1");
  // ?fixture=waiting plays several chats waiting at once. ?fixture=team plays
  // parallel and nested subagents for the Agents tab and the Graph view.
  const fixture = params.get("fixture");
  const timeline = fixture === "waiting" ? waiting : fixture === "team" ? team : shipRun;
  return fixtureClient(timeline as unknown as Timeline, {
    reports: (desk as unknown as { reports: Report[] }).reports,
    until: params.get("until") ?? undefined,
    speed: Number.isFinite(speed) ? speed : 1,
    // ?firstRun=1 starts with no key and no project. ?os=windows shows the Windows settings.
    firstRun: params.get("firstRun") === "1",
    os: params.get("os") ?? undefined,
  });
}

createRoot(root).render(
  <StrictMode>
    <Root client={pickClient()} />
  </StrictMode>,
);
