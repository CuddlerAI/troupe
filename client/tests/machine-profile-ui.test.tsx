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
const pack = (view: HTMLElement) => find(view, "[aria-label='Registered Machines and Sync Health']");
const step2Tab = (view: HTMLElement) => find(view, '[role="tab"]', /2\. Machines & Profiles/);
const machineSyncCard = (view: HTMLElement, name: string) =>
  find(pack(view), `article[aria-label="Machine ${name}"]`);
const rows = (view: HTMLElement, name?: string) => {
  const scope = name ? machineSyncCard(view, name) : pack(view);
  return [...scope.querySelectorAll("tbody tr")].map(row =>
    [...row.querySelectorAll("td")].map(cell => cell.textContent).join(" | "));
};
const unprofiled = (view: HTMLElement) =>
  [...pack(view).querySelectorAll(".skills-machine-card")].flatMap(card => {
    const problem = card.querySelector(".skills-machine-problem")?.textContent;
    const title = card.querySelector(".skills-machine-name")?.textContent;
    return problem && title ? [`${title}: ${problem}`] : [];
  }).sort();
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
  await click(step2Tab(view));
  assert.deepEqual(unprofiled(view), ["spare: No Machine Profile selected"]);
  const select = picker(view, "spare");
  assert.equal(select.value, "");
  assert.deepEqual(options(select), ["None", "Shared", "Plans only"]);
  assert.equal(picker(view, "worker").value, "machine-profile:common");
  await choose(select, "machine-profile:common");
  await click(find(machineSyncCard(view, "spare"), "button.skills-machine-expand-btn"));
  await until(view, () => rows(view, "spare").length === 2);
  assert.deepEqual(requests(scenario, "machine.syncSkills"), [{ machineId: "machine:spare", profileId: "machine-profile:common" }]);
  assert.deepEqual(rows(view, "spare"), [
    "deploy | Shared Skill | Missing | Missing | Missing | —",
    "review | Shared Skill | Missing | Missing | Missing | —",
  ]);
  assert.equal(picker(view, "spare").value, "machine-profile:common");
  assert.deepEqual(unprofiled(view), []);
});

test("clearing Machine Profile preserves other config fields and updates sync table", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await click(step2Tab(view));
  await click(find(machineSyncCard(view, "worker"), "button.skills-machine-expand-btn"));
  assert.equal(rows(view, "worker").length, 2);
  await choose(picker(view, "worker"), "");
  await until(view, () => rows(view, "worker").length === 0);
  assert.deepEqual(requests(scenario, "machine.update"), [{ id: "machine:worker", config: { name: "worker", canSleep: false, profileId: null } }]);
  assert.deepEqual(unprofiled(view), ["spare: No Machine Profile selected", "worker: No Machine Profile selected"]);
});

