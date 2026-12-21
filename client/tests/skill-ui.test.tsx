import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { ControlClient } from "../src/control-client";
import { ConfigEditor } from "../src/config-editor";
import { SessionWorkspace } from "../src/session-workspace";
import { SkillPackPage } from "../src/skill-packs";
import { FakeRpcError } from "./fake-control";
import { skillScenario } from "./skill-scenario";

Object.assign(globalThis, { FormData: page.FormData });

type Scenario = ReturnType<typeof skillScenario>;
const limit = { timeout: 10_000 };

async function connect(t: TestContext, scenario: Scenario) {
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  return client;
}

async function mount(t: TestContext, element: React.ReactNode) {
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(element));
  return container;
}

function Skills({ client }: { client: ControlClient }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <SkillPackPage client={client} snapshot={snapshot} />;
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}

function find<T extends HTMLElement = HTMLElement>(root: HTMLElement, selector: string, text?: string | RegExp) {
  const found = [...root.querySelectorAll<T>(selector)].filter(el => text === undefined ||
    (typeof text === "string" ? el.textContent?.includes(text) : text.test(el.textContent ?? "")));
  if (found.length !== 1) throw Error(`Found ${found.length} of ${selector} ${String(text ?? "")}`);
  return found[0];
}

async function type(input: HTMLElement, value: string) {
  const element = input as HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new page.Event("input", { bubbles: true }) as never);
  });
}

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

async function previewTools(view: HTMLElement) {
  const form = find(view, "form", "Preview");
  find<HTMLSelectElement>(form, "select").value = "directory";
  await type(find(form, "input"), "/packs/tools");
  await click(find(form, "button", "Preview"));
  await until(view, () => view.textContent!.includes("6 skills"));
  return find(view, "[aria-label='Import preview']");
}

const checkbox = (root: HTMLElement, name: string) => find<HTMLInputElement>(root, "label", new RegExp("^" + name)).querySelector("input")!;

test("imports multi-skill pack and toggles skills individually", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const preview = await previewTools(view);
  assert.match(preview.textContent!, /Conflicts with a reserved claude name/);
  assert.match(preview.textContent!, /Duplicate skill name inside this pack/);
  assert.match(preview.textContent!, /Conflicts with enabled skill in pack "Shared Skill"/);
  assert.equal(checkbox(preview, "ship").disabled, true);
  await type(find(preview, "input[name='name']"), "Toolbox");
  await click(checkbox(preview, "lint"));
  await click(checkbox(preview, "format"));
  await click(find(preview, "button", "Import"));
  await until(view, () => view.textContent!.includes('Imported "Toolbox"'));
  assert.equal(view.querySelectorAll("[aria-label='Import preview']").length, 0);
  const created = scenario.control.requests.find(r => r.method === "skillPack.create")!;
  assert.deepEqual(created.params.input, { name: "Toolbox", source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint", "format"], lockedCommit: "0123456789abcdef0123456789abcdef01234567" });

  const card = () => find(view, "article", "Toolbox");
  assert.equal(checkbox(card(), "lint").checked, true);
  assert.equal(checkbox(card(), "format").checked, true);
  await click(checkbox(card(), "lint"));
  await until(view, () => !checkbox(card(), "lint").checked);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["format"]);
  await click(checkbox(card(), "lint"));
  await until(view, () => checkbox(card(), "lint").checked);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["lint", "format"]);
  assert.equal(checkbox(card(), "format").checked, true);
});

test("resolves import name conflict by disabling conflicting skill in existing pack", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const preview = await previewTools(view);
  await click(checkbox(preview, "review"));
  await click(checkbox(preview, "lint"));
  await click(find(preview, "button", "Import"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, "[aria-label='Conflicting skills']");
  assert.match(choice.textContent!, /review/);
  await click(find(choice, "label", 'Keep here and disable review in "Shared Skill"').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => view.textContent!.includes('Imported "tools"'));
  assert.equal(view.querySelectorAll("[aria-label='Import preview']").length, 0);
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["deploy"]);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["lint", "review"]);
  assert.equal(view.textContent!.includes("Choose which pack keeps each conflicting skill name"), false);
});

