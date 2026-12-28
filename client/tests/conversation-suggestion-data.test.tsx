import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { FakeControl, FakeRpcError } from "./fake-control";
import { ControlClient } from "../src/control-client";
import { skillScenario } from "./skill-scenario";
import { startingManager } from "./session-scenario";
import { emptySnapshot } from "../src/domain-state";
import type { ConversationSuggestions, Session } from "../src/generated/contract";
import { localConversationSuggestions, useConversationSuggestions } from "../src/conversation-suggestion-data";

const session: Session = { id: "session:dev", name: "Delivery", managerId: "manager:dev", managerShortId: "dev",
  phase: "draft", teamId: "team:dev", cliSessions: [], conversationState: { kind: "ready" }, managerState: { kind: "closed" } };

test("the current Manager CLI offers its built-in commands before discovery", () => {
  const snapshot = emptySnapshot();
  snapshot.cliProfiles = (["claude", "codex", "agy"] as const).map(cli => ({
    id: "profile:" + cli, config: { name: cli, cli, model: cli, flags: [] },
  }));
  for (const [cli, expected] of Object.entries({
    claude: ["compact", "clear", "context", "review", "init", "cost", "help"],
    codex: ["compact", "clear", "review", "init", "status", "diff", "help"],
    agy: ["compact", "plan", "grill-me", "boost", "goal", "learn", "teamwork", "browser", "schedule"],
  })) {
    const local = localConversationSuggestions(snapshot, session, "profile:" + cli);
    assert.equal(local.cli, cli);
    assert.deepEqual(local.commands.map(command => command.name), expected);
    assert.ok(local.commands.every(command => /[a-z]/i.test(command.description)));
  }
  const recorded = { ...session, cliSessions: [{ cli: "agy" as const, sessionId: "resumed" }] };
  assert.equal(localConversationSuggestions(snapshot, recorded, "profile:deleted").cli, "agy");
  assert.deepEqual(localConversationSuggestions(snapshot, session, undefined).commands, []);
});

test("only Git Projects on a control plane with the built-in configuration Skill offer a matching action", async t => {
  const scenario = skillScenario();
  scenario.startSession();
  const client = new ControlClient(scenario.control.open, "local-config");
  t.after(() => client.stop());
  await act(async () => client.start());
  const snapshot = structuredClone(client.store.getState().snapshot);
  const action = () => localConversationSuggestions(snapshot, snapshot.sessions[0]).configAction;
  assert.equal(action(), undefined);
  snapshot.builtInGuides = [{ ...snapshot.builtInGuides![0], topic: "troupe-config" }];
  assert.equal(action(), "init");
  snapshot.projects[0].repoConfigMode = "repo";
  assert.equal(action(), "update");
  snapshot.projects[0].directoryKind = "plain";
  assert.equal(action(), undefined);
});

test("the local pack list follows the target Machine profile, with all enabled skills on an unregistered control Machine", async t => {
  const scenario = skillScenario();
  scenario.startSession();
  const client = new ControlClient(scenario.control.open, "local-packs");
  t.after(() => client.stop());
  await act(async () => client.start());
  const snapshot = client.store.getState().snapshot;
  const active = snapshot.sessions[0];
  const skills = (machineId?: string) => localConversationSuggestions(snapshot, machineId ? { ...active,
    managerTerminal: { machineId, hcTerminalId: "manager" } } : active, "cli-profile:claude", "machine:control").skills;
  const workerSkills = skills();
  assert.deepEqual(workerSkills.map(skill => skill.name), ["deploy", "review"]);
  assert.ok(workerSkills.every(skill => skill.source === "pack"));
  assert.ok(workerSkills.every(skill => skill.packName === "Shared Skill"));
  assert.deepEqual(skills("machine:spare"), []);
  assert.deepEqual(localConversationSuggestions(snapshot,
    { ...active, ...startingManager, phase: "draft", worktreeId: null, managerMachineId: "machine:spare" },
    "cli-profile:claude", "machine:control").skills, [], "Use the selected Manager Machine for Skill suggestions before the terminal exists.");
  assert.deepEqual(skills("machine:elsewhere"), []);
  const plans = snapshot.skillPacks.find(pack => pack.id === "skill-pack:plans")!;
  plans.skills.find(skill => skill.name === "brief")!.conflict = "duplicate";
  assert.deepEqual(skills("machine:control").map(skill => skill.name), ["deploy", "plan", "review"]);
});

