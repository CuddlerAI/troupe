import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ConfigEditor } from "../src/config-editor";
import { ControlClient } from "../src/control-client";
import type { MachineApi } from "../src/machine-api";
import { MachineList } from "../src/machine-list";
import { SkillPackPage } from "../src/skill-packs";
import { skillScenario } from "./skill-scenario";

Object.assign(globalThis, { FormData: page.FormData, localStorage: page.localStorage });

type Scenario = ReturnType<typeof skillScenario>;
const limit = { timeout: 10_000 };

const api: MachineApi = {
  localHc: async () => ({ supported: true, version: "0.1.22" }),
  localName: async () => "Studio",
  installLocalHc: async () => {},
  register: async () => ({ kind: "ready", id: "local" }),
  remove: async () => {},
  login: () => ({ write() {}, close() {} }),
};

function Pages({ client }: { client: ControlClient }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <><ConfigEditor client={client} snapshot={snapshot} /><MachineList client={client} api={api} visible />
    <SkillPackPage client={client} snapshot={snapshot} /></>;
}

async function open(t: TestContext, scenario: Scenario, ready?: (client: ControlClient) => Promise<void>) {
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  await ready?.(client);
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<Pages client={client} />));
  await until(container, () => container.querySelectorAll("[aria-label='Machines'] article").length === 3);
  return container;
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

const machine = (view: HTMLElement, name: string) =>
  find(find(view, "[aria-label='Machines']"), "article", new RegExp("^" + name));
const picker = (view: HTMLElement, name: string) =>
  machine(view, name).querySelector<HTMLSelectElement>("[aria-label='Machine Profile'] select")!;
const options = (select: HTMLSelectElement) => [...select.querySelectorAll("option")].map(o => o.textContent);
const pack = (view: HTMLElement) => find(view, "[aria-label='Skill Pack Shared Skill']");
const rows = (view: HTMLElement) => [...pack(view).querySelectorAll("tbody tr")].map(row =>
  [...row.querySelectorAll("td")].map(cell => cell.textContent).join(" | "));
const unprofiled = (view: HTMLElement) =>
  [...pack(view).querySelectorAll(".skill-sync-unprofiled li")].map(item => item.textContent).sort();
const requests = (scenario: Scenario, method: string) =>
  scenario.control.requests.filter(r => r.method === method).map(r => r.params.input);

async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(select), "value")!.set!.call(select, value);
    select.dispatchEvent(new page.Event("change", { bubbles: true }) as never);
  });
}

test("assigning Machine Profile to spare adds claude, codex, and agy sync rows", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  assert.deepEqual(unprofiled(view), ["spare: No Machine Profile selected"]);
  const select = picker(view, "spare");
  assert.equal(select.value, "");
  assert.deepEqual(options(select), ["None", "Shared", "Plans only"]);
  assert.equal(picker(view, "worker").value, "machine-profile:common");
  await choose(select, "machine-profile:common");
  await until(view, () => rows(view).length === 6);
  assert.deepEqual(requests(scenario, "machine.syncSkills"), [{ machineId: "machine:spare", profileId: "machine-profile:common" }]);
  assert.deepEqual(rows(view).slice(3), [
    "spare | claude | Missing | Missing",
    "spare | codex | Missing | Missing",
    "spare | agy | Missing | Missing",
  ]);
  assert.equal(picker(view, "spare").value, "machine-profile:common");
  assert.deepEqual(unprofiled(view), []);
});

test("clearing Machine Profile preserves other config fields and updates sync table", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await choose(picker(view, "worker"), "");
  await until(view, () => rows(view).length === 1);
  assert.deepEqual(requests(scenario, "machine.update"), [{ id: "machine:worker", config: { name: "worker", canSleep: false, profileId: null } }]);
  assert.deepEqual(rows(view), ["laptop (offline, syncs on reconnect) | claude | Missing | Missing"]);
  assert.deepEqual(unprofiled(view), ["spare: No Machine Profile selected", "worker: No Machine Profile selected"]);
});

test("shows guidance when no Machine has a Machine Profile assigned", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await choose(picker(view, "worker"), "");
  await until(view, () => rows(view).length === 1);
  await choose(picker(view, "laptop"), "");
  await until(view, () => rows(view).length === 0);
  assert.match(pack(view).textContent!, /No machines are syncing skills from this pack yet\./);
  assert.match(pack(view).textContent!, /Assign a Machine Profile in Machines & Models/);
  assert.deepEqual(unprofiled(view), ["laptop: No Machine Profile selected", "spare: No Machine Profile selected", "worker: No Machine Profile selected"]);
});

test("reports saved profile when subsequent skill sync fails", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  scenario.failSync("Skill sync failed: Connection lost");
  await choose(picker(view, "spare"), "machine-profile:plans");
  const card = machine(view, "spare");
  await until(view, () => !!card.querySelector("[role=alert]"));
  assert.equal(card.querySelector("[role=alert]")!.textContent, "Selected Machine Profile \"Plans only\", Skill sync failed: Connection lost");
  assert.equal(scenario.machineConfig("machine:spare")!.profileId, "machine-profile:plans");
  assert.equal(picker(view, "spare").value, "machine-profile:plans");
});

