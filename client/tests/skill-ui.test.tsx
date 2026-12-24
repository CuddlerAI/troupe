import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { ControlClient } from "../src/control-client";
import { ConfigEditor } from "../src/config-editor";
import { RoleConfigDrawer } from "../src/role-config-drawer";
import { SessionWorkspace } from "../src/session-workspace";
import { SkillPackPage, countSkillEffectiveWarnings } from "../src/skill-packs";
import { useEffectiveSkills } from "../src/skills-effective-drawer";
import { canonicalSkillSource, inferPackName } from "../src/skills-modals";
import type { EffectiveSkillsParams, SkillPackUpdatePreview } from "../src/generated/contract";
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
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(element));
  return container;
}

function Skills({
  client,
  highlightPackId,
  highlightSeq,
  onNotify,
}: {
  client: ControlClient;
  highlightPackId?: string;
  highlightSeq?: number;
  onNotify?: (message: string, tone?: "info" | "success" | "error") => void;
}) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <SkillPackPage
    client={client}
    snapshot={snapshot}
    highlightPackId={highlightPackId}
    highlightSeq={highlightSeq}
    onNotify={onNotify}
  />;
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

async function select(el: HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")!.set!.call(el, value);
    el.dispatchEvent(new page.Event("change", { bubbles: true }) as never);
  });
}

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

async function expandPack(view: HTMLElement, name: string) {
  const card = find(view, "article", name);
  const toggle = find<HTMLButtonElement>(card, "button.skill-pack-toggle");
  if (toggle.getAttribute("aria-expanded") === "false") await click(toggle);
  return find(view, "article", name);
}

const previewCheckbox = (root: HTMLElement, name: string) =>
  find<HTMLInputElement>(root, "label", new RegExp("^" + name)).querySelector("input")!;

const switchInput = (root: HTMLElement, name: string) =>
  find<HTMLElement>(root, `label[aria-label="Enable ${name}"]`).querySelector<HTMLInputElement>("input")!;

test("canonicalSkillSource and inferPackName match backend normalization rules", () => {
  const githubCases = [
    "https://github.com/AcmeOrg/Skill-Pack.git",
    "https://GITHUB.COM/acmeorg/skill-pack/",
    "https://user:token@github.com:443/acmeorg/skill-pack.GIT/",
    "git@github.com:AcmeOrg/skill-pack.git",
    "ssh://git@github.com:22/acmeorg/skill-pack",
    "git://github.com:9418/acmeorg/skill-pack.git",
  ];
  for (const url of githubCases) {
    assert.equal(canonicalSkillSource({ kind: "git", url }), "git:github.com/acmeorg/skill-pack", url);
  }

  assert.equal(
    canonicalSkillSource({ kind: "git", url: "https://git.corp.local:8443/Team/MyPack.git/" }),
    "git:git.corp.local:8443/Team/MyPack",
  );
  assert.equal(
    canonicalSkillSource({ kind: "git", url: "ssh://git@git.corp.local:2222/Team/MyPack.git" }),
    "git:git.corp.local:2222/Team/MyPack",
  );
  assert.equal(
    canonicalSkillSource({ kind: "git", url: "  gitlab.com:Org/Repo.git  " }),
    "git:gitlab.com/org/repo",
  );
  assert.equal(
    canonicalSkillSource({ kind: "directory", path: "  /packs//tools///  " }),
    "dir:/packs/tools",
  );
  assert.equal(
    canonicalSkillSource({ kind: "directory", path: "/// " }),
    "dir:/",
  );

  assert.equal(inferPackName({ kind: "git", url: "https://github.com/org/my-skills.git/" }), "my-skills");
  assert.equal(inferPackName({ kind: "git", url: "git@github.com:org/team-pack.GIT" }), "team-pack");
  assert.equal(inferPackName({ kind: "directory", path: "/packs/tools/" }), "tools");
  assert.equal(inferPackName({ kind: "directory", path: "   " }), "skill-pack");
  assert.equal(
    canonicalSkillSource({ kind: "git", url: "https://github.com/org/skills.git?ref=main#readme" }),
    "git:github.com/org/skills",
  );
  assert.equal(
    inferPackName({ kind: "git", url: "https://github.com/org/skills.git?ref=main#readme" }),
    "skills",
  );
  assert.equal(
    canonicalSkillSource({ kind: "git", url: "git@[2001:db8::1]:org/repo.git" }),
    "git:[2001:db8::1]/org/repo",
  );
  assert.equal(
    canonicalSkillSource({ kind: "git", url: "ssh://git@[2001:db8::1]/org/repo" }),
    "git:[2001:db8::1]/org/repo",
  );

  for (const [path, expectedCanonical, expectedName] of [
    ["/tmp/\u6280\u80fd", "dir:/tmp/\u6280\u80fd", "\u6280\u80fd"],
    ["/tmp/\u6280\u80fd.git", "dir:/tmp/\u6280\u80fd.git", "\u6280\u80fd"],
    ["/tmp/\u4e2d\u6587ab", "dir:/tmp/\u4e2d\u6587ab", "\u4e2d\u6587ab"],
    ["/tmp/\u4e2da", "dir:/tmp/\u4e2da", "\u4e2da"],
    ["/tmp/\u6280", "dir:/tmp/\u6280", "\u6280"],
    ["/tmp/\u{1f680}x", "dir:/tmp/\u{1f680}x", "\u{1f680}x"],
  ] as const) {
    const source = { kind: "directory" as const, path };
    assert.equal(canonicalSkillSource(source), expectedCanonical, path);
    assert.equal(inferPackName(source), expectedName, path);
  }
  for (const [url, expectedCanonical, expectedName] of [
    ["git@github.com:org/\u6280\u80fd", "git:github.com/org/\u6280\u80fd", "\u6280\u80fd"],
    ["git@github.com:org/\u6280\u80fd.git", "git:github.com/org/\u6280\u80fd", "\u6280\u80fd"],
    ["file:///tmp/\u6280\u80fd", "git:file:///tmp/\u6280\u80fd", "\u6280\u80fd"],
    ["file:///tmp/\u6280\u80fd.git/", "git:file:///tmp/\u6280\u80fd", "\u6280\u80fd"],
    ["file:///tmp/\u4e2d\u6587ab", "git:file:///tmp/\u4e2d\u6587ab", "\u4e2d\u6587ab"],
    ["file:///tmp/\u4e2da", "git:file:///tmp/\u4e2da", "\u4e2da"],
    ["file:///tmp/\u6280", "git:file:///tmp/\u6280", "\u6280"],
  ] as const) {
    const source = { kind: "git" as const, url };
    assert.equal(canonicalSkillSource(source), expectedCanonical, url);
    assert.equal(inferPackName(source), expectedName, url);
  }
});