const local: ConversationSuggestions = {
  cli: "codex", commands: [{ name: "review", description: "Review changes." }],
  skills: ["pack-only", "pack-and-user", "pack-and-project"].map(name => ({ name, description: "", source: "pack" })),
};

async function menu(t: TestContext, control = new FakeControl(), openPipe = control.open) {
  const client = new ControlClient(openPipe, "suggestions");
  await act(async () => client.start());
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(async () => {
    root.unmount();
    host.remove();
    client.stop();
  }));
  const visibleLoading: boolean[] = [];
  function Results({ open, id, model, localData }: { open: boolean; id: string; model: string; localData: ConversationSuggestions }) {
    const { suggestions, loading } = useConversationSuggestions(client, id, model, localData, open);
    useLayoutEffect(() => {
      if (open) visibleLoading.push(host.querySelector("output")!.getAttribute("aria-busy") === "true");
    });
    return <output aria-busy={loading}>{JSON.stringify(suggestions)}</output>;
  }
  const show = (open: boolean, id = session.id, model = "codex", localData = local) =>
    act(async () => root.render(<Results open={open} id={id} model={model} localData={localData} />));
  const suggestions = (): ConversationSuggestions => JSON.parse(host.textContent!);
  const loading = () => host.querySelector("output")!.getAttribute("aria-busy") === "true";
  const requests = () => control.requests.filter(request => request.method === "conversation.suggestions").map(request => request.params.input);
  return { show, suggestions, loading, requests, control, visibleLoading };
}

test("opening suggestions immediately shows local entries, then merges descriptions and scoped discoveries", async t => {
  const view = await menu(t);
  await view.show(false);
  assert.deepEqual(view.requests(), []);
  view.control.handle("conversation.suggestions", () => ({
    cli: "codex", commands: [{ name: "review", description: "Updated review." }, { name: "diff", description: "Working tree." }],
    skills: [
      { name: "pack-and-user", description: "From home.", source: "user" },
      { name: "pack-and-project", description: "For this repo.", source: "project" },
      { name: "user-only", description: "Personal.", source: "user" },
    ],
  }));
  const release = view.control.hold("conversation.suggestions");
  await view.show(true);
  assert.deepEqual(view.requests(), [{ sessionId: session.id }]);
  assert.equal(view.loading(), true);
  assert.deepEqual(view.suggestions(), local);
  await act(async () => release());
  assert.equal(view.loading(), false);
  assert.deepEqual(view.suggestions().commands, [{ name: "review", description: "Updated review." }, { name: "diff", description: "Working tree." }]);
  assert.deepEqual(view.suggestions().skills.map(skill => skill.name), ["pack-and-user", "pack-and-project", "user-only", "pack-only"]);
  assert.deepEqual(Object.fromEntries(view.suggestions().skills.map(skill => [skill.name, [skill.source, skill.description]])), {
    "pack-only": ["pack", ""], "pack-and-user": ["pack", "From home."],
    "pack-and-project": ["project", "For this repo."], "user-only": ["user", "Personal."],
  });
});

test("reopening shares discovery in flight and reuses a successful result for fifteen seconds, then refreshes in place", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 10_000 });
  const view = await menu(t);
  let name = "first-discovery";
  view.control.handle("conversation.suggestions", () => ({ cli: "codex", commands: [], skills: [{ name, description: "", source: "project" }] }));
  const release = view.control.hold("conversation.suggestions");
  await view.show(true);
  await view.show(false);
  await view.show(true);
  assert.equal(view.requests().length, 1);
  await act(async () => release());
  const first = view.suggestions();
  assert.ok(first.skills.some(skill => skill.name === "first-discovery"));
  await view.show(false);
  t.mock.timers.tick(14_999);
  await view.show(true);
  assert.deepEqual(view.suggestions(), first);
  assert.equal(view.requests().length, 1);
  await view.show(false);
  t.mock.timers.tick(1);
  name = "fresh-discovery";
  const refresh = view.control.hold("conversation.suggestions");
  await view.show(true);
  assert.equal(view.requests().length, 2);
  assert.deepEqual(view.suggestions(), first);
  await act(async () => refresh());
  assert.ok(view.suggestions().skills.some(skill => skill.name === "fresh-discovery"));
  assert.equal(view.suggestions().skills.some(skill => skill.name === "first-discovery"), false);
});