test("reports already-disabled conflict holder when retry fails", limit, async t => {
  const scenario = skillScenario();
  let calls = 0;
  scenario.control.handle("skillPack.create", () => {
    if (++calls === 1) throw new FakeRpcError("Duplicate Skill name", 1004, { names: ["review"] });
    throw new FakeRpcError("Source fetch failed", -32602);
  });
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const preview = await previewTools(view);
  await click(checkbox(preview, "review"));
  await click(find(preview, "button", "Import"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, "[aria-label='Conflicting skills']");
  await click(find(choice, "label", 'Keep here and disable review in "Shared Skill"').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => view.textContent!.includes("Source fetch failed"));
  assert.match(find(view, "[role='status']", "Source fetch failed").textContent!, /Disabled review in "Shared Skill"; Source fetch failed/);
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["deploy"]);
});

test("resolves toggle conflict by keeping existing pack enabled", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", { name: "Toolbox", source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"], lockedCommit: null });
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Toolbox");
  await until(view, () => view.textContent!.includes("Toolbox"));
  await click(checkbox(card(), "review"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, "[aria-label='Conflicting skills']");
  await click(find(choice, "label", 'Keep in "Shared Skill" and leave review off here').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => !view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["review", "deploy"]);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["lint"]);
  assert.equal(checkbox(card(), "review").checked, false);
});

const rowText = (table: HTMLElement) => [...table.querySelectorAll("tbody tr")].map(row =>
  [...row.querySelectorAll("td")].map(cell => cell.textContent).join(" | "));

test("renders per-machine per-CLI sync status and offline hint", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const table = find(view, "table", "Machine");
  assert.deepEqual([...table.querySelectorAll("thead th")].map(cell => cell.textContent), ["Machine", "CLI", "review", "deploy"]);
  assert.deepEqual(rowText(table), [
    "worker | claude | Synced | Outdated",
    "worker | codex | Conflict | Synced",
    "laptop (offline, syncs on reconnect) | claude | Missing | Missing",
  ]);
});

test("labels control plane and unregistered cores cleanly in sync table", limit, async t => {
  const local = "9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  const other = "5b20d6e1f93a47c8a0e4b6d2c1f8e795";
  const scenario = skillScenario();
  scenario.control.controlMachineId = "machine:" + local;
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  scenario.syncCore(local);
  scenario.syncCore(other);
  const table = () => find(view, "table", "Machine");
  await until(view, () => rowText(table()).length === 9);
  assert.deepEqual(rowText(table()), [
    "worker | claude | Synced | Outdated",
    "worker | codex | Conflict | Synced",
    "laptop (offline, syncs on reconnect) | claude | Missing | Missing",
    "Control plane | claude | Synced | Synced",
    "Control plane | codex | Conflict | Outdated",
    "Control plane | agy | Missing | Missing",
    `Unregistered machine machine:${other} | claude | Synced | Synced`,
    `Unregistered machine machine:${other} | codex | Conflict | Outdated`,
    `Unregistered machine machine:${other} | agy | Missing | Missing`,
  ]);
  assert.equal(table().textContent!.includes(local), false);
});

test("shows available update and pins commit only on click", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Shared Skill");
  assert.match(card().textContent!, /pinned at a1b2c3d/);
  assert.match(card().textContent!, /Update available f9e8d7c/);
  assert.equal(scenario.control.requests.some(r => r.method === "skillPack.pin"), false);
  await click(find(card(), "button", "Update to latest"));
  await until(view, () => card().textContent!.includes("pinned at f9e8d7c"));
  const pin = scenario.control.requests.find(r => r.method === "skillPack.pin")!;
  assert.deepEqual(pin.params.input, { packId: "skill-pack:common", commit: "f9e8d7c6b5a40312233445566778899aabbccdde" });
  assert.equal(card().textContent!.includes("Update available"), false);
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["review"]);
  assert.equal(checkbox(card(), "release").checked, false);
});