test("imports multi-skill pack asynchronously in-page, auto-expands on ready, and toggles skills individually", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const notices: string[] = [];
  const view = await mount(t, <Skills client={client} onNotify={msg => notices.push(msg)} />);

  assert.equal(find(view, "article", "Shared Skill").querySelector(".skill-grid-2"), null, "Packs start collapsed");
  assert.equal(find(view, "article", "Plan Skill").querySelector(".skill-grid-2"), null, "Packs start collapsed");

  await click(find(view, "button", "+ Import Pack"));
  const dialog = find(view, 'dialog[open][aria-label="Import Skill Pack"]');
  assert.equal(dialog.textContent!.includes("Preview"), false, "Variant A modal removes Preview step");
  await select(find<HTMLSelectElement>(dialog, 'select[name="kind"]'), "directory");
  await type(find(dialog, 'input[name="address"]'), "/packs/tools");
  await click(find(dialog, "button.skill-import-custom-btn"));
  await type(find(dialog, 'input[name="name"]'), "Toolbox");
  await click(find(dialog, "button", "Import Pack"));

  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);
  const started = scenario.control.requests.find(r => r.method === "skillPack.startImport")!;
  assert.deepEqual(started.params.input, {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
  });

  const jobCard = () => find(view, 'article[aria-label="Importing Toolbox"]');
  await until(view, () => view.textContent!.includes("Importing..."));
  assert.match(jobCard().textContent!, /1\. Shallow clone \(--depth=1\)/);
  assert.match(find(view, '[role="tab"]', /1\. Skill Packs/).textContent!, /1 importing/);

  await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
  assert.match(find(view, '[role="tab"]', /1\. Skill Packs/).textContent!, /1 importing/);
  await click(find(view, '[role="tab"]', /1\. Skill Packs/));

  await act(async () => { scenario.advanceImport("skill-import:1", "scanning"); });
  assert.ok(find(jobCard(), ".skill-importing-step.active", "2. Scan SKILL.md"));

  await act(async () => { scenario.completeImport("skill-import:1"); });
  await until(view, () => view.querySelectorAll('article[aria-label="Skill Pack Toolbox"] .skill-grid-2').length === 1);
  assert.equal(view.querySelectorAll('article[aria-label="Importing Toolbox"]').length, 0);
  assert.ok(notices.some(msg => msg.includes('"Toolbox" ready (6 skills found, 0 enabled)')));

  const card = () => find(view, "article", "Toolbox");
  assert.ok(card().className.includes("settings-card-highlight"));
  assert.ok(card().className.includes("skill-pack-just-imported"));
  assert.match(card().textContent!, /Just imported/);
  assert.match(card().textContent!, /Security audit notices/);
  assert.match(card().textContent!, /Conflicts with a reserved claude name/);
  assert.match(card().textContent!, /Duplicate skill name inside this pack/);
  assert.match(card().textContent!, /Conflicts with enabled skill in pack "Shared Skill"/);
  assert.equal(switchInput(card(), "ship").disabled, true);
  assert.equal(switchInput(card(), "lint").checked, false);
  assert.equal(switchInput(card(), "format").checked, false);

  await click(switchInput(card(), "lint"));
  await until(view, () => switchInput(card(), "lint").checked);
  assert.equal(card().className.includes("skill-pack-just-imported"), false);
  await click(switchInput(card(), "format"));
  await until(view, () => switchInput(card(), "format").checked);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["lint", "format"]);
  await click(switchInput(card(), "lint"));
  await until(view, () => !switchInput(card(), "lint").checked);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["format"]);
});

test("resolves enabling conflict in-page by disabling conflicting skill in existing pack", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: [],
    lockedCommit: null,
  });
  const view = await mount(t, <Skills client={client} />);
  const card = await expandPack(view, "Toolbox");
  await click(switchInput(card, "review"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  assert.match(choice.textContent!, /review/);
  await click(find(choice, "label", 'Keep here and disable review in "Shared Skill"').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => !view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["deploy"]);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["review"]);
});

test("reports already-disabled conflict holder when retry fails", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: [],
    lockedCommit: null,
  });
  let targetCalls = 0;
  const origRequests = scenario.control.requests.length;
  scenario.control.handle("skillPack.update", ({ id, config }) => {
    if (id === "skill-pack:new1") {
      if (++targetCalls === 1) throw new FakeRpcError("Duplicate Skill name", 1004, { names: ["review"] });
      throw new FakeRpcError("Source fetch failed", -32602);
    }
    const pack = scenario.packConfig(id)!;
    pack.enabledSkills = config.enabledSkills;
    return {
      id,
      config,
      availableCommit: null,
      skills: [],
      installations: [],
      teamIds: [],
    };
  });
  const view = await mount(t, <Skills client={client} />);
  const card = await expandPack(view, "Toolbox");
  await click(switchInput(card, "review"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  await click(find(choice, "label", 'Keep here and disable review in "Shared Skill"').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => view.textContent!.includes("Source fetch failed"));
  assert.match(find(card, "[role='status']", "Source fetch failed").textContent!, /Disabled review in "Shared Skill"; Source fetch failed/);
  assert.ok(scenario.control.requests.slice(origRequests).some(r => r.method === "skillPack.update"));
});

test("resolves toggle conflict by keeping existing pack enabled", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"],
    lockedCommit: null,
  });
  const view = await mount(t, <Skills client={client} />);
  await until(view, () => view.textContent!.includes("Toolbox"));
  const card = () => find(view, "article", "Toolbox");
  await expandPack(view, "Toolbox");
  await click(switchInput(card(), "review"));
  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  await click(find(choice, "label", 'Keep in "Shared Skill" and leave review off here').querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => !view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["review", "deploy"]);
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, ["lint"]);
  assert.equal(switchInput(card(), "review").checked, false);
});

const rowText = (table: HTMLElement) => [...table.querySelectorAll("tbody tr")].map(row =>
  [...row.querySelectorAll("td")].map(cell => cell.textContent).join(" | "));

test("Step 2 collapses all machines by default, supports independent multi-expand, inline profile assignment, and clean control plane labels", limit, async t => {
  const local = "9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  const other = "5b20d6e1f93a47c8a0e4b6d2c1f8e795";
  const scenario = skillScenario();
  scenario.control.controlMachineId = "machine:" + local;
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  scenario.syncCore(local);
  scenario.syncCore(other);

  await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
  const machinesPanel = find(view, 'section[aria-label="Registered Machines and Sync Health"]');
  assert.equal(machinesPanel.querySelectorAll("table").length, 0, "All machine sync lists must start collapsed");
  assert.equal(machinesPanel.textContent!.includes(local), false, "Control plane hc core ID must not leak");
  assert.match(machinesPanel.textContent!, /Control plane/);
  assert.match(machinesPanel.textContent!, new RegExp(`Unregistered machine machine:${other}`));
  assert.match(machinesPanel.textContent!, /Delivery per CLI:/);

  const workerCard = find(machinesPanel, 'article[aria-label="Machine worker"]');
  const cpCard = find(machinesPanel, 'article[aria-label="Machine Control plane"]');
  await click(find(workerCard, "button.skills-machine-expand-btn"));
  await click(find(cpCard, "button.skills-machine-expand-btn"));
  assert.equal(machinesPanel.querySelectorAll("table").length, 2, "Multiple machines expand independently");

  const workerTable = find(workerCard, "table");
  assert.deepEqual(rowText(workerTable), [
    "deploy | Shared Skill | Outdated | Synced | — | —",
    "review | Shared Skill | Synced | Conflict | — | Resolve",
  ]);

  const spareCard = find(machinesPanel, 'article[aria-label="Machine spare"]');
  const spareSelect = find<HTMLSelectElement>(spareCard, 'select[aria-label="Machine Profile for spare"]');
  await select(spareSelect, "machine-profile:common");
  await until(view, () => scenario.machineConfig("machine:spare")!.profileId === "machine-profile:common");
  assert.ok(scenario.control.requests.some(r => r.method === "machine.syncSkills"));
});

test("Review update modal displays diff, script alert, impacted profiles/teams, and pins on confirm", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Shared Skill");
  assert.match(card().textContent!, /@a1b2c3d/);
  assert.match(card().textContent!, /Update @f9e8d7c/);
  assert.equal(scenario.control.requests.some(r => r.method === "skillPack.pin"), false);

  await click(find(card(), "button", "Review update"));
  const modal = find(view, 'dialog[open][aria-label="Review update for Shared Skill"]');
  await until(view, () => modal.textContent!.includes("+1 added"));
  assert.match(modal.textContent!, /~1 modified/);
  assert.match(modal.textContent!, /-1 removed/);
  assert.match(modal.textContent!, /Scripts, executables, or external references changed/);
  assert.match(modal.textContent!, /scripts\/lint\.py/);
  assert.match(modal.textContent!, /Removed skills affect existing configurations/);
  assert.match(modal.textContent!, /Shared/);
  assert.match(modal.textContent!, /Running Worktrees keep their frozen copies unaffected/);

  await click(find(modal, "button", "Pin & Sync"));
  await until(view, () => card().textContent!.includes("@f9e8d7c") && !card().textContent!.includes("Update @"));
  const pin = scenario.control.requests.find(r => r.method === "skillPack.pin")!;
  assert.deepEqual(pin.params.input, { packId: "skill-pack:common", commit: "f9e8d7c6b5a40312233445566778899aabbccdde" });
  assert.deepEqual(scenario.packConfig("skill-pack:common")!.enabledSkills, ["review"]);
  await expandPack(view, "Shared Skill");
  assert.equal(switchInput(card(), "release").checked, false);
});