test("a Session or model switch shows its own suggestions even when earlier discovery completes late", async t => {
  const view = await menu(t);
  const otherSession = "session:other";
  view.control.handle("conversation.suggestions", () => ({
    cli: "codex", commands: [], skills: [{ name: "old-project", description: "", source: "project" }],
  }));
  const release = view.control.hold("conversation.suggestions");
  await view.show(true);
  const claude: ConversationSuggestions = { cli: "claude", commands: [], skills: [{ name: "new-pack", description: "", source: "pack" }] };
  view.control.handle("conversation.suggestions", () => { throw new FakeRpcError("Offline", -32000); });
  await view.show(true, otherSession, "claude", claude);
  assert.deepEqual(view.suggestions(), claude);
  assert.deepEqual(view.requests(), [{ sessionId: session.id }, { sessionId: otherSession }]);
  await act(async () => release());
  assert.equal(view.loading(), false);
  assert.deepEqual(view.suggestions(), claude);
  view.control.handle("conversation.suggestions", () => ({
    cli: "agy", commands: [{ name: "plan", description: "Make a plan." }], skills: [],
  }));
  await view.show(true, otherSession, "agy", { cli: "agy", commands: [], skills: [] });
  assert.equal(view.requests().length, 3);
  assert.deepEqual(view.suggestions().commands.map(command => command.name), ["plan"]);
  await view.show(true);
  assert.equal(view.requests().length, 4);
  assert.equal(view.suggestions().skills.some(skill => skill.name === "old-project"), false);
});

test("an unavailable suggestions RPC keeps local entries and a reopened menu can upgrade them immediately", async t => {
  const view = await menu(t);
  view.control.handle("conversation.suggestions", () => { throw new FakeRpcError("Method unavailable", -32601); });
  await view.show(true);
  assert.equal(view.loading(), false);
  assert.deepEqual(view.suggestions(), local);
  await view.show(false);
  view.control.handle("conversation.suggestions", () => ({ cli: "codex", commands: [], skills: [
    { name: "pack-and-project", description: "Use the repository rules.", source: "project" },
    { name: "pack-and-project", description: "Use my defaults.", source: "user" },
  ] }));
  await view.show(true);
  assert.equal(view.requests().length, 2);
  assert.deepEqual(view.suggestions().skills.filter(skill => skill.name === "pack-and-project"), [
    { name: "pack-and-project", description: "Use the repository rules.", source: "project" },
  ]);
});

test("a successful discovery supplies the complete command list even when the same CLI returns no commands", async t => {
  const view = await menu(t);
  view.control.handle("conversation.suggestions", () => ({ cli: "codex", commands: [], skills: [] }));
  await view.show(true);
  assert.deepEqual(view.suggestions().commands, []);
  assert.deepEqual(view.suggestions().skills, local.skills);
});

test("duplicate skills keep the highest source and the best available description in either discovery order", async t => {
  const view = await menu(t);
  const rows: ConversationSuggestions["skills"] = [
    { name: "context", description: "", source: "project" },
    { name: "context", description: "Shared instructions", source: "pack" },
    { name: "context", description: "Personal defaults", source: "user" },
    { name: "deploy", description: "Run repo checks", source: "project" },
    { name: "deploy", description: "Shared deployment", source: "pack" },
  ];
  for (const [index, skills] of [rows, rows.slice().reverse()].entries()) {
    view.control.handle("conversation.suggestions", () => ({ cli: "codex", commands: [], skills }));
    await view.show(true, "session:" + index, "codex", { cli: "codex", commands: [], skills: [] });
    assert.deepEqual(Object.fromEntries(view.suggestions().skills.map(skill => [skill.name, [skill.source, skill.description]])), {
      context: ["project", "Shared instructions"], deploy: ["project", "Run repo checks"],
    });
  }
});

test("returning to the original Session starts fresh discovery and ignores its first delayed response", async t => {
  const control = new FakeControl();
  let pause = false;
  const delayed: (() => void)[] = [];
  const view = await menu(t, control, (data, ended) => control.open(bytes => {
    if (pause) delayed.push(() => data(bytes));
    else data(bytes);
  }, ended));
  let name = "obsolete";
  control.handle("conversation.suggestions", () => ({ cli: "codex", commands: [], skills: [{ name, source: "project", description: "" }] }));
  pause = true;
  await view.show(true);
  pause = false;
  await view.show(true, "session:other");
  name = "current";
  await view.show(true);
  assert.equal(view.requests().length, 3);
  await act(async () => { for (const deliver of delayed) deliver(); });
  assert.deepEqual(view.suggestions().skills.filter(skill => skill.source === "project").map(skill => skill.name), ["current"]);
});

