// Founder, 28 Nov: "i'd like to see the agent roles. not just the records."
// The role comes from a first line `Role: <name>` in the delegate instructions.
import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ChatAgents } from "../src/components/AgentsPanel";
import { SubagentGroup } from "../src/components/SubagentGroup";
import { buildAgents } from "../src/lib/agents";
import { buildGraph, type AgentNodeData } from "../src/lib/graph";
import { parseInstructions, roleOfArgs, ROSTER_ROLES } from "../src/lib/roles";
import { toolLabel } from "../src/lib/tools";
import type { ToolState } from "../src/stores/events";
import { useEvents } from "../src/stores/events";
import { replayInto, team } from "./replay";

const CHAT = "chat_team";

function delegate(instructions: string): ToolState {
  return {
    call: {
      id: "d1",
      tool: "delegate",
      extension: "summon",
      category: "subagent",
      args: { instructions },
      sessionId: "s",
    },
    status: "in_progress",
    output: "",
    outputTruncated: false,
    children: [],
    startedAt: 0,
    seq: 1,
  };
}

describe("parseInstructions", () => {
  it("reads the role from the first line, case-insensitive, and strips it from the name", () => {
    const p = parseInstructions("Role: build engineer\nBuild the API.");
    expect(p.role).toBe("Build Engineer");
    expect(p.body).toBe("Build the API.");
    for (const r of ROSTER_ROLES) expect(roleOfArgs({ instructions: `Role: ${r}\nx` })).toBe(r);
  });

  it("shows Subagent when the Role: line is missing, unknown, or not first", () => {
    expect(roleOfArgs({ instructions: "Build the API." })).toBe("Subagent");
    expect(roleOfArgs({ instructions: "Role: Wizard\nBuild the API." })).toBe("Subagent");
    expect(roleOfArgs({ instructions: "Build the API.\nRole: Build Engineer" })).toBe("Subagent");
    expect(roleOfArgs({})).toBe("Subagent");
  });

  it("labels the card with the instructions, never the Role: line", () => {
    const t = delegate("Role: Spec Writer\nWrite the spec for AB-44.");
    expect(toolLabel(t.call, t.status).stat).toBe("Write the spec for AB-44.");
  });
});

describe("roles in the chat, the roster, and the graph", () => {
  it("shows the role chip on the subagent card, and Subagent without a Role: line", () => {
    const { rerender } = render(
      <SubagentGroup
        tool={delegate("Role: Eval Builder\nBuild the evals.")}
        tools={{}}
        settled={{}}
      />,
    );
    expect(document.querySelector("[data-role]")?.getAttribute("data-role")).toBe("Eval Builder");
    rerender(<SubagentGroup tool={delegate("Build the evals.")} tools={{}} settled={{}} />);
    expect(document.querySelector("[data-role]")?.getAttribute("data-role")).toBe("Subagent");
  });

  it("gives every agent of the team run a role: Lead, roster roles, and the fallback", async () => {
    await replayInto(team);
    const log = useEvents.getState().logs[CHAT];
    if (!log) throw new Error("no log");
    const agents = buildAgents(log, { pending: [], running: true });
    expect(agents.map((a) => [a.id, a.role])).toEqual([
      ["main", "Lead"],
      ["d_api", "Build Engineer"],
      ["d_ui", "Build Engineer"],
      ["u_del", "Subagent"],
      ["d_bundle", "Engineering Bar"],
    ]);
    expect(agents.find((a) => a.id === "d_api")?.name).toBe(
      "Build the usage API route in src/api/usage.ts, with tests.",
    );
    const g = buildGraph(agents);
    const roles = g.nodes
      .filter((n) => n.data.kind === "agent")
      .map((n) => (n.data as AgentNodeData).role);
    expect(roles).toEqual([
      "Lead",
      "Build Engineer",
      "Build Engineer",
      "Subagent",
      "Engineering Bar",
    ]);
  });

  it("filters the Agents tab by role", async () => {
    await replayInto(team);
    render(<ChatAgents chatId={CHAT} />);
    const list = screen.getByRole("list", { name: "Agents" });
    expect(list.querySelectorAll("[data-role-row]")).toHaveLength(5);
    const filter = screen.getByRole("radiogroup", { name: "Filter by role" });
    fireEvent.click(within(filter).getByRole("radio", { name: /Build Engineer/ }));
    const rows = [...list.querySelectorAll("[data-role-row]")].map((r) =>
      r.getAttribute("data-role-row"),
    );
    expect(rows).toEqual(["Build Engineer", "Build Engineer"]);
    fireEvent.click(within(filter).getByRole("radio", { name: "All roles" }));
    expect(list.querySelectorAll("[data-role-row]")).toHaveLength(5);
  });
});
