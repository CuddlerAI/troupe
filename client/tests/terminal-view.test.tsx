import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { ControlClient } from "../src/control-client";
import { resize, swap } from "../src/layout";
import { SessionWorkspace } from "../src/session-workspace";
import { TerminalPool } from "../src/terminal-pool";
import type { Machine, Pane, Project, Role } from "../src/generated/contract";
import { WorktreeTerminals, canMove, moveTargets, statusText, type Terminals } from "../src/terminal-view";
import { pane, scenario } from "./terminal-scenario";

function terminals(): Terminals & { saved: Map<string, string> } {
  const saved = new Map<string, string>();
  const unused = () => { throw Error("Static render should not attach screens"); };
  return { saved, pool: new TerminalPool({ screen: unused, attach: unused }), mount: unused, focus: unused,
    storage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => { saved.set(key, value); } } };
}

async function open(t: TestContext, control: ReturnType<typeof scenario>["control"], id: string) {
  const client = new ControlClient(control.open, id, 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const view = terminals();
  return { client, view, worktree: () => client.store.getState().snapshot.worktrees[0], render: () => {
    const { snapshot } = client.store.getState();
    return renderToStaticMarkup(<WorktreeTerminals client={client} worktree={snapshot.worktrees[0]} panes={snapshot.panes}
      machines={snapshot.machines} roles={snapshot.roles} terminals={view} />);
  } };
}

const names = (html: string) => [...html.matchAll(/aria-label="Pane ([^"]+)"/g)].map(match => match[1]);

test("Synchronize Worktree splits while keeping zoom and selection local", async t => {
  const { control, layout, begin } = scenario();
  const a = await open(t, control, "desktop-a");
  const b = await open(t, control, "desktop-b");
  begin(a.client);
  await control.until(() => !!a.worktree().layout && !!b.worktree().layout);
  assert.deepEqual(names(b.render()), ["rd", "rd2"]);
  assert.match(b.render(), /pane-split-horizontal.*flex-grow:0\.5/);

  const edited = resize(swap(layout, []), [], 0.3);
  await a.client.call("worktree.update", { id: "wt:demo", config: { name: "feature", layout: edited } });
  await control.until(() => JSON.stringify(b.worktree().layout) === JSON.stringify(edited));
  assert.deepEqual(names(b.render()), ["rd2", "rd"]);
  assert.match(b.render(), /flex-grow:0\.3.*flex-grow:0\.7/);
  assert.equal(b.render(), a.render());

  a.view.saved.set("troupe.terminals.wt:demo", JSON.stringify({ zoomed: "pane:rd", selected: "pane:rd" }));
  assert.deepEqual(names(a.render()), ["rd"]);
  assert.match(a.render(), /aria-current="true"/);
  assert.match(a.render(), /aria-pressed="true">Restore</);
  assert.doesNotMatch(a.render(), /pane-split|Swap/);
  assert.deepEqual(names(b.render()), ["rd2", "rd"]);
  assert.doesNotMatch(b.render(), /aria-current|Restore/);
});

test("Label unstarted Panes, lock archived splits and restore all Panes if zoom target disappears", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop-a");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  assert.match(a.render(), /aria-label="Pane rd2".*?role="status">Not started</);
  assert.match(a.render(), /role="status">Connecting terminal\.\.\.</);
  assert.match(a.render(), /Swap.*Flip/);
  a.view.saved.set("troupe.terminals.wt:demo", JSON.stringify({ zoomed: "pane:gone" }));
  assert.deepEqual(names(a.render()), ["rd", "rd2"]);
  await a.client.call("worktree.withdraw", { id: "wt:demo" });
  await control.until(() => a.worktree().archiveProgress.status === "completed");
  assert.doesNotMatch(a.render(), /Swap|Flip|Connecting terminal/);
  assert.match(a.render(), /role="status">Worktree archived</);
  assert.match(a.render(), /Zoom/);
});

test("Show Manager conversation with collapsed terminal split by default", async t => {
  const { control, begin, update } = scenario();
  const a = await open(t, control, "desktop-a");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const render = () => renderToStaticMarkup(<SessionWorkspace initialSessionId="session:demo" client={a.client} {...a.client.store.getState()} unsentMessages={{}}
    readTerminal={async () => ""} readManagerTerminal={async () => ""} terminals={a.view} />);
  assert.match(render(), /aria-label="Manager conversation"/);
  assert.doesNotMatch(render(), /right-split/);
  update({ worktreeId: null, phase: "draft" });
  await control.until(() => !a.client.store.getState().snapshot.sessions[0].worktreeId);
  assert.doesNotMatch(render(), /Open .* Grid/);
});