test("warns about referencing teams in confirmation dialog before deleting a Skill Pack", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("team.update", {
    id: team.id,
    config: {
      ...team.config,
      roles: team.config.roles.map((role, i) =>
        i === 0 ? { ...role, skills: [{ packId: "skill-pack:common", skill: "review" }] } : role),
    },
  });
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Shared Skill");
  await click(find(card(), 'button[aria-label="Delete pack Shared Skill"]'));
  const confirmDialog = find(document.body, "dialog[open].confirm-dialog");
  assert.match(confirmDialog.textContent!, /Referenced by Teams: Delivery team/);
  assert.match(confirmDialog.textContent!, /Running Worktrees keep their frozen copies unaffected/);
  assert.equal(scenario.control.requests.some(r => r.method === "skillPack.delete"), false);
  await click(find(confirmDialog, "button", "Cancel"));
  assert.equal(document.body.querySelectorAll("dialog[open].confirm-dialog").length, 0);

  await click(find(card(), 'button[aria-label="Delete pack Shared Skill"]'));
  await click(find(find(document.body, "dialog[open].confirm-dialog"), "button", "Delete pack"));
  await until(view, () => !view.textContent!.includes("Shared Skill"));
  assert.deepEqual(scenario.control.requests.find(r => r.method === "skillPack.delete")!.params.input, { id: "skill-pack:common" });
});

test("renders 0-pack onboarding empty state, search/filter pills, Skill detail modal, and read-only Built-in Troupe Guides", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);

  await click(find(view, "button.skills-filter-pill", "Has scripts"));
  assert.ok(view.textContent!.includes("Shared Skill"));
  assert.equal(view.textContent!.includes("Plan Skill"), false);
  await click(find(view, "button.skills-filter-pill", "All"));

  await expandPack(view, "Shared Skill");
  await click(find(view, 'button[aria-label="Inspect skill review"]'));
  const skillModal = find(view, 'dialog[open][aria-label="Skill details for review"]');
  assert.match(skillModal.textContent!, /scripts\/check\.sh/);
  assert.match(skillModal.textContent!, /Profile: Shared/);
  await click(find(skillModal, "button", "Close"));

  const guidesToggle = find(view, "button.skills-guides-toggle");
  assert.equal(guidesToggle.getAttribute("aria-expanded"), "false");
  await click(guidesToggle);
  assert.equal(guidesToggle.getAttribute("aria-expanded"), "true");
  await click(find(view, 'button[aria-label="View guide Manager Workflow"]'));
  const guideModal = find(view, 'dialog[open][aria-label="Built-in Guide: Manager Workflow"]');
  assert.match(guideModal.textContent!, /trp guide get manager-workflow/);
  await click(find(guideModal, '[role="tab"]', "Confirmation Prompts"));
  assert.match(guideModal.textContent!, /trp guide get manager-workflow --reference confirmation-prompts/);
  await click(find(guideModal, "button", "Close"));

  await act(async () => { scenario.clearPacks(); });
  await until(view, () => view.textContent!.includes("No Skill Packs imported yet"));
  assert.match(view.textContent!, /\+ Import your first Skill Pack/);
  assert.match(view.textContent!, /Import & Pin/);
  assert.match(view.textContent!, /Assign to Machines/);
  assert.match(view.textContent!, /Mount per Role/);
});

test("Preview Effective excludes legacy Teams and lists private Team roles", limit, async t => {
  const scenario = skillScenario();
  const team = scenario.teams()[0];
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "team", value: { ...team, id: "team:legacy", projectId: null, config: { ...team.config, name: "Retired team" } },
  } } });
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  await click(find(view, "button", "Preview Effective"));
  const options = find(view, 'select[aria-label="Preview team and role"]');
  assert.match(options.textContent!, /Delivery team/);
  assert.doesNotMatch(options.textContent!, /Retired team/);
});

test("Preview Effective drawer queries skills.effective, switches CLIs, shows Codex 12k budget preview, and refreshes", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);

  await click(find(view, "button", "Preview Effective"));
  const drawer = find(view, 'dialog[open][aria-label="Preview Effective Skills"]');
  await until(view, () => drawer.textContent!.includes("Personal review checklist"));
  assert.match(drawer.textContent!, /User wins/);

  await click(find(drawer, '[role="tab"]', "Codex"));
  await until(view, () => drawer.textContent!.includes("Codex Skill Index Budget"));
  assert.match(drawer.textContent!, /12,000 chars/);
  assert.match(drawer.textContent!, /1 auto/);
  assert.match(drawer.textContent!, /1 manual/);
  await click(find(drawer, "button", "Show prompt preview"));
  assert.match(drawer.textContent!, /## Assigned Troupe Skills/);

  await click(find(drawer, "button", "Refresh"));
  await until(view, () => scenario.control.requests.some(r =>
    r.method === "skills.effective" && (r.params.input as { refresh?: boolean }).refresh === true));
  await click(find(drawer, 'button[aria-label="Close drawer"]'));
  assert.equal(view.querySelectorAll('dialog[open][aria-label="Preview Effective Skills"]').length, 0);
});

test("New Machine Profile modal binds selected machines directly and lands on Step 2 highlighted", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);

  await click(find(view, "button", "New Profile"));
  const modal = find(view, 'dialog[open][aria-label="New Machine Profile"]');
  await type(find(modal, "#mp-name"), "Edge Linux");
  await click(previewCheckbox(modal, "review"));
  await click(find(modal, "label.mp-machine-check", "spare").querySelector("input")!);
  await click(find(modal, "button", "Save profile"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="New Machine Profile"]').length === 0);

  const step2 = find(view, '[role="tab"]', /2\. Machines & Profiles/);
  assert.equal(step2.getAttribute("aria-selected"), "true");
  const createdCard = find(view, 'article[aria-label="Machine Profile Edge Linux"]');
  assert.ok(createdCard.className.includes("settings-card-highlight"));
  assert.equal(scenario.machineConfig("machine:spare")!.profileId, "machine-profile:new1");
});

test("RoleConfigDrawer displays effective/frozen skills and Codex index summary from skills.effective with fallback", limit, async t => {
  const scenario = skillScenario();
  scenario.startSession();
  const client = await connect(t, scenario);
  await scenario.control.until(() => client.store.getState().snapshot.sessions.some(s => s.id === "session:demo"));
  const snap = client.store.getState().snapshot;
  const session = snap.sessions.find(s => s.id === "session:demo")!;
  const worktree = snap.worktrees.find(w => w.id === "wt:demo")!;
  worktree.frozenTeam.cliProfiles.push({
    id: "cli-profile:codex",
    config: { name: "Codex", cli: "codex", model: "gpt-5", reasoning: null, flags: [] },
  });
  worktree.frozenTeam.team.config.roles[0].cliOrder = ["cli-profile:codex"];
  worktree.frozenTeam.team.config.roles[0].skills = [{ packId: "skill-pack:common", skill: "review" }];

  const view = await mount(t, <RoleConfigDrawer
    client={client}
    snapshot={snap}
    session={session}
    worktree={worktree}
    roleId="role:rd"
    onClose={() => {}}
    onEditRole={() => {}}
    onNotify={() => {}}
  />);
  await until(view, () => view.textContent!.includes("Frozen snapshot"));
  assert.match(view.textContent!, /Codex isolated index:/);
  assert.match(view.textContent!, /Mounted copy \+ index/);
  assert.match(view.textContent!, /Coexists with user/);

  scenario.control.handle("skills.effective", () => {
    throw new FakeRpcError("RPC unavailable", -32601);
  });
  const fallbackView = await mount(t, <RoleConfigDrawer
    client={client}
    snapshot={snap}
    session={session}
    worktree={worktree}
    roleId="role:rd"
    onClose={() => {}}
    onEditRole={() => {}}
    onNotify={() => {}}
  />);
  await until(fallbackView, () => !fallbackView.textContent!.includes("Loading effective skills"));
  assert.match(fallbackView.textContent!, /review/);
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
  assert.match(member(view, 1).textContent!, /None selected — all skills synced on the machine are available\./);
  assert.doesNotMatch(member(view, 1).textContent!, /Codex always uses all skills synced to the machine/);
  assert.equal(member(view, 1).textContent!.includes("notes"), false);
  await click(previewCheckbox(member(view, 1), "review"));
  await click(previewCheckbox(member(view, 2), "deploy"));
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Saved"));
  const saved = scenario.control.requests.find(r => r.method === "team.update")!.params.input as { config: { roles: { skills: unknown }[] } };
  assert.deepEqual(saved.config.roles.map(role => role.skills), [
    [{ packId: "skill-pack:common", skill: "review" }],
    [{ packId: "skill-pack:common", skill: "deploy" }],
  ]);
  assert.equal(previewCheckbox(member(view, 1), "review").checked, true);
  assert.equal(previewCheckbox(member(view, 1), "deploy").checked, false);
  assert.equal(previewCheckbox(member(view, 2), "deploy").checked, true);
});