test("reverts picker and shows error when control plane rejects selection", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  scenario.rejectSync("Machine busy with another operation");
  await choose(picker(view, "spare"), "machine-profile:plans");
  const card = machine(view, "spare");
  await until(view, () => !!card.querySelector("[role=alert]"));
  assert.equal(card.querySelector("[role=alert]")!.textContent, "Machine busy with another operation");
  assert.equal(scenario.machineConfig("machine:spare")!.profileId, null);
  assert.equal(picker(view, "spare").value, "");
});

test("flags deleted Machine Profile in both picker and sync table", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  scenario.deleteProfile("machine-profile:common");
  await until(view, () => unprofiled(view).length === 3);
  assert.deepEqual(unprofiled(view), [
    "laptop: Machine Profile deleted (machine-profile:common)",
    "spare: No Machine Profile selected",
    "worker: Machine Profile deleted (machine-profile:common)",
  ]);
  const select = picker(view, "worker");
  assert.equal(select.value, "machine-profile:common");
  assert.deepEqual(options(select), ["None", "Machine Profile deleted (machine-profile:common)", "Plans only"]);
});

test("hides empty selector when no Machine Profiles exist", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  scenario.deleteProfile("machine-profile:common");
  scenario.deleteProfile("machine-profile:plans");
  await until(view, () => !picker(view, "spare"));
  assert.match(machine(view, "spare").textContent!, /No Machine Profiles yet/);
  assert.equal(picker(view, "worker")!.value, "machine-profile:common");
});

const button = (root: HTMLElement, text: string) => {
  const found = [...root.querySelectorAll<HTMLButtonElement>("button")].filter(b => b.textContent === text);
  if (found.length !== 1) throw Error(`Found ${found.length} buttons for ${text}`);
  return found[0];
};
const editor = (view: HTMLElement) => find(view, "[aria-label='Configuration']");
const box = (root: HTMLElement, name: string) => find(root, "label", new RegExp("^" + name + "$")).querySelector("input")!;
const click = (element: HTMLElement) => act(async () => element.click());
async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
    input.dispatchEvent(new page.Event("input", { bubbles: true }) as never);
  });
}
async function profilePage(view: HTMLElement) {
  await click(button(editor(view), "Machine Profile"));
  return editor(view);
}

test("creates Machine Profile in ConfigEditor and syncs skills when selected on machine", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  const page = await profilePage(view);
  assert.deepEqual([...page.querySelectorAll("aside button")].map(b => b.textContent), ["New Machine Profile", "Shared", "Plans only", "Refresh"]);
  await click(button(page, "New Machine Profile"));
  assert.match(page.textContent!, /None selected — machines with this Machine Profile will not sync skills/);
  await type(find<HTMLInputElement>(page, "label", /^Name/).querySelector("input")!, "Review only");
  await click(box(page, "review"));
  assert.match(page.textContent!, /1 selected/);
  await click(find(page, "button.config-save"));
  await until(view, () => page.textContent!.includes("Saved"));
  assert.deepEqual(requests(scenario, "machineProfile.create"), [{ name: "Review only", skills: [{ packId: "skill-pack:common", skill: "review" }] }]);
  await until(view, () => options(picker(view, "spare")).includes("Review only"));
  await choose(picker(view, "spare"), "machine-profile:new1");
  await until(view, () => rows(view).length === 6);
  assert.deepEqual(rows(view).filter(row => row.startsWith("spare")), [
    "spare | claude | Missing | —", "spare | codex | Missing | —", "spare | agy | Missing | —",
  ]);
});

test("updates existing Machine Profile via machineProfile.update", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  const page = await profilePage(view);
  await click(button(page, "Shared"));
  assert.equal(box(page, "review").checked, true);
  assert.equal(box(page, "deploy").checked, true);
  assert.match(page.textContent!, /2 selected/);
  await click(box(page, "deploy"));
  await click(find(page, "button.config-save"));
  await until(view, () => page.textContent!.includes("Saved"));
  assert.deepEqual(requests(scenario, "machineProfile.update"), [
    { id: "machine-profile:common", config: { name: "Shared", skills: [{ packId: "skill-pack:common", skill: "review" }] } },
  ]);
});

test("flags deleted pack selection in Machine Profile and saves after removal", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario, client => client.call("skillPack.delete", { id: "skill-pack:plans" }).then(() => {}));
  const page = await profilePage(view);
  await click(button(page, "Plans only"));
  const invalid = find(page, "[aria-label='Invalid skill selections']");
  assert.match(invalid.textContent!, /Invalid: plan: Pack deleted/);
  assert.match(invalid.textContent!, /Remove selections from deleted packs before saving\./);
  await click(find(page, "button.config-save"));
  await until(view, () => !!page.querySelector("[role=status]"));
  assert.equal(find(page, "[role=status]").textContent, "Template deleted (skill-pack:plans)");
  await click(find(invalid, "li", "plan").querySelector("button")!);
  await click(find(page, "button.config-save"));
  await until(view, () => page.textContent!.includes("Saved"));
  assert.deepEqual(requests(scenario, "machineProfile.update").at(-1), { id: "machine-profile:plans", config: { name: "Plans only", skills: [] } });
});