test("shows guidance when no Machine has a Machine Profile assigned", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await click(step2Tab(view));
  await choose(picker(view, "worker"), "");
  await choose(picker(view, "laptop"), "");
  await until(view, () => unprofiled(view).length === 3);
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
  await click(step2Tab(view));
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
  await click(step2Tab(view));
  await choose(picker(view, "spare"), "machine-profile:new1");
  await click(find(machineSyncCard(view, "spare"), "button.skills-machine-expand-btn"));
  await until(view, () => rows(view, "spare").length === 1);
  assert.deepEqual(rows(view, "spare"), [
    "review | Shared Skill | Missing | Missing | Missing | —",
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

test("MachineProfileModal Variant A supports search, Safe/Unselected filters, pack pills, accordion, right manifest, Clash/Scripts/Manual badges, and machine switch", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await click(step2Tab(view));

  const sharedCard = find(view, 'article[aria-label="Machine Profile Shared"]');
  await click(find(sharedCard, "button", "Edit"));
  const modal = () => find(view, 'dialog[open][aria-label="Edit Machine Profile Shared"]');
  assert.equal(find<HTMLInputElement>(modal(), "#mp-name").value, "Shared");

  const pills = find(modal(), '[role="tablist"][aria-label="Filter by Skill Pack"]');
  assert.match(pills.textContent!, /All packs/);
  assert.match(pills.textContent!, /Shared Skill/);
  assert.match(pills.textContent!, /Plan Skill/);

  const reviewRow = () => find(modal(), "label.mp-skill-row", /^review/);
  const deployRow = () => find(modal(), "label.mp-skill-row", /^deploy/);
  assert.match(reviewRow().textContent!, /Clash/);
  assert.match(reviewRow().textContent!, /Scripts/);
  assert.match(deployRow().textContent!, /Manual/);

  const workerMachine = () => find(modal(), "label.mp-machine-check", "worker");
  await click(workerMachine().querySelector("input")!);
  assert.equal(reviewRow().textContent!.includes("Clash"), false);
  await click(workerMachine().querySelector("input")!);
  assert.match(reviewRow().textContent!, /Clash/);

  await click(find(pills, '[role="tab"]', "Plan Skill"));
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 2);
  assert.equal(modal().querySelectorAll('section[aria-label="Pack Shared Skill"]').length, 0);
  await click(find(pills, '[role="tab"]', "All packs"));
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 4);

  const sharedToggle = find<HTMLButtonElement>(find(modal(), 'section[aria-label="Pack Shared Skill"]'), "button.mp-pack-toggle");
  await click(sharedToggle);
  assert.equal(sharedToggle.getAttribute("aria-expanded"), "false");

  const search = find<HTMLInputElement>(modal(), 'input[aria-label="Search skills"]');
  await type(search, "pull requests");
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 1);
  assert.match(modal().querySelector("label.mp-skill-row")!.textContent!, /^review/);
  assert.equal(
    find<HTMLButtonElement>(find(modal(), 'section[aria-label="Pack Shared Skill"]'), "button.mp-pack-toggle").getAttribute("aria-expanded"),
    "true",
  );
  await click(find(modal(), 'button[aria-label="Clear search"]'));
  assert.equal(search.value, "");
  await click(find<HTMLButtonElement>(find(modal(), 'section[aria-label="Pack Shared Skill"]'), "button.mp-pack-toggle"));

  const filterBar = find(modal(), '[role="group"][aria-label="Filter skills"]');
  await click(find(filterBar, "button", "Safe only"));
  assert.equal([...modal().querySelectorAll("label.mp-skill-row")].some(el => el.textContent?.startsWith("review")), false);
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 3);

  await click(find(filterBar, "button", "Unselected"));
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 2);
  assert.ok([...modal().querySelectorAll("label.mp-skill-row")].every(el => !el.textContent?.startsWith("review") && !el.textContent?.startsWith("deploy")));

  await type(search, "nonexistent-skill-xyz");
  assert.match(modal().textContent!, /No skills match the current filters/);
  await click(find(modal(), "button", "Reset filters"));
  assert.equal(search.value, "");
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 4);

  const planPackSection = () => find(modal(), 'section[aria-label="Pack Plan Skill"]');
  await click(find(planPackSection(), "button", "Select all"));
  assert.match(find(modal(), '[role="status"]').textContent!, /4 skills · Syncs to 2 machines/);
  assert.match(find(modal(), '[role="status"]').textContent!, /\+2/);

  await click(find(planPackSection(), "button", "Clear"));
  assert.match(find(modal(), '[role="status"]').textContent!, /2 skills · Syncs to 2 machines/);

  await type(search, "Plan Skill");
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 2);
  await type(search, "execution plans");
  assert.equal(modal().querySelectorAll("label.mp-skill-row").length, 1);
  await click(find(planPackSection(), "button", "Select matching"));
  await click(find(modal(), 'button[aria-label="Clear search"]'));
  assert.match(find(modal(), '[role="status"]').textContent!, /3 skills · Syncs to 2 machines/);
  assert.match(find(modal(), '[role="status"]').textContent!, /\+1/);

  const manifest = find(modal(), 'aside[aria-label="Selected skills and machine assignment"]');
  await click(find(manifest, 'button[aria-label="Remove deploy"]'));
  assert.match(find(modal(), '[role="status"]').textContent!, /\+1 \/ -1/);

  await click(find(manifest, "button", "Clear all"));
  assert.match(manifest.textContent!, /None selected — machines using this profile do not sync skills\./);
  assert.match(find(modal(), '[role="status"]').textContent!, /-2/);

  await click(find(planPackSection(), "button", "Select all"));
  const spareMachine = find(modal(), "label.mp-machine-check", "spare");
  await click(spareMachine.querySelector("input")!);
  assert.match(find(modal(), "label.mp-machine-check", "laptop").textContent!, /offline/);
  assert.match(find(modal(), "label.mp-machine-check", "laptop").textContent!, /queues until reconnect/i);

  await click(find(modal(), "button", "Save profile"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Edit Machine Profile Shared"]').length === 0);

  assert.deepEqual(requests(scenario, "machineProfile.update").at(-1), {
    id: "machine-profile:common",
    config: {
      name: "Shared",
      skills: [
        { packId: "skill-pack:plans", skill: "plan" },
        { packId: "skill-pack:plans", skill: "brief" },
      ],
    },
  });
  assert.ok(
    requests(scenario, "machine.syncSkills").some(req =>
      JSON.stringify(req) === JSON.stringify({ machineId: "machine:spare", profileId: "machine-profile:common" })),
  );

  const plansCard = find(view, 'article[aria-label="Machine Profile Plans only"]');
  await click(find(plansCard, "button", "Edit"));
  const plansModal = find(view, 'dialog[open][aria-label="Edit Machine Profile Plans only"]');
  const workerRowInPlans = () => find(plansModal, "label.mp-machine-check", "worker");
  assert.match(workerRowInPlans().textContent!, /\(currently Shared\)/);
  await click(workerRowInPlans().querySelector("input")!);
  assert.match(workerRowInPlans().textContent!, /Replaces "Shared"/);
  await click(find(plansModal, "button", "Cancel"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Edit Machine Profile Plans only"]').length === 0);
});

test("MachineProfileModal surfaces invalid selections, blocks saving deleted-pack entries, and supports Remove / Remove all", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario, async client => {
    await client.call("machineProfile.update", {
      id: "machine-profile:plans",
      config: {
        name: "Plans only",
        skills: [
          { packId: "skill-pack:plans", skill: "plan" },
          { packId: "skill-pack:common", skill: "notes" },
        ],
      },
    });
    await client.call("skillPack.delete", { id: "skill-pack:plans" });
  });
  await click(step2Tab(view));

  const plansCard = find(view, 'article[aria-label="Machine Profile Plans only"]');
  await click(find(plansCard, "button", "Edit"));
  const modal = () => find(view, 'dialog[open][aria-label="Edit Machine Profile Plans only"]');

  const invalidBox = () => find(modal(), '[aria-label="Invalid skill selections"]');
  assert.match(invalidBox().textContent!, /2 unavailable selections/);
  assert.match(invalidBox().textContent!, /plan: Pack deleted/);
  assert.match(invalidBox().textContent!, /notes \(Shared Skill\): Disabled or conflicted/);
  assert.match(invalidBox().textContent!, /Remove selections from deleted packs before saving\./);

  const updatesBefore = requests(scenario, "machineProfile.update").length;
  await click(find(modal(), "button", "Save profile"));
  assert.equal(requests(scenario, "machineProfile.update").length, updatesBefore, "Saving must be blocked while packDeleted selection exists");
  assert.match(find(modal(), ".mp-submit-error[role='alert']").textContent!, /Remove selections from deleted packs before saving\./);

  await click(find(invalidBox(), ".mp-invalid-item", "notes").querySelector("button")!);
  assert.match(invalidBox().textContent!, /1 unavailable selection/);
  await click(find(invalidBox(), "button", "Remove all"));
  assert.equal(modal().querySelector('[aria-label="Invalid skill selections"]'), null);

  await click(find(modal(), "button", "Save profile"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Edit Machine Profile Plans only"]').length === 0);
  assert.deepEqual(requests(scenario, "machineProfile.update").at(-1), {
    id: "machine-profile:plans",
    config: { name: "Plans only", skills: [] },
  });
});

test("MachineProfileModal shows empty catalog guidance when no skills are enabled", limit, async t => {
  const scenario = skillScenario();
  scenario.enablePackOnServer("skill-pack:common", [], false);
  scenario.enablePackOnServer("skill-pack:plans", [], true);
  const view = await open(t, scenario);

  await click(find(view, "button", "New Profile"));
  const modal = find(view, 'dialog[open][aria-label="New Machine Profile"]');
  assert.match(modal.textContent!, /No enabled skills available yet\./);
  assert.match(modal.textContent!, /1\. Skill Packs/);
  await click(find(modal, "button", "Cancel"));
});

test("MachineProfileModal validates blank name, creates new profile, unassigns machines, handles deleted machine profile, and resets searchCollapsed", limit, async t => {
  const scenario = skillScenario();
  const view = await open(t, scenario);
  await click(step2Tab(view));

  await click(find(view, ".settings-subbar-actions button", "New Profile"));
  const newModal = () => find(view, 'dialog[open][aria-label="New Machine Profile"]');

  const search = find<HTMLInputElement>(newModal(), 'input[aria-label="Search skills"]');
  await type(search, "review");
  const enterEvent = new page.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
  await act(async () => { search.dispatchEvent(enterEvent as never); });
  assert.equal(enterEvent.defaultPrevented, true, "Pressing Enter in MachineProfileModal search input must not submit the form");

  const sharedToggleInSearch = () => find<HTMLButtonElement>(find(newModal(), 'section[aria-label="Pack Shared Skill"]'), "button.mp-pack-toggle");
  await click(sharedToggleInSearch());
  assert.equal(sharedToggleInSearch().getAttribute("aria-expanded"), "false");
  await click(find(newModal(), 'button[aria-label="Clear search"]'));
  await type(search, "review");
  assert.equal(sharedToggleInSearch().getAttribute("aria-expanded"), "true");
  await click(sharedToggleInSearch());
  assert.equal(sharedToggleInSearch().getAttribute("aria-expanded"), "false");
  await type(search, "nonexistent-skill-xyz");
  await click(find(newModal(), "button", "Reset filters"));
  await type(search, "review");
  assert.equal(sharedToggleInSearch().getAttribute("aria-expanded"), "true");
  await click(find(newModal(), 'button[aria-label="Clear search"]'));

  const nameInput = find<HTMLInputElement>(newModal(), "#mp-name");
  await type(nameInput, "   ");
  const createsBefore = requests(scenario, "machineProfile.create").length;
  await click(find(newModal(), "button", "Save profile"));
  assert.equal(requests(scenario, "machineProfile.create").length, createsBefore);
  assert.match(find(newModal(), ".mp-submit-error[role='alert']").textContent!, /Enter a Machine Profile name\./);

  await type(nameInput, "Linux Dev");
  await click(find(newModal(), "label.mp-skill-row", /^plan/).querySelector("input")!);
  await click(find(newModal(), "label.mp-machine-check", "spare").querySelector("input")!);
  await click(find(newModal(), "button", "Save profile"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="New Machine Profile"]').length === 0);

  assert.deepEqual(requests(scenario, "machineProfile.create").at(-1), {
    name: "Linux Dev",
    skills: [{ packId: "skill-pack:plans", skill: "plan" }],
  });
  assert.ok(
    requests(scenario, "machine.syncSkills").some(req =>
      JSON.stringify(req) === JSON.stringify({ machineId: "machine:spare", profileId: "machine-profile:new1" })),
  );

  const sharedCard = find(view, 'article[aria-label="Machine Profile Shared"]');
  await click(find(sharedCard, "button", "Edit"));
  const editModal = () => find(view, 'dialog[open][aria-label="Edit Machine Profile Shared"]');
  const workerRow = () => find(editModal(), "label.mp-machine-check", "worker");
  await click(workerRow().querySelector("input")!);
  assert.match(workerRow().textContent!, /Unassigns on save/);
  await click(find(editModal(), "button", "Save profile"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Edit Machine Profile Shared"]').length === 0);
  assert.ok(
    requests(scenario, "machine.update").some(req => {
      const entry = req as { id: string; config: { profileId: string | null } };
      return entry.id === "machine:worker" && entry.config.profileId === null;
    }),
  );

  scenario.deleteProfile("machine-profile:new1");
  await click(find(view, ".settings-subbar-actions button", "New Profile"));
  const deletedModal = find(view, 'dialog[open][aria-label="New Machine Profile"]');
  const spareRow = () => find(deletedModal, "label.mp-machine-check", "spare");
  assert.match(spareRow().textContent!, /Deleted profile \(machine-profile:new1\)/);
  assert.equal(spareRow().textContent!.includes("Not assigned to a profile"), false);
  await click(spareRow().querySelector("input")!);
  assert.match(spareRow().textContent!, /Replaces deleted profile \(machine-profile:new1\)/);
  await click(find(deletedModal, "button", "Cancel"));
});

test("Machine Profile card caps visible skill badges at 6 with independent expand/collapse per profile", limit, async t => {
  const scenario = skillScenario();
  const tenSkills = Array.from({ length: 10 }, (_, idx) => ({
    packId: "skill-pack:common",
    skill: `skill-${String(idx + 1).padStart(2, "0")}`,
  }));
  const eightSkills = Array.from({ length: 8 }, (_, idx) => ({
    packId: "skill-pack:plans",
    skill: `plan-skill-${idx + 1}`,
  }));
  const sixSkills = Array.from({ length: 6 }, (_, idx) => ({
    packId: "skill-pack:plans",
    skill: `exact-six-${idx + 1}`,
  }));
  const view = await open(t, scenario, async client => {
    await client.call("machineProfile.update", {
      id: "machine-profile:plans",
      config: { name: "Plans only", skills: tenSkills },
    });
    await client.call("machineProfile.create", { name: "Heavy", skills: eightSkills });
    await client.call("machineProfile.create", { name: "Exact Six", skills: sixSkills });
  });
  await click(step2Tab(view));

  const sharedCard = find(view, 'article[aria-label="Machine Profile Shared"]');
  assert.equal(sharedCard.querySelectorAll(".mp-card-skills .badge.badge-mono").length, 2);
  assert.equal(sharedCard.querySelector("button.mp-card-skills-toggle"), null);

  const exactSixCard = find(view, 'article[aria-label="Machine Profile Exact Six"]');
  assert.equal(exactSixCard.querySelectorAll(".mp-card-skills .badge.badge-mono").length, 6);
  assert.equal(exactSixCard.querySelector("button.mp-card-skills-toggle"), null);

  const plansCard = () => find(view, 'article[aria-label="Machine Profile Plans only"]');
  const heavyCard = () => find(view, 'article[aria-label="Machine Profile Heavy"]');

  const initialPlansBadges = [...plansCard().querySelectorAll(".mp-card-skills .badge.badge-mono")];
  assert.equal(initialPlansBadges.length, 6);
  assert.equal(initialPlansBadges[0].getAttribute("title"), "skill-01");
  const plansToggle = () => find<HTMLButtonElement>(plansCard(), "button.mp-card-skills-toggle");
  assert.equal(plansToggle().textContent, "+4 more");
  assert.equal(plansToggle().getAttribute("aria-expanded"), "false");
  assert.equal(plansToggle().getAttribute("aria-label"), "Show all 10 skills in Plans only");

  assert.equal(heavyCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 6);
  const heavyToggle = () => find<HTMLButtonElement>(heavyCard(), "button.mp-card-skills-toggle");
  assert.equal(heavyToggle().textContent, "+2 more");
  assert.equal(heavyToggle().getAttribute("aria-expanded"), "false");

  await click(plansToggle());
  assert.equal(plansCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 10);
  assert.equal(plansToggle().textContent, "Show less");
  assert.equal(plansToggle().getAttribute("aria-expanded"), "true");
  assert.equal(plansToggle().getAttribute("aria-label"), "Show fewer skills in Plans only");
  assert.equal(heavyCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 6);
  assert.equal(heavyToggle().textContent, "+2 more");

  await click(heavyToggle());
  assert.equal(heavyCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 8);
  assert.equal(heavyToggle().textContent, "Show less");

  await click(plansToggle());
  assert.equal(plansCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 6);
  assert.equal(plansToggle().textContent, "+4 more");
  assert.equal(plansToggle().getAttribute("aria-expanded"), "false");
  assert.equal(heavyCard().querySelectorAll(".mp-card-skills .badge.badge-mono").length, 8);
  assert.equal(heavyToggle().textContent, "Show less");
});