test("marks invalid Team skill selections and allows removing individual items", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"],
    lockedCommit: null,
  });
  await client.call("team.update", {
    id: team.id,
    config: {
      ...team.config,
      roles: [
        { ...team.config.roles[0], skills: [{ packId: "skill-pack:new1", skill: "lint" }, { packId: "skill-pack:common", skill: "deploy" }] },
        { ...team.config.roles[1], skills: [{ packId: "skill-pack:common", skill: "notes" }, { packId: "skill-pack:common", skill: "gone" }] },
      ],
    },
  });
  await client.call("skillPack.delete", { id: "skill-pack:new1" });
  const view = await mount(t, <Editor client={client} />);
  await until(view, () => view.textContent!.includes("Invalid:"));
  const first = find(member(view, 1), "[aria-label='Invalid skill selections']");
  assert.match(first.textContent!, /Invalid: lint: Pack deleted/);
  assert.match(first.textContent!, /Remove selections from deleted packs before changing role\./);
  const second = find(member(view, 2), "[aria-label='Invalid skill selections']");
  assert.match(second.textContent!, /notes \(Shared Skill\): Disabled or conflicted/);
  assert.match(second.textContent!, /gone \(Shared Skill\): Not in pack/);
  assert.equal(previewCheckbox(member(view, 1), "deploy").checked, true);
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
  const html = renderToStaticMarkup(<SessionWorkspace
    initialSessionId="session:demo"
    client={client}
    {...client.store.getState()}
    unsentMessages={{}}
    readTerminal={async () => ""}
    readManagerTerminal={async () => ""}
  />);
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
  await click(find(card(), "button", "Review update"));
  const modal = find(view, 'dialog[open][aria-label="Review update for Plan Skill"]');
  await until(view, () => modal.textContent!.includes("New conflicts in target commit"));
  await click(find(modal, "button", "Pin & Sync"));
  await until(view, () => view.textContent!.includes("skipped on retry"));
  const conflictDialog = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  assert.match(conflictDialog.textContent!, /plan: invalid or duplicate name; skipped on retry/);
  assert.equal(scenario.packConfig("skill-pack:plans")!.lockedCommit, "1111111111111111111111111111111111111111");
  await click(find(conflictDialog, "button", "Retry with selection"));
  await until(view, () => card().textContent!.includes("@2222222"));
  assert.deepEqual(scenario.packConfig("skill-pack:plans")!.enabledSkills, ["brief"]);
  assert.deepEqual(
    scenario.control.requests.filter(r => r.method.startsWith("skillPack.") && r.method !== "skillPack.list").map(r => r.method),
    ["skillPack.previewUpdate", "skillPack.pin", "skillPack.update", "skillPack.pin"],
  );
});

test("batches disabling multiple conflicting skills from the same holder pack into one update via Select safe", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: [],
    lockedCommit: null,
  });
  await client.call("skillPack.create", {
    name: "Toolbox Two",
    source: { kind: "directory", path: "/packs/tools-two" },
    enabledSkills: [],
    lockedCommit: null,
  });
  const view = await mount(t, <Skills client={client} />);
  const card = await expandPack(view, "Toolbox Two");
  assert.match(find(card, "button", "Select safe").textContent!, /Select safe \(3\)/);

  scenario.enablePackOnServer("skill-pack:new1", ["lint", "format"], false);
  const releaseConflict = scenario.control.holdOnce("skillPack.update");
  await click(find(card, "button", "Select safe"));
  await until(view, () => scenario.control.requests.some(
    r => r.method === "skillPack.update" && (r.params.input as { id: string }).id === "skill-pack:new2",
  ));
  await act(async () => {
    scenario.publishPacks();
    releaseConflict();
  });

  await until(view, () => view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  const choice = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  for (const name of ["lint", "format"])
    await click(find(choice, "label", `Keep here and disable ${name} in "Toolbox"`).querySelector("input")!);
  await click(find(choice, "button", "Retry with selection"));
  await until(view, () => !view.textContent!.includes("Choose which pack keeps each conflicting skill name"));
  assert.deepEqual(scenario.packConfig("skill-pack:new1")!.enabledSkills, []);
  assert.deepEqual(scenario.packConfig("skill-pack:new2")!.enabledSkills, ["lint", "format", "docs"]);
  const holderUpdates = scenario.control.requests.filter(
    r => r.method === "skillPack.update" && (r.params.input as { id: string }).id === "skill-pack:new1",
  );
  assert.equal(holderUpdates.length, 1);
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
  await click(find(card(), "button", "Review update"));
  const modal = find(view, 'dialog[open][aria-label="Review update for Plan Skill"]');
  await until(view, () => !modal.textContent!.includes("Analyzing update diff"));
  await click(find(modal, "button", "Pin & Sync"));
  await until(view, () => view.textContent!.includes("skipped on retry"));
  const conflictDialog = find(view, 'dialog[open][aria-label="Conflicting skills"]');
  await click(find(conflictDialog, "button", "Retry with selection"));
  await until(view, () => card().textContent!.includes("Source fetch failed"));
  assert.match(find(card(), "[role='status']").textContent!, /Disabled plan in "Plan Skill"; Source fetch failed/);
  assert.deepEqual(scenario.packConfig("skill-pack:plans")!.enabledSkills, ["brief"]);
});

test("shows control-plane error when changing role with deleted pack selection", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const [team] = scenario.teams();
  await client.call("skillPack.create", {
    name: "Toolbox",
    source: { kind: "directory", path: "/packs/tools" },
    enabledSkills: ["lint"],
    lockedCommit: null,
  });
  await client.call("team.update", {
    id: team.id,
    config: {
      ...team.config,
      roles: [
        { ...team.config.roles[0], skills: [{ packId: "skill-pack:new1", skill: "lint" }] },
        team.config.roles[1],
      ],
    },
  });
  await client.call("skillPack.delete", { id: "skill-pack:new1" });
  const view = await mount(t, <Editor client={client} />);
  await until(view, () => view.textContent!.includes("Remove selections from deleted packs before changing role."));
  find<HTMLSelectElement>(member(view, 1), "select[name='roleId']").value = "role:reviewer";
  await click(find(view, "button.config-save"));
  await until(view, () => view.textContent!.includes("Template deleted (skill-pack:new1)"));
  assert.deepEqual(scenario.teams()[0].config.roles[0].roleId, "role:rd");
});

test("packs start collapsed, expand on toggle or deep-link highlight, and ReviewUpdateModal surfaces pin errors", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => {
    act(() => root.unmount());
    container.remove();
  });
  await act(async () => root.render(<Skills client={client} />));
  const card = () => find(container, "article", "Shared Skill");
  const toggle = () => find<HTMLButtonElement>(card(), "button.skill-pack-toggle");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.equal(card().querySelector(".skill-grid-2"), null);
  await click(find(card(), "button", "Select skills"));
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(card().querySelector(".skill-grid-2"));
  await click(toggle());
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.equal(card().querySelector(".skill-grid-2"), null);

  await act(async () => root.render(<Skills client={client} highlightPackId="skill-pack:common" highlightSeq={1} />));
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(card().className.includes("settings-card-highlight"));
  assert.ok(card().querySelector(".skill-grid-2"));

  await click(toggle());
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  scenario.control.handle("skillPack.pin", () => {
    throw new FakeRpcError("Git remote unreachable", -32602);
  });
  await click(find(card(), "button", "Review update"));
  const modal = find(container, 'dialog[open][aria-label="Review update for Shared Skill"]');
  await until(container, () => !modal.textContent!.includes("Analyzing update diff"));
  await click(find(modal, "button", "Pin & Sync"));
  await until(container, () => modal.textContent!.includes("Git remote unreachable"));
  assert.match(find(modal, "[role='alert']").textContent!, /Could not pin update.*Git remote unreachable/);
  await click(find(modal, "button", "Cancel"));

  await click(find(container, "button", "+ Import Pack"));
  const importDialog = find(container, 'dialog[open][aria-label="Import Skill Pack"]');
  const releaseStart = scenario.control.hold("skillPack.startImport");
  await select(find<HTMLSelectElement>(importDialog, 'select[name="kind"]'), "directory");
  await type(find(importDialog, 'input[name="address"]'), "/packs/tools");
  await click(find(importDialog, "button", "Import Pack"));
  await until(container, () => scenario.control.requests.some(r => r.method === "skillPack.startImport"));
  await act(async () => {
    document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(container.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length, 1);
  await act(async () => releaseStart());
  await until(container, () => container.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);
});