test("warns about referencing teams before deleting a Skill Pack", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("team.update", { id: team.id, config: { ...team.config, roles: team.config.roles.map((role, i) =>
    i === 0 ? { ...role, skills: [{ packId: "skill-pack:common", skill: "review" }] } : role) } });
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Shared Skill");
  await click(find(card(), "button", "Delete pack"));
  const warning = find(card(), "[role='alert']");
  assert.match(warning.textContent!, /Delivery team/);
  assert.match(warning.textContent!, /Referenced by teams: Delivery team/);
  assert.equal(scenario.control.requests.some(r => r.method === "skillPack.delete"), false);
  await click(find(warning, "button", "Cancel"));
  assert.equal(card().querySelectorAll("[role='alert']").length, 0);
  await click(find(card(), "button", "Delete pack"));
  await click(find(card(), "button", "Confirm delete"));
  await until(view, () => !view.textContent!.includes("Shared Skill"));
  assert.deepEqual(scenario.control.requests.find(r => r.method === "skillPack.delete")!.params.input, { id: "skill-pack:common" });
});

function Editor({ client }: { client: ControlClient }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <ConfigEditor client={client} snapshot={snapshot} />;
}

const member = (view: HTMLElement, n: number) => find(view, "fieldset", new RegExp("^Member " + n));

test("ConfigEditor adds a role with zero instances and preserves the existing member count", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Editor client={client} />);
  await click(find(member(view, 1), "button", "Remove role"));
  await click(find(view, "button", "Add role"));
  const count = find<HTMLInputElement>(member(view, 2), "input[name=count]");
  assert.equal(count.min, "0");
  assert.equal(count.value, "0");
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.deepEqual(scenario.teams()[0].config.roles.map(r => [r.roleId, r.count]),
    [["role:reviewer", 1], ["role:rd", 0]]);
});

test("selects distinct skills per Team role in ConfigEditor", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Editor client={client} />);
  assert.match(member(view, 1).textContent!, /None selected — all skills synced on the machine are available/);
  assert.equal(member(view, 1).textContent!.includes("notes"), false);
  await click(checkbox(member(view, 1), "review"));
  await click(checkbox(member(view, 2), "deploy"));
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Saved"));
  const saved = scenario.control.requests.find(r => r.method === "team.update")!.params.input as { config: { roles: { skills: unknown }[] } };
  assert.deepEqual(saved.config.roles.map(role => role.skills), [
    [{ packId: "skill-pack:common", skill: "review" }],
    [{ packId: "skill-pack:common", skill: "deploy" }],
  ]);
  assert.equal(checkbox(member(view, 1), "review").checked, true);
  assert.equal(checkbox(member(view, 1), "deploy").checked, false);
  assert.equal(checkbox(member(view, 2), "deploy").checked, true);
});

test("marks invalid Team skill selections and allows removing individual items", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("skillPack.create", { name: "Toolbox", source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"], lockedCommit: null });
  await client.call("team.update", { id: team.id, config: { ...team.config, roles: [
    { ...team.config.roles[0], skills: [{ packId: "skill-pack:new1", skill: "lint" }, { packId: "skill-pack:common", skill: "deploy" }] },
    { ...team.config.roles[1], skills: [{ packId: "skill-pack:common", skill: "notes" }, { packId: "skill-pack:common", skill: "gone" }] },
  ] } });
  await client.call("skillPack.delete", { id: "skill-pack:new1" });
  const view = await mount(t, <Editor client={client} />);
  await until(view, () => view.textContent!.includes("Invalid:"));
  const first = find(member(view, 1), "[aria-label='Invalid skill selections']");
  assert.match(first.textContent!, /Invalid: lint: Pack deleted/);
  assert.match(first.textContent!, /Remove selections from deleted packs before changing role\./);
  const second = find(member(view, 2), "[aria-label='Invalid skill selections']");
  assert.match(second.textContent!, /notes \(Shared Skill\): Disabled or conflicted/);
  assert.match(second.textContent!, /gone \(Shared Skill\): Not in pack/);
  assert.equal(checkbox(member(view, 1), "deploy").checked, true);
  await click(find(second, "li", "gone").querySelector("button")!);
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Saved"));
  const saves = scenario.control.requests.filter(r => r.method === "team.update");
  const saved = saves.at(-1)!.params.input as { config: { roles: { skills: unknown }[] } };
  assert.deepEqual(saved.config.roles.map(role => role.skills), [
    [{ packId: "skill-pack:new1", skill: "lint" }, { packId: "skill-pack:common", skill: "deploy" }],
    [{ packId: "skill-pack:common", skill: "notes" }],
  ]);
});

test("renders skillsUnavailable card in conversation flow", limit, async t => {
  const scenario = skillScenario();
  scenario.startSession();
  const client = await connect(t, scenario);
  await scenario.control.until(() => client.store.getState().conversations["session:demo"]?.length === 1);
  const html = renderToStaticMarkup(<SessionWorkspace initialSessionId="session:demo" client={client} {...client.store.getState()} unsentMessages={{}}
    readTerminal={async () => ""} readManagerTerminal={async () => ""} />);
  const card = html.slice(html.indexOf("Skills unavailable"));
  assert.match(card, /3 selected skills could not be attached for RD:/);
  assert.match(card, /notes \(Shared Skill\): Disabled or conflicted/);
  assert.match(card, /triage: Pack deleted/);
  assert.match(card, /review \(Shared Skill\): Not synced on machine/);
});

test("skips invalid skills on update retry after confirmation", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Plan Skill");
  await click(find(card(), "button", "Update to latest"));
  await until(view, () => card().textContent!.includes("skipped on retry"));
  assert.match(find(card(), "[aria-label='Conflicting skills']").textContent!, /plan: invalid or duplicate name; skipped on retry/);
  assert.equal(scenario.packConfig("skill-pack:plans")!.lockedCommit, "1111111111111111111111111111111111111111");
  await click(find(card(), "button", "Retry with selection"));
  await until(view, () => card().textContent!.includes("pinned at 2222222"));
  assert.deepEqual(scenario.packConfig("skill-pack:plans")!.enabledSkills, ["brief"]);
  assert.deepEqual(scenario.control.requests.filter(r => r.method.startsWith("skillPack.") && r.method !== "skillPack.list")
    .map(r => r.method), ["skillPack.pin", "skillPack.update", "skillPack.pin"]);
});