test("Show terminal exit code", () => {
  const running = pane("pane:rd", "rd", "primary/t3");
  assert.equal(statusText(running, { kind: "closed", end: { reason: "exited", exitCode: 3 } }), "Process exited (code 3)");
  assert.equal(statusText(running, { kind: "closed", end: { reason: "finished" } }), "Process exited");
  assert.equal(statusText(running, { kind: "closed", end: { reason: "not_found" } }), "Terminal not found");
});

test("Show permission details alongside connection status", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: role } } });
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "known", activity:
    { kind: "blocked", reason: "permission", message: "Approve read?", actions: ["openTerminal"] } } });
  await control.until(() => a.client.store.getState().snapshot.panes.find(p => p.id === role.id)?.state.kind === "known");
  assert.match(a.render(), /Waiting for input \/ Permission/);
  assert.match(a.render(), /Approve read\?/);
});

test("Show manual model label and Return to auto until automatic selection resumes", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  const update = (automaticModel: boolean) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: { ...role, automaticModel } } } });
  update(false);
  await control.until(() => a.render().includes("Return to auto</button>"));
  assert.match(a.render(), /Manual/);
  update(true);
  await control.until(() => !a.render().includes("Return to auto</button>"));
  assert.doesNotMatch(a.render(), /Manual/);
});

test("Offer fallback during login and show both Profiles during switching", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: role } } });
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "known", activity:
    { kind: "blocked", reason: "auth", message: "Sign in required", actions: ["openTerminal", "nextLevel"] } } });
  await control.until(() => a.render().includes("Next tier</button>"));
  assert.match(a.render(), /Waiting for input \/ Sign in/);
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "switching", from: "profile:first", to: "profile:second", cause: "manual" } });
  await control.until(() => a.render().includes("Switching from profile:first to profile:second"));
});

test("Show reset and fallback on known quota reset or just the reason otherwise", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: role } } });
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "known", activity:
    { kind: "blocked", reason: "error", message: "Quota exhausted", actions: ["relaunch"],
      quotaExhausted: { resetsAt: "2026-12-01T07:05:00Z" } } } });
  await control.until(() => /Resets .+05/.test(a.render()));
  assert.match(a.render(), /Quota exhausted · Resets /);
  assert.match(a.render(), /Relaunch<\/button>/);
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "known", activity:
    { kind: "blocked", reason: "error", message: "Hit usage limit", actions: ["openTerminal", "nextLevel"],
      quotaExhausted: { resetsAt: null } } } });
  await control.until(() => a.render().includes("Next tier</button>"));
  assert.doesNotMatch(a.render(), /Resets /);
});

test("Show reason and destination after automatic fallback only for this Pane", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" }, currentProfileId: "profile:second",
    state: { kind: "known" as const, activity: { kind: "working" as const } } };
  const changed = (paneId: string, to: string, cause: "rateLimit" | "manual") => control.emit({ kind: "notification", sessionId: "session:demo", paneId,
    message: `Switched to ${to}`, reason: { kind: "levelChanged", target: { kind: "pane", paneId }, from: "profile:first", to, cause } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: role } } });
  changed("pane:rd2", "profile:second", "rateLimit");
  await control.until(() => a.client.store.getState().notices.length === 1);
  assert.doesNotMatch(a.render(), /Switched to/);
  changed(role.id, "profile:second", "rateLimit");
  await control.until(() => a.render().includes("Switched to profile:second (rate limit)"));
  assert.match(a.render(), /Working · Switched to profile:second \(rate limit\)/);
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: { kind: "switching", from: "profile:second", to: "profile:third", cause: "manual" } });
  await control.until(() => a.render().includes("Switching from profile:second to profile:third"));
  assert.doesNotMatch(a.render(), /Switched to/);
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: { ...role, currentProfileId: "profile:third" } } } });
  changed(role.id, "profile:third", "manual");
  await control.until(() => a.client.store.getState().notices.length === 3);
  assert.doesNotMatch(a.render(), /Switched to/);
});

test("Offer Machine changes only for read-only Roles, excluding coding, unspecified, QA and shell Panes", () => {
  const role = (id: string, name: string, writesCode?: boolean): Role => ({ id, config: { name, instructions: "", ...writesCode === undefined ? {} : { writesCode } } });
  const withRole = (roleId: string): Pane => ({ ...pane("pane:x", "x", null), role: { roleId, agent: "x" } });
  assert.equal(canMove(withRole("role:reviewer"), role("role:reviewer", "Reviewer", false)), true);
  assert.equal(canMove(withRole("role:rd"), role("role:rd", "RD", true)), false);
  assert.equal(canMove(withRole("role:rd"), role("role:rd", "RD")), false);
  assert.equal(canMove(withRole("role:qa"), role("role:qa", "Tester", false)), false);
  assert.equal(canMove(withRole("role:tester"), role("role:tester", "QA", false)), false);
  assert.equal(canMove(withRole("role:gone"), undefined), false);
  assert.equal(canMove(pane("pane:shell", "shell", null), role("role:reviewer", "Reviewer", false)), false);
});