test("an empty menu first shows loading and settles to empty after a failed lookup, including on retry", async t => {
  const view = await menu(t);
  view.control.handle("conversation.suggestions", () => { throw new FakeRpcError("Unavailable", -32000); });
  const empty: ConversationSuggestions = { cli: "codex", commands: [], skills: [] };
  for (let attempt = 0; attempt < 2; attempt++) {
    const index = view.visibleLoading.length;
    await view.show(true, session.id, "codex", empty);
    assert.equal(view.visibleLoading[index], true);
    assert.equal(view.loading(), false);
    assert.deepEqual(view.suggestions(), empty);
    await view.show(false, session.id, "codex", empty);
  }
});

test("a lookup that fails while the menu is closed cannot suppress loading on the next opening", async t => {
  const view = await menu(t);
  view.control.handle("conversation.suggestions", () => { throw new FakeRpcError("Unavailable", -32000); });
  const empty: ConversationSuggestions = { cli: "codex", commands: [], skills: [] };
  const release = view.control.hold("conversation.suggestions");
  await view.show(true, session.id, "codex", empty);
  await view.show(false, session.id, "codex", empty);
  await act(async () => release());
  const start = view.visibleLoading.length;
  await view.show(true, session.id, "codex", empty);
  assert.equal(view.visibleLoading[start], true);
  assert.equal(view.loading(), false);
  assert.equal(view.requests().length, 2);
});

test("merging remote and local suggestions keeps packName for packs and omits it on project overrides", async t => {
  const view = await menu(t);
  const localWithPacks: ConversationSuggestions = {
    cli: "claude",
    commands: [],
    skills: [
      { name: "implement", description: "", source: "pack", packName: "matt-pocock" },
      { name: "overridden", description: "", source: "pack", packName: "matt-pocock" },
    ],
  };
  view.control.handle("conversation.suggestions", () => ({
    cli: "claude",
    commands: [],
    skills: [
      { name: "implement", description: "From remote", source: "pack" },
      { name: "overridden", description: "Project copy", source: "project" },
      { name: "remote-pack", description: "Remote pack desc", source: "pack", packName: "ops-tools" },
    ],
  }));
  await view.show(true, session.id, "claude", localWithPacks);
  assert.deepEqual(
    Object.fromEntries(view.suggestions().skills.map(skill => [skill.name, { source: skill.source, packName: skill.packName }])),
    {
      implement: { source: "pack", packName: "matt-pocock" },
      overridden: { source: "project", packName: undefined },
      "remote-pack": { source: "pack", packName: "ops-tools" },
    },
  );
});

test("merging remote and local suggestions prefers live local packName even when remote description is empty", async t => {
  const view = await menu(t);
  const localRenamed: ConversationSuggestions = {
    cli: "claude",
    commands: [],
    skills: [
      { name: "described-skill", description: "", source: "pack", packName: "renamed-pack" },
      { name: "undescribed-skill", description: "", source: "pack", packName: "renamed-pack" },
      { name: "fallback-skill", description: "", source: "pack", packName: "   " },
    ],
  };
  view.control.handle("conversation.suggestions", () => ({
    cli: "claude",
    commands: [],
    skills: [
      { name: "described-skill", description: "Cached description", source: "pack", packName: "stale-pack" },
      { name: "undescribed-skill", description: "", source: "pack", packName: "stale-pack" },
      { name: "fallback-skill", description: "", source: "pack", packName: "remote-fallback" },
    ],
  }));
  await view.show(true, session.id, "claude", localRenamed);
  const byName = Object.fromEntries(view.suggestions().skills.map(skill => [skill.name, skill]));
  assert.equal(
    byName["described-skill"].packName,
    "renamed-pack",
    "mergeSuggestions must resolve packName independently of description emptiness",
  );
  assert.equal(
    byName["undescribed-skill"].packName,
    "renamed-pack",
    "mergeSuggestions must resolve packName independently of description emptiness",
  );
  assert.equal(byName["described-skill"].description, "Cached description");
  assert.equal(byName["fallback-skill"].packName, "remote-fallback");
});