test("batches disabling multiple conflicting skills from the same holder pack into one update", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", { name: "Toolbox", source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint", "format"], lockedCommit: null });
  const view = await mount(t, <Skills client={client} />);
  const preview = await previewTools(view);
  await type(find(preview, "input[name='name']"), "Toolbox Two");
  await click(checkbox(preview, "lint"));
  await click(checkbox(preview, "format"));
  await click(find(preview, "button", "Import"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, "[aria-label='Conflicting skills']");
  for (const name of ["lint", "format"])
    await click(find(choice, "label", `Keep here and disable ${name} in "Toolbox"`).querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => view.textContent!.includes('Imported "Toolbox Two"'));
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, []);
  assert.deepEqual(scenario.packConfig("skill-pack:new2")!.enabledSkills, ["lint", "format"]);
  assert.equal(scenario.control.requests.filter(r => r.method === "skillPack.update").length, 1);
});

test("reports disabled skill if pin fails after disabling conflicting skill", limit, async t => {
  const scenario = skillScenario();
  let pins = 0;
  scenario.control.handle("skillPack.pin", () => {
    if (++pins === 1) throw new FakeRpcError("Duplicate Skill name", 1004, { names: ["plan"] });
    throw new FakeRpcError("Source fetch failed", -32602);
  });
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Plan Skill");
  await click(find(card(), "button", "Update to latest"));
  await until(view, () => card().textContent!.includes("skipped on retry"));
  await click(find(card(), "button", "Retry with selection"));
  await until(view, () => card().textContent!.includes("Source fetch failed"));
  assert.match(find(card(), "[role='status']").textContent!, /Disabled plan in "Plan Skill"; Source fetch failed/);
  assert.deepEqual(scenario.packConfig("skill-pack:plans")!.enabledSkills, ["brief"]);
});

test("shows control-plane error when changing role with deleted pack selection", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("skillPack.create", { name: "Toolbox", source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"], lockedCommit: null });
  await client.call("team.update", { id: team.id, config: { ...team.config, roles: [
    { ...team.config.roles[0], skills: [{ packId: "skill-pack:new1", skill: "lint" }] }, team.config.roles[1]] } });
  await client.call("skillPack.delete", { id: "skill-pack:new1" });
  const view = await mount(t, <Editor client={client} />);
  await until(view, () => view.textContent!.includes("Remove selections from deleted packs before changing role."));
  find<HTMLSelectElement>(member(view, 1), "select[name='roleId']").value = "role:reviewer";
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Template deleted (skill-pack:new1)"));
  assert.deepEqual(scenario.teams()[0].config.roles[0].roleId, "role:rd");
});