test("ReviewUpdateModal renders added skill externalRefs, disables Pin & Sync on preview error, and surfaces pin error", limit, async t => {
  const scenario = skillScenario();
  const addedOnlyRefs: SkillPackUpdatePreview = {
    packId: "skill-pack:common",
    currentCommit: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
    targetCommit: "f9e8d7c6b5a40312233445566778899aabbccdde",
    added: [{
      name: "ext-only",
      path: "ext-only/SKILL.md",
      description: "Reads shared docs outside folder",
      enabled: false,
      conflict: null,
      manualOnly: false,
      fileCount: 1,
      totalBytes: 256,
      scriptPaths: [],
      executablePaths: [],
      externalRefs: ["../shared/rules.md", "../../org/policy.md"],
    }],
    modified: [],
    removed: [],
    unchangedCount: 2,
    newScripts: [],
    newExecutables: [],
    impactedProfiles: [],
    impactedTeams: [],
    conflicts: [],
  };
  let failPreview = false;
  scenario.control.handle("skillPack.previewUpdate", () => {
    if (failPreview) throw new FakeRpcError("Upstream fetch timed out", -32602);
    return addedOnlyRefs;
  });

  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, "article", "Shared Skill");

  await click(find(card(), "button", "Review update"));
  const modal = find(view, 'dialog[open][aria-label="Review update for Shared Skill"]');
  await until(view, () => modal.textContent!.includes("+1 added"));
  const alertBox = find(modal, ".skill-review-alert");
  assert.match(alertBox.textContent!, /ext-only/);
  assert.match(alertBox.textContent!, /\.\.\/shared\/rules\.md/);
  assert.match(alertBox.textContent!, /\.\.\/\.\.\/org\/policy\.md/);
  assert.equal(find<HTMLButtonElement>(modal, "button", "Pin & Sync").disabled, false);

  scenario.control.handle("skillPack.pin", () => {
    throw new FakeRpcError("Permission denied writing ref", -32602);
  });
  await click(find(modal, "button", "Pin & Sync"));
  await until(view, () => modal.textContent!.includes("Permission denied writing ref"));
  assert.match(find(modal, "[role='alert']").textContent!, /Permission denied writing ref/);
  await click(find(modal, "button", "Cancel"));

  failPreview = true;
  await click(find(card(), "button", "Review update"));
  const failedModal = find(view, 'dialog[open][aria-label="Review update for Shared Skill"]');
  await until(view, () => failedModal.textContent!.includes("Upstream fetch timed out"));
  assert.equal(
    find<HTMLButtonElement>(failedModal, "button", "Pin & Sync").disabled,
    true,
    "Pin & Sync must stay disabled when previewUpdate fails",
  );
});

test("useEffectiveSkills clears stale result on params->null, discards late responses on rapid switch, and rebuilds on client change", limit, async t => {
  const scenarioA = skillScenario();
  const scenarioB = skillScenario();
  let claudeStarted = false;
  scenarioA.control.handle("skills.effective", input => {
    const req = input as EffectiveSkillsParams;
    if (req.cli === "claude") {
      claudeStarted = true;
      return {
        machineId: req.machineId,
        cli: req.cli,
        frozen: false,
        cachedAt: "2026-04-20T11:59:00Z",
        items: [{
          name: "stale-claude",
          description: "Late claude item",
          source: "pack",
          sourceDetail: "Common",
          packId: "skill-pack:common",
          deliveryMode: "addDirCopy",
          resolution: "active",
          manualOnly: false,
          scriptPaths: [],
          executablePaths: [],
          externalRefs: [],
        }],
      };
    }
    return {
      machineId: req.machineId,
      cli: req.cli,
      frozen: false,
      cachedAt: "2026-04-20T12:00:00Z",
      items: [{
        name: "codex-fresh",
        description: "Fresh codex item",
        source: "pack",
        sourceDetail: "Common (a1b2c3d)",
        packId: "skill-pack:common",
        deliveryMode: "promptIndex",
        resolution: "active",
        manualOnly: false,
        scriptPaths: [],
        executablePaths: [],
        externalRefs: [],
      }],
    };
  });
  scenarioB.control.handle("skills.effective", input => {
    const req = input as EffectiveSkillsParams;
    return {
      machineId: req.machineId,
      cli: req.cli,
      frozen: false,
      cachedAt: "2026-04-20T12:05:00Z",
      items: [{
        name: "from-client-b",
        description: "Client B item",
        source: "pack",
        sourceDetail: "B",
        packId: "skill-pack:common",
        deliveryMode: "addDirCopy",
        resolution: "active",
        manualOnly: false,
        scriptPaths: [],
        executablePaths: [],
        externalRefs: [],
      }],
    };
  });

  const clientA = await connect(t, scenarioA);
  const clientB = await connect(t, scenarioB);

  function Probe({ client, params }: { client: ControlClient; params: EffectiveSkillsParams | null }) {
    const state = useEffectiveSkills(client, params);
    return <div data-loading={String(state.loading)}>
      {state.result ? state.result.items.map(i => i.name).join(",") : "EMPTY"}
    </div>;
  }

  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => {
    act(() => root.unmount());
    container.remove();
  });

  const releaseSlowClaude = scenarioA.control.holdOnce("skills.effective");
  await act(async () => root.render(<Probe client={clientA} params={{ machineId: "machine:worker", cli: "claude" }} />));
  await until(container, () => claudeStarted);

  await act(async () => root.render(<Probe client={clientA} params={{ machineId: "machine:worker", cli: "codex" }} />));
  await until(container, () => container.textContent === "codex-fresh");

  await act(async () => {
    releaseSlowClaude();
    await new Promise(resolve => setTimeout(resolve, 20));
  });
  assert.equal(container.textContent, "codex-fresh", "Late response from prior CLI must be discarded");

  await act(async () => root.render(<Probe client={clientA} params={null} />));
  await until(container, () => container.textContent === "EMPTY");
  assert.equal(container.textContent, "EMPTY", "Switching params to null must clear stale result");

  await act(async () => root.render(<Probe client={clientB} params={{ machineId: "machine:worker", cli: "claude" }} />));
  await until(container, () => container.textContent === "from-client-b");
  assert.equal(container.textContent, "from-client-b", "Switching client prop must rebuild channel");
});