test("List only online alternate Machines with the Project repository", () => {
  const machine = (id: string, connection: Machine["connection"]): Machine => ({ id, config: { name: id.slice(8), canSleep: false, profileId: null },
    address: { kind: "ssh", host: id }, hcMachineId: null, hcVersionStatus: "supported", setup: { kind: "ready" }, connection, cliHealth: [], toolHealth: [] });
  const machines = [machine("machine:primary", "online"), machine("machine:spare", "online"), machine("machine:laptop", "offline"),
    machine("machine:waking", "connecting"), machine("machine:lab", "online")];
  const project = { id: "project:troupe", hostingAccess: "ready", config: { name: "Troupe", repository: "troupe", hostingUrl: "", integrationBranch: "main",
    primaryMachineId: "machine:primary", worktreeRoot: "/worktrees", rules: "", repositories: ["primary", "spare", "laptop", "waking", "gone"]
      .map(name => ({ machineId: "machine:" + name, path: "/repo" })) } } satisfies Project;
  const reviewer = pane("pane:reviewer", "reviewer", null);
  assert.deepEqual(moveTargets(reviewer, project, machines, "machine:primary", null).map(item => item.id), ["machine:spare"]);
  assert.deepEqual(moveTargets({ ...reviewer, machineId: "machine:spare" }, project, machines, "machine:primary", null),
    [{ id: "machine:primary", name: "primary" }]);
  assert.deepEqual(moveTargets(reviewer, undefined, machines, "machine:primary", null), []);
});

test("Label unregistered primary Machines by control plane or core ID and exclude offline registered Machines", () => {
  const machine = (id: string, connection: Machine["connection"]): Machine => ({ id, config: { name: id.slice(8), canSleep: false, profileId: null },
    address: { kind: "ssh", host: id }, hcMachineId: null, hcVersionStatus: "supported", setup: { kind: "ready" }, connection, cliHealth: [], toolHealth: [] });
  const project = { id: "project:troupe", hostingAccess: "ready", config: { name: "Troupe", repository: "troupe", hostingUrl: "", integrationBranch: "main",
    primaryMachineId: "machine:primary", worktreeRoot: "/worktrees", rules: "", repositories: ["primary", "spare", "other"]
      .map(name => ({ machineId: "machine:" + name, path: "/repo" })) } } satisfies Project;
  const away = { ...pane("pane:reviewer", "reviewer", null), machineId: "machine:spare" };
  assert.deepEqual(moveTargets(away, project, [machine("machine:spare", "online")], "machine:primary", "machine:primary"),
    [{ id: "machine:primary", name: "Control plane" }]);
  assert.deepEqual(moveTargets(away, project, [machine("machine:spare", "online")], "machine:primary", "machine:other"),
    [{ id: "machine:primary", name: "Unregistered machine machine:primary" }]);
  assert.deepEqual(moveTargets(away, project, [machine("machine:spare", "online"), machine("machine:primary", "offline")], "machine:primary", "machine:primary"), []);
  assert.deepEqual(moveTargets(pane("pane:reviewer", "reviewer", null), project, [machine("machine:spare", "online")], "machine:primary", null),
    [{ id: "machine:spare", name: "spare" }]);
});

test("Pane switching and fallback notices append launch flags on custom-named profiles", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop");
  begin(a.client);
  await control.until(() => !!a.worktree().layout);
  const base = { machineId: "machine:gpu", cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max" };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "profile:default", config: { ...base, name: "gpu-box-01 · gpt-6.3-astra · max", flags: [] } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "profile:work", config: { ...base, name: "Work · max", flags: ["-p", "custom"] } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "profile:custom", config: { ...base, name: "custom · max", flags: ["-p", "custom"] } },
  } } });
  const role = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" }, currentProfileId: "profile:work",
    state: { kind: "known" as const, activity: { kind: "working" as const } } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: role } } });
  control.emit({ kind: "notification", sessionId: "session:demo", paneId: role.id,
    message: "Switched", reason: { kind: "levelChanged", target: { kind: "pane", paneId: role.id }, from: "profile:default", to: "profile:work", cause: "rateLimit" } });
  await control.until(() => a.client.store.getState().notices.length === 1 && a.client.store.getState().snapshot.cliProfiles.length === 3);
  assert.match(a.render(), /Switched to Work · max · -p custom \(rate limit\)/);
  control.emit({ kind: "paneStateChanged", paneId: role.id, state: {
    kind: "switching", from: "profile:default", to: "profile:custom", cause: "manual",
  } });
  await control.until(() => a.client.store.getState().snapshot.panes.some(p => p.id === role.id && p.state.kind === "switching"));
  assert.match(a.render(), /Switching from gpu-box-01 · gpt-6\.3-astra · max to custom · max · -p custom/);
});
