import type { CoreClient } from "../src/core/client";
import { applyEvent, applyUserPrompt } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import teamJson from "../src/fixtures/team.json";
import waitingJson from "../src/fixtures/waiting.json";
import { useChats } from "../src/stores/chats";
import { useProjects } from "../src/stores/projects";

export const waiting = waitingJson as unknown as Timeline;
export const team = teamJson as unknown as Timeline;

/** Replays a fixture into the stores up to `until`, as the app would. */
export async function replayInto(timeline: Timeline, until = "end"): Promise<CoreClient> {
  useChats.getState().setChats(timeline.chats);
  useChats.getState().select(timeline.activeChatId);
  useProjects.getState().setProjects(timeline.projects);
  const client = fixtureClient(timeline, { until, speed: 0 });
  client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
  for (let i = 0; i < 50; i++) await Promise.resolve();
  return client;
}