test("Step 2 allows independent cross-machine sync, opens SkillDetailModal on click, search auto-expands, import resets filters, and audit counts files accurately", limit, async t => {
  const scenario = skillScenario();
  scenario.addSource({ kind: "directory", path: "/packs/multi-audit" }, [{
    commit: "abcdef0123456789abcdef0123456789abcdef01",
    found: [{
      name: "audit-tool",
      path: "audit-tool/SKILL.md",
      description: "Skill with multiple executables and external refs",
      scriptPaths: ["scripts/a.sh", "scripts/b.sh"],
      executablePaths: ["bin/tool-a", "bin/tool-b"],
      externalRefs: ["../a.md", "../b.md", "../../c.md"],
    }, {
      name: "clean-helper",
      path: "clean-helper/SKILL.md",
      description: "Safe documentation helper",
    }],
  }]);
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);

  const sharedCard = () => find(view, "article", "Shared Skill");
  assert.equal(sharedCard().querySelector(".skill-grid-2"), null, "Starts collapsed");
  await type(find(view, 'input[aria-label="Search skill packs"]'), "review");
  assert.ok(sharedCard().querySelector(".skill-grid-2"), "Non-empty search must auto-expand matching collapsed pack");

  await click(find(view, "button.skills-filter-pill", "Updates"));
  await click(find(view, "button", "+ Import Pack"));
  const importDialog = find(view, 'dialog[open][aria-label="Import Skill Pack"]');
  await select(find<HTMLSelectElement>(importDialog, 'select[name="kind"]'), "directory");
  await type(find(importDialog, 'input[name="address"]'), "/packs/multi-audit");
  await click(find(importDialog, "button.skill-import-custom-btn"));
  await type(find(importDialog, 'input[name="name"]'), "Multi Audit Pack");
  await click(find(importDialog, "button", "Import Pack"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);

  assert.equal(find<HTMLInputElement>(view, 'input[aria-label="Search skill packs"]').value, "");
  assert.equal(find(view, "button.skills-filter-pill", "All").getAttribute("aria-pressed"), "true");

  await act(async () => { scenario.completeImport("skill-import:1"); });
  await until(view, () => view.querySelectorAll('article[aria-label="Skill Pack Multi Audit Pack"] .skill-grid-2').length === 1);
  const importedCard = find(view, "article", "Multi Audit Pack");
  assert.ok(importedCard.className.includes("settings-card-highlight"));
  assert.match(importedCard.textContent!, /1 skill bundles scripts/);
  assert.match(importedCard.textContent!, /2 executable files/);
  assert.match(importedCard.textContent!, /3 parent-path \(\.\.\/\) references/);

  await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
  const machinesPanel = find(view, 'section[aria-label="Registered Machines and Sync Health"]');
  const workerCard = find(machinesPanel, 'article[aria-label="Machine worker"]');
  await click(find(workerCard, "button.skills-machine-expand-btn"));
  await click(find(workerCard, "button.skills-table-link", "review"));
  const detailModal = find(view, 'dialog[open][aria-label="Skill details for review"]');
  assert.match(detailModal.textContent!, /scripts\/check\.sh/);
  await click(find(detailModal, "button", "Close"));

  const releaseSync = scenario.control.hold("machine.syncSkills");
  const syncedMachines: string[] = [];
  const origRequestsLen = scenario.control.requests.length;
  await click(find(workerCard, "button", "Sync now"));
  await until(view, () => scenario.control.requests.slice(origRequestsLen).some(r => r.method === "machine.syncSkills"));

  const spareCard = find(machinesPanel, 'article[aria-label="Machine spare"]');
  const spareSelect = find<HTMLSelectElement>(spareCard, 'select[aria-label="Machine Profile for spare"]');
  await select(spareSelect, "machine-profile:common");
  await until(view, () => {
    const syncs = scenario.control.requests
      .slice(origRequestsLen)
      .filter(r => r.method === "machine.syncSkills")
      .map(r => (r.params.input as { machineId: string }).machineId);
    syncedMachines.splice(0, syncedMachines.length, ...syncs);
    return syncedMachines.includes("machine:worker") && syncedMachines.includes("machine:spare");
  });
  assert.ok(syncedMachines.includes("machine:worker"));
  assert.ok(syncedMachines.includes("machine:spare"));
  await act(async () => releaseSync());
});

test("ImportSkillPackModal detects canonical duplicates live and on 1007 race with Open existing and Check for updates", limit, async t => {
  const scenario = skillScenario();
  const notices: string[] = [];
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} onNotify={msg => notices.push(msg)} />);

  await click(find(view, "button", "+ Import Pack"));
  const dialog = () => find(view, 'dialog[open][aria-label="Import Skill Pack"]');
  await type(find(dialog(), 'input[name="address"]'), "git@GIT.EXAMPLE:common.GIT/");
  const dupBanner = find(dialog(), '[role="alert"].skill-dup-banner');
  assert.match(dupBanner.textContent!, /Repository already imported/);
  assert.match(dupBanner.textContent!, /Shared Skill/);
  assert.equal(find<HTMLButtonElement>(dialog(), "button", "Import Pack").disabled, true);

  await click(find(dupBanner, "button", "Open existing pack"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);
  const sharedCard = find(view, "article", "Shared Skill");
  assert.ok(sharedCard.className.includes("settings-card-highlight"));
  assert.ok(sharedCard.querySelector(".skill-grid-2"), "Open existing pack must expand the pack");

  await click(find(view, "button", "+ Import Pack"));
  await type(find(dialog(), 'input[name="address"]'), "https://git.example/common/");
  await click(find(dialog(), "button", "Check for updates"));
  await until(view, () => scenario.control.requests.some(r => r.method === "skillPack.checkUpdates"));
  assert.equal(view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length, 0);
  assert.ok(notices.some(msg => msg.includes('Checked "Shared Skill"')));

  await act(async () => {
    scenario.setImports([{
      id: "skill-import:active",
      name: "skills",
      source: { kind: "git", url: "https://github.com/org/skills.git" },
      stage: "fetching",
      startedAt: "2026-12-23T08:00:00Z",
    }]);
  });
  await click(find(view, "button", "+ Import Pack"));
  await type(find(dialog(), 'input[name="address"]'), "git@github.com:ORG/Skills");
  assert.match(find(dialog(), '[role="alert"].skill-dup-banner').textContent!, /This repository is already being imported/);
  assert.ok(find(dialog(), "button", "View active import"));
  assert.equal(find<HTMLButtonElement>(dialog(), "button", "Import Pack").disabled, true);
  await click(find(dialog(), "button", "Cancel"));

  const releaseCheck = scenario.control.hold("skillPack.checkUpdates");
  const checkBefore = scenario.control.requests.filter(r => r.method === "skillPack.checkUpdates").length;
  await click(find(view, "button", "+ Import Pack"));
  await type(find(dialog(), 'input[name="address"]'), "https://git.example/common/");
  await click(find(dialog(), "button", "Check for updates"));
  await click(find(view, "button", "+ Import Pack"));
  await type(find(dialog(), 'input[name="address"]'), "https://git.example/common/");
  await click(find(dialog(), "button", "Check for updates"));
  await until(view, () => scenario.control.requests.filter(r => r.method === "skillPack.checkUpdates").length === checkBefore + 1);
  assert.equal(
    scenario.control.requests.filter(r => r.method === "skillPack.checkUpdates").length,
    checkBefore + 1,
    "Concurrent Check for updates for the same pack must be deduplicated on the client",
  );
  await act(async () => releaseCheck());

  scenario.control.handle("skillPack.startImport", () => {
    throw new FakeRpcError("Skill Pack already imported", 1007, {
      canonicalSource: "git:git.example/common",
      existingPackId: "skill-pack:common",
    });
  });
  await click(find(view, "button", "+ Import Pack"));
  await type(find(dialog(), 'input[name="address"]'), "https://git.example/race-alias.git");
  await click(find(dialog(), "button", "Import Pack"));
  await until(view, () => dialog().textContent!.includes("Repository already imported"));
  assert.match(find(dialog(), '[role="alert"].skill-dup-banner').textContent!, /Shared Skill/);
  assert.ok(find(dialog(), "button", "Open existing pack"));
  assert.ok(find(dialog(), "button", "Check for updates"));
});

test("in-page import cards exit 0-pack empty state, handle Cancel, Failed Retry, Edit URL, and Dismiss", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  await act(async () => { scenario.clearPacks(); });
  await until(view, () => view.textContent!.includes("No Skill Packs imported yet"));

  await click(find(view, "button", "+ Import your first Skill Pack"));
  const dialog = () => find(view, 'dialog[open][aria-label="Import Skill Pack"]');
  await select(find<HTMLSelectElement>(dialog(), 'select[name="kind"]'), "directory");
  await type(find(dialog(), 'input[name="address"]'), "/packs/tools");
  await click(find(dialog(), "button", "Import Pack"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);
  assert.equal(view.textContent!.includes("No Skill Packs imported yet"), false, "Importing card must exit empty state");
  assert.ok(find(view, 'article[aria-label="Importing tools"]'));

  await act(async () => { scenario.failImport("skill-import:1", "Git clone timed out after 60s"); });
  const failedCard = () => find(view, 'article[aria-label="Failed import tools"]');
  await until(view, () => failedCard().textContent!.includes("Git clone timed out after 60s"));
  assert.match(failedCard().textContent!, /Import failed/);

  await click(find(failedCard(), "button", "Edit URL"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 1);
  assert.equal(find<HTMLSelectElement>(dialog(), 'select[name="kind"]').value, "directory");
  assert.equal(find<HTMLInputElement>(dialog(), 'input[name="address"]').value, "/packs/tools");
  assert.equal(find<HTMLInputElement>(dialog(), 'input[name="name"]').value, "tools");
  await click(find(dialog(), "button", "Import Pack"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);

  await act(async () => { scenario.failImport("skill-import:2", "Temporary network glitch"); });
  await until(view, () => view.textContent!.includes("Temporary network glitch"));
  await click(find(failedCard(), "button", "Retry"));
  await until(view, () => view.querySelectorAll('article[aria-label="Importing tools"]').length === 1);

  await click(find(view, 'article[aria-label="Importing tools"] button', "Cancel"));
  await until(view, () => view.textContent!.includes("No Skill Packs imported yet"));

  await act(async () => {
    scenario.setImports([{
      id: "skill-import:dismiss-me",
      name: "broken",
      source: { kind: "git", url: "https://example.invalid/broken.git" },
      stage: "failed",
      error: "Authentication failed",
      startedAt: "2026-12-23T08:00:00Z",
    }]);
  });
  await until(view, () => view.textContent!.includes("Authentication failed"));
  await click(find(view, 'article[aria-label="Failed import broken"] button', "Dismiss"));
  await until(view, () => view.textContent!.includes("No Skill Packs imported yet"));
});

test("expanded PackCard supports Select safe, Clear, sub-filters, in-pack search, and inline rename", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const card = () => find(view, 'article[aria-label="Skill Pack Shared Skill"]');
  await expandPack(view, "Shared Skill");

  await click(find(card(), "button.skills-subfilter-pill", "Scripts"));
  assert.ok(card().textContent!.includes("review"));
  assert.equal(card().textContent!.includes("deploy"), false);
  await click(find(card(), "button.skills-subfilter-pill", "Safe (2)"));
  assert.equal(card().textContent!.includes("review"), false);
  assert.ok(card().textContent!.includes("deploy"));
  assert.ok(card().textContent!.includes("notes"));
  await click(find(card(), "button.skills-subfilter-pill", "All"));

  await type(find(card(), 'input[aria-label="Search skills in Shared Skill"]'), "decision");
  assert.ok(card().textContent!.includes("notes"));
  assert.equal(card().textContent!.includes("deploy"), false);
  await type(find(card(), 'input[aria-label="Search skills in Shared Skill"]'), "");

  await click(find(card(), "button", "Select safe (2)"));
  await until(view, () => JSON.stringify(scenario.packConfig("skill-pack:common")!.enabledSkills) === JSON.stringify(["deploy", "notes"]));

  await click(find(card(), "button", "Clear"));
  await until(view, () => scenario.packConfig("skill-pack:common")!.enabledSkills.length === 0);

  await click(find(card(), 'button[aria-label="Rename pack Shared Skill"]'));
  const renameInput = find<HTMLInputElement>(card(), 'input[aria-label="Rename Shared Skill"]');
  await type(renameInput, "Ignored Name");
  await act(async () => {
    renameInput.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(scenario.packConfig("skill-pack:common")!.name, "Shared Skill");

  await click(find(card(), 'button[aria-label="Rename pack Shared Skill"]'));
  const renameInput2 = find<HTMLInputElement>(card(), 'input[aria-label="Rename Shared Skill"]');
  await type(renameInput2, "Core Team Skills");
  await act(async () => {
    renameInput2.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Enter", bubbles: true }) as never);
  });
  await until(view, () => scenario.packConfig("skill-pack:common")!.name === "Core Team Skills");
});

test("top search auto-expands packs, allows manual collapse during search, and keeps them collapsed after clearing search", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} />);
  const sharedCard = () => find(view, 'article[aria-label="Skill Pack Shared Skill"]');
  const toggle = () => find<HTMLButtonElement>(sharedCard(), "button.skill-pack-toggle");

  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.equal(sharedCard().querySelector(".skill-grid-2"), null);

  await type(find(view, 'input[aria-label="Search skill packs"]'), "review");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(sharedCard().querySelector(".skill-grid-2"));

  await click(toggle());
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.equal(sharedCard().querySelector(".skill-grid-2"), null);

  await type(find(view, 'input[aria-label="Search skill packs"]'), "");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.equal(sharedCard().querySelector(".skill-grid-2"), null);
});

test("SkillImportTracker survives unmount/remount across tab switches and auto-expands concurrent completions", limit, async t => {
  const scenario = skillScenario();
  const client = await connect(t, scenario);
  const notices: string[] = [];

  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => {
    act(() => root.unmount());
    container.remove();
  });

  await act(async () => root.render(<Skills client={client} onNotify={msg => notices.push(msg)} />));
  await click(find(container, "button", "+ Import Pack"));
  const dialog = () => find(container, 'dialog[open][aria-label="Import Skill Pack"]');
  await select(find<HTMLSelectElement>(dialog(), 'select[name="kind"]'), "directory");
  await type(find(dialog(), 'input[name="address"]'), "/packs/tools");
  await click(find(dialog(), "button", "Import Pack"));
  await until(container, () => container.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);

  await act(async () => root.render(<div data-other-tab="true">Other Settings Tab</div>));
  await act(async () => { scenario.completeImport("skill-import:1"); });
  assert.ok(
    notices.some(msg => msg.includes('"tools" ready')),
    "Completion notification must fire even while SkillPackPage is unmounted",
  );

  await act(async () => root.render(<Skills client={client} onNotify={msg => notices.push(msg)} />));
  const toolsCard = find(container, 'article[aria-label="Skill Pack tools"]');
  assert.ok(toolsCard.querySelector(".skill-grid-2"), "Pack completed while unmounted must auto-expand on remount");
  assert.ok(toolsCard.className.includes("skill-pack-just-imported"));

  scenario.addSource({ kind: "directory", path: "/packs/alpha" }, [{
    commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    found: [{ name: "alpha-skill", path: "alpha/SKILL.md", description: "Alpha" }],
  }]);
  scenario.addSource({ kind: "directory", path: "/packs/beta" }, [{
    commit: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    found: [{ name: "beta-skill", path: "beta/SKILL.md", description: "Beta" }],
  }]);

  for (const path of ["/packs/alpha", "/packs/beta"]) {
    await click(find(container, "button", "+ Import Pack"));
    await select(find<HTMLSelectElement>(dialog(), 'select[name="kind"]'), "directory");
    await type(find(dialog(), 'input[name="address"]'), path);
    await click(find(dialog(), "button", "Import Pack"));
    await until(container, () => container.querySelectorAll('dialog[open][aria-label="Import Skill Pack"]').length === 0);
  }

  await act(async () => root.render(<div data-other-tab="true">Away before completion</div>));
  await act(async () => root.render(<Skills client={client} onNotify={msg => notices.push(msg)} />));
  await act(async () => {
    scenario.completeImport("skill-import:2");
    scenario.completeImport("skill-import:3");
  });

  await until(container, () =>
    container.querySelectorAll('article[aria-label="Skill Pack alpha"] .skill-grid-2').length === 1
    && container.querySelectorAll('article[aria-label="Skill Pack beta"] .skill-grid-2').length === 1);
  assert.ok(find(container, 'article[aria-label="Skill Pack alpha"]').className.includes("skill-pack-just-imported"));
  assert.ok(find(container, 'article[aria-label="Skill Pack beta"]').className.includes("skill-pack-just-imported"));
  assert.ok(notices.some(msg => msg.includes('"alpha" ready')));
  assert.ok(notices.some(msg => msg.includes('"beta" ready')));
});

test("ResolveSkillConflictsModal supports inspect error/retry, Set all, 4-mode toggle, Details & diff, Apply receipt, Restore backup, and Change", limit, async t => {
  const scenario = skillScenario();
  scenario.setMachineConflicts("machine:worker", [
    { skill: "review", machineId: "machine:worker", cli: "claude", status: "conflict" },
    { skill: "review", machineId: "machine:worker", cli: "codex", status: "conflict" },
    { skill: "review", machineId: "machine:worker", cli: "agy", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "claude", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "codex", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "agy", status: "synced" },
  ]);
  const notices: string[] = [];
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} onNotify={msg => notices.push(msg)} />);

  assert.equal(countSkillEffectiveWarnings(client.store.getState().snapshot!), 5);

  await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
  const machinesPanel = find(view, 'section[aria-label="Registered Machines and Sync Health"]');
  const workerCard = () => find(machinesPanel, 'article[aria-label="Machine worker"]');
  await click(find(workerCard(), "button.skills-machine-expand-btn"));

  scenario.failConflictInspectOnce("Temporary SSH inspect failure");

  await click(workerCard().querySelector<HTMLButtonElement>("button.skills-status-conflict-btn")!);
  const dialog = () => find(view, 'dialog[open][aria-label="Resolve Skill Conflicts"]');
  await until(view, () => dialog().textContent!.includes("Temporary SSH inspect failure"));
  assert.equal(find<HTMLButtonElement>(dialog(), "button", "Apply").disabled, true);

  await click(find(dialog(), "button", "Retry"));
  await until(view, () => dialog().querySelectorAll(".skill-resolve-row").length === 2);

  const deployRow = () => find(dialog(), '.skill-resolve-row[data-skill="deploy"]');
  const reviewRow = () => find(dialog(), '.skill-resolve-row[data-skill="review"]');
  assert.ok(deployRow().querySelector(".skill-resolve-row-detail"), "Clicking Conflict cell must auto-expand Details & diff for that skill");
  assert.match(deployRow().textContent!, /Identical/);
  assert.equal(reviewRow().querySelector(".skill-resolve-row-detail"), null);

  await click(find(reviewRow(), "button", "Details & diff"));
  assert.ok(reviewRow().querySelector(".skill-resolve-row-detail"));
  assert.match(reviewRow().textContent!, /\.\.\/\.\.\/\.agents\/skills\/review/);
  assert.match(reviewRow().textContent!, /- Run quick lint check only\./);
  assert.match(reviewRow().textContent!, /\+ Run full lint, typecheck, and regression suite\./);

  await click(find(dialog(), ".skill-resolve-batch-actions button", "Keep local"));
  assert.equal(find(deployRow(), '[role="radio"]', "Keep local").getAttribute("aria-checked"), "true");
  assert.equal(find(reviewRow(), '[role="radio"]', "Keep local").getAttribute("aria-checked"), "true");

  await click(find(reviewRow(), '[role="radio"]', "Sync global"));
  assert.equal(find(reviewRow(), '[role="radio"]', "Sync global").getAttribute("aria-checked"), "true");
  assert.match(dialog().textContent!, /1 Sync global · 0 Troupe only · 1 Keep local · 0 Remove/);

  scenario.failConflictResolveOnce("Disk full during backup");

  await click(find(dialog(), "button", "Apply"));
  await until(view, () => dialog().querySelector('[role="alert"]')?.textContent?.includes("Disk full during backup") ?? false);

  await click(find(dialog(), "button", "Apply"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Resolve Skill Conflicts"]').length === 0);

  assert.equal(countSkillEffectiveWarnings(client.store.getState().snapshot!), 0, "syncedGlobal and usingLocal must not count as conflicts");
  assert.match(workerCard().textContent!, /Conflicts resolved on worker/);
  assert.match(workerCard().textContent!, /1 synced globally/);
  assert.match(workerCard().textContent!, /1 kept local/);
  assert.match(workerCard().textContent!, /1 using local/);
  assert.ok(workerCard().querySelector(".skills-global-tag"), "Synced global badge must appear");
  assert.ok(workerCard().querySelector(".sync-usingLocal"), "Using local cell must appear");

  const changeButtons = [...workerCard().querySelectorAll("button")].filter(b => b.textContent?.trim() === "Change");
  assert.equal(changeButtons.length, 2, "Both syncedGlobal and usingLocal rows must show Change");
  await click(changeButtons[0]);
  await until(view, () => dialog().querySelectorAll(".skill-resolve-row").length === 1);
  assert.equal(find(dialog(), '[role="radio"]', "Keep local").getAttribute("aria-checked"), "true");
  await click(find(dialog(), "button", "Cancel"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Resolve Skill Conflicts"]').length === 0);

  await click(find(workerCard(), "button", "Restore backup"));
  await until(view, () => workerCard().querySelector(".skills-receipt-banner") === null);
  assert.equal(countSkillEffectiveWarnings(client.store.getState().snapshot!), 5, "Restoring backup must revert conflict statuses");
  assert.ok(notices.some(msg => msg.includes("Restored 1 backed-up path on worker")));
});

test("ResolveSkillConflictsModal disables Keep local for Troupe-only links, formats profile-less legend, and reports clipboard failures", limit, async t => {
  const scenario = skillScenario();
  scenario.setMachineConflicts("machine:worker", [
    { skill: "review", machineId: "machine:worker", cli: "claude", status: "syncedGlobal" },
    { skill: "review", machineId: "machine:worker", cli: "codex", status: "syncedGlobal" },
    { skill: "review", machineId: "machine:worker", cli: "agy", status: "syncedGlobal" },
    { skill: "deploy", machineId: "machine:worker", cli: "claude", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "codex", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "agy", status: "synced" },
  ]);
  const events: Array<{ message: string; tone?: string }> = [];
  const client = await connect(t, scenario);
  const view = await mount(t, <Skills client={client} onNotify={(message, tone) => events.push({ message, tone })} />);

  await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
  const machinesPanel = find(view, 'section[aria-label="Registered Machines and Sync Health"]');
  const workerCard = () => find(machinesPanel, 'article[aria-label="Machine worker"]');
  await click(find(workerCard(), "button.skills-machine-expand-btn"));

  const changeBtn = find(workerCard(), "button", "Change");
  await click(changeBtn);
  const dialog = () => find(view, 'dialog[open][aria-label="Resolve Skill Conflicts"]');
  await until(view, () => dialog().querySelectorAll(".skill-resolve-row").length === 1);

  const reviewRow = find(dialog(), '.skill-resolve-row[data-skill="review"]');
  const rowKeepLocal = find<HTMLButtonElement>(reviewRow, '[role="radio"]', "Keep local");
  const batchKeepLocal = find<HTMLButtonElement>(dialog(), ".skill-resolve-batch-actions button", "Keep local");
  assert.equal(rowKeepLocal.disabled, true, "Keep local radio must be disabled when all paths are Troupe-managed links");
  assert.equal(batchKeepLocal.disabled, true, "Set all Keep local must be disabled when no row has a local non-Troupe copy");
  assert.match(rowKeepLocal.title, /restore backup/i);
  assert.equal(find<HTMLButtonElement>(reviewRow, '[role="radio"]', "Troupe only").disabled, false);

  await click(find(dialog(), "button", "Cancel"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Resolve Skill Conflicts"]').length === 0);

  const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  t.after(() => {
    if (originalClipboard) Object.defineProperty(navigator, "clipboard", originalClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  });

  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async () => {
        throw new Error("Permission denied");
      },
    },
  });

  await click(find(workerCard(), "button", "Resolve 1 conflict"));
  await until(view, () => dialog().querySelectorAll(".skill-resolve-row").length === 1);
  await click(find(dialog(), "button", "Copy command"));
  await until(view, () => events.some(e => e.tone === "error" && e.message.includes("Permission denied")));
  assert.equal(
    events.some(e => e.tone === "info" && e.message.includes("Copied safe backup-and-move")),
    false,
    "Clipboard rejection must not report copy success",
  );

  let copiedText = "";
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedText = text;
      },
    },
  });
  await click(find(dialog(), "button", "Copy command"));
  await until(view, () => events.some(e => e.tone === "info" && e.message.includes("Copied safe backup-and-move")));
  assert.ok(copiedText.includes("conflict-backups"));
  await click(find(dialog(), "button", "Cancel"));
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="Resolve Skill Conflicts"]').length === 0);

  scenario.control.handle("skillConflict.inspect", ({ machineId }) => ({
    machineId,
    profileSharedMachines: 0,
    items: [],
    manualCommand: "",
  }));
  await click(find(workerCard(), "button", "Resolve 1 conflict"));
  await until(view, () => dialog().textContent!.includes("No unresolved Skill conflicts remain"));
  assert.match(dialog().textContent!, /Exclude from the assigned Machine Profile/);
  assert.equal(dialog().textContent!.includes("profile assigned profile"), false);
});
