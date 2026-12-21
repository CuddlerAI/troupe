import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { ConfigEditor } from "../src/config-editor";
import { renderImportLinkNotice } from "../src/import-links";
import { ImportWizard, type DesktopFiles } from "../src/import-wizard";
import { FakeControl } from "./fake-control";
import { importScenario, type FakeFile } from "./import-scenario";

Object.assign(globalThis, { FormData: page.FormData });
const limit = { timeout: 10_000 };

const noDesktop: DesktopFiles = { pick: async () => ({ files: [], skipped: [] }) };

function Harness({ client, desktop }: { client: ControlClient; desktop: DesktopFiles }) {
  const { snapshot, importLinksProblem } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <>
    {renderImportLinkNotice(snapshot, importLinksProblem)}
    <ImportWizard client={client} snapshot={snapshot} problem={importLinksProblem} desktop={desktop} />
    <ConfigEditor client={client} snapshot={snapshot} importLinksProblem={importLinksProblem} />
  </>;
}

async function open(t: TestContext, files: Record<string, FakeFile>, prepare: (scenario: ReturnType<typeof importScenario>) => void = () => {},
  desktop = noDesktop) {
  const scenario = importScenario(files);
  prepare(scenario);
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const view = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(view as never);
  const root = createRoot(view);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<Harness client={client} desktop={desktop} />));
  return { scenario, client, view };
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}

function all<T extends HTMLElement = HTMLElement>(root: Element, selector: string, text?: string | RegExp) {
  return [...root.querySelectorAll<T>(selector)].filter(el => text === undefined ||
    (typeof text === "string" ? el.textContent?.includes(text) : text.test(el.textContent ?? "")));
}

function find<T extends HTMLElement = HTMLElement>(root: Element, selector: string, text?: string | RegExp) {
  const found = all<T>(root, selector, text);
  if (found.length !== 1) throw Error(`Found ${found.length} of ${selector} ${String(text ?? "")}`);
  return found[0];
}

function field<T extends HTMLElement = HTMLInputElement>(root: Element, label: string) {
  const own = (el: Element) => [...el.childNodes].filter(node => node.nodeType === 3).map(node => node.textContent).join("").trim();
  const found = all(root, "label").filter(el => own(el) === label || own(el).startsWith(label + " ("));
  if (found.length !== 1) throw Error(`Found ${found.length} labels for ${label}`);
  return found[0].querySelector("input, select, textarea") as unknown as T;
}

async function type(input: HTMLElement, value: string) {
  const element = input as HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new page.Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }) as never);
  });
}

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

const wizard = (view: HTMLElement) => find(view, "section[aria-label='Import roles and project rules']");
const candidate = (view: HTMLElement, path: string) => find(wizard(view), `fieldset[aria-label='${path}']`);

async function preview(view: HTMLElement, paths: string, count: number) {
  await type(field(wizard(view), "Files or folders"), paths);
  await click(find(wizard(view), "button", "Scan Markdown"));
  await until(view, () => all(wizard(view), "fieldset[aria-label^='/']").length === count);
}

async function importAll(view: HTMLElement, done: () => boolean) {
  await click(find(wizard(view), "button", "Import selected files"));
  await until(view, done);
}

async function roleList(view: HTMLElement) {
  await click(find(view, ".config-editor nav button", /^Role$/));
  return all(view, ".config-editor aside button").map(button => button.textContent);
}

test("stores importLinksProblem from control plane and clears after reconnect when fixed", async t => {
  const control = new FakeControl();
  control.importLinksProblem = "Import link record /cfg/.import-links.json corrupt. Restore from backup.";
  const client = new ControlClient(control.open, "desk", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().importLinksProblem, "Import link record /cfg/.import-links.json corrupt. Restore from backup.");

  control.importLinksProblem = undefined;
  control.disconnect();
  await control.until(() => client.store.getState().status !== "connected");
  await control.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().importLinksProblem, null);
});

test("imports a folder as Role while skipping another file", limit, async t => {
  const { scenario, view } = await open(t, {
    "/home/u/roles/rd.md": { text: "# RD\nWrite code" },
    "/home/u/roles/notes/readme.md": { text: "Notes" },
  });
  await preview(view, "/home/u/roles", 2);
  assert.equal(field(candidate(view, "/home/u/roles/rd.md"), "Role name").value, "rd");
  await type(field(candidate(view, "/home/u/roles/rd.md"), "Role name"), "RD Frontend");
  await type(field<HTMLSelectElement>(candidate(view, "/home/u/roles/notes/readme.md"), "Import as"), "skip");
  await importAll(view, () => /Imported as Role "RD Frontend"/.test(candidate(view, "/home/u/roles/rd.md").textContent ?? ""));
  assert.deepEqual(scenario.imports(), [{ mode: "copy", pathReplacements: {},
    source: { machineId: null, path: "/home/u/roles/rd.md" }, target: { kind: "role", name: "RD Frontend" } }]);
  assert.deepEqual(await roleList(view), ["New Role", "RD Frontend", "Refresh"]);
});

test("link mode shows intact status and surfaces broken or replaced warnings", limit, async t => {
  const { scenario, view } = await open(t, { "/home/u/roles/qa.md": { text: "# QA" } });
  await preview(view, "/home/u/roles/qa.md", 1);
  const item = candidate(view, "/home/u/roles/qa.md");
  assert.equal(field(item, "Copy").checked, true);
  await click(field(item, "Replace with symlink"));
  await importAll(view, () => scenario.roles.length === 1);
  assert.equal(scenario.imports()[0].mode, "link");
  await roleList(view);
  await click(find(view, ".config-editor aside button", /^qa$/));
  assert.match(find(view, ".config-editor .import-link").textContent!, /Original path \/home\/u\/roles\/qa\.md is linked and intact/);
  assert.equal(all(view, ".import-link-notice").length, 0);

  scenario.breakLink(scenario.roles[0].id, "broken");
  await until(view, () => all(view, ".import-link-notice").length === 1);
  assert.match(find(view, ".import-link-notice").textContent!, /Role "qa": Original path \/home\/u\/roles\/qa\.md link is broken/);
  assert.match(find(view, ".config-editor .import-link").textContent!, /link is broken/);
  scenario.breakLink(scenario.roles[0].id, "replaced");
  await until(view, () => /replaced by a regular file/.test(find(view, ".import-link-notice").textContent!));
  assert.match(find(view, ".import-link-notice").textContent!, /Role "qa": Original path \/home\/u\/roles\/qa\.md was replaced by a regular file and is no longer shared with Troupe/);
});

test("lists hardcoded absolute paths and replaces checked paths on import", limit, async t => {
  const { scenario, view } = await open(t, { "/home/u/roles/rd.md": { text: "Write result to /home/old/runs/task.md\nSee ~/notes/a.md" } });
  await preview(view, "/home/u/roles/rd.md", 1);
  const paths = find(candidate(view, "/home/u/roles/rd.md"), "fieldset", "Hardcoded absolute paths");
  assert.deepEqual(all(paths, "code").map(code => code.textContent), ["/home/old/runs/task.md", "~/notes/a.md"]);
  const first = find(paths, "li", "/home/old/runs/task.md");
  assert.equal(field(first, "With").disabled, true);
  await click(field(first, "Replace"));
  await type(field(first, "With"), "/srv/runs/task.md");
  await importAll(view, () => scenario.roles.length === 1);
  assert.deepEqual(scenario.imports()[0].pathReplacements, { "/home/old/runs/task.md": "/srv/runs/task.md" });
  assert.equal(scenario.roles[0].config.instructions, "Write result to /srv/runs/task.md\nSee ~/notes/a.md");
});

test("imports as existing project rules or creates prefilled new project and imports rules", limit, async t => {
  const { scenario, view } = await open(t, {
    "/home/u/troupe.md": { text: "Rule A" },
    "/home/u/demo.md": { text: "name=Demo\nrepo=acme/demo", prefill: { name: "Demo", repository: "acme/demo",
      integrationBranch: "integration/v1", hostingUrl: "https://github.com/acme/demo", worktreeRoot: "/srv/wt" } },
  }, scenario => scenario.addProject("troupe"));
  await preview(view, "/home/u/troupe.md\n/home/u/demo.md", 2);
  const existing = candidate(view, "/home/u/troupe.md");
  await type(field<HTMLSelectElement>(existing, "Import as"), "projectRules");
  assert.deepEqual(all(field(existing, "Project"), "option").map(option => option.textContent), ["Select", "troupe"]);
  await type(field<HTMLSelectElement>(existing, "Project"), "project:troupe");

  const fresh = candidate(view, "/home/u/demo.md");
  await type(field<HTMLSelectElement>(fresh, "Import as"), "newProject");
  assert.deepEqual(["Project name", "Repository", "Integration branch", "Hosting URL", "Worktree root", "Primary machine ID"].map(label => field(fresh, label).value),
    ["Demo", "acme/demo", "integration/v1", "https://github.com/acme/demo", "/srv/wt", ""]);
  await type(field(fresh, "Primary machine ID"), "machine:control");
  await type(field(fresh, "Machine folder paths"), "machine:control /srv/demo");
  await importAll(view, () => all(wizard(view), "[role=status]").length === 2);

  assert.match(existing.textContent!, /Imported as Project "troupe" rules/);
  assert.match(fresh.textContent!, /Imported as Project "Demo" rules/);
  const created = scenario.control.requests.find(request => request.method === "project.create")!.params.input;
  assert.deepEqual(created, { name: "Demo", repository: "acme/demo", integrationBranch: "integration/v1",
    hostingUrl: "https://github.com/acme/demo", trackerUrl: null, worktreeRoot: "/srv/wt", primaryMachineId: "machine:control",
    prepareCommand: null, cleanupCommand: null, rules: "", repositories: [{ machineId: "machine:control", path: "/srv/demo" }] });
  assert.deepEqual(scenario.imports().map(input => input.target), [
    { kind: "projectRules", projectId: "project:troupe" }, { kind: "projectRules", projectId: "project:new1" }]);
  assert.deepEqual(scenario.projects.map(project => [project.config.name, project.config.rules]),
    [["troupe", "Rule A"], ["Demo", "name=Demo\nrepo=acme/demo"]]);
});

test("blocks symlink and project rules when importLinksProblem exists while allowing Role copy", limit, async t => {
  const problem = "Import link record /cfg/.import-links.json corrupt. Restore backup.";
  const { scenario, view } = await open(t, { "/home/u/rd.md": { text: "# RD" } }, scenario => {
    scenario.control.importLinksProblem = problem;
    scenario.addProject("troupe");
  });
  assert.match(find(view, ".import-link-notice").textContent!, /Import link index error: Import link record \/cfg\/\.import-links\.json corrupt. Restore backup./);
  await preview(view, "/home/u/rd.md", 1);
  const item = candidate(view, "/home/u/rd.md");
  assert.equal(field(item, "Replace with symlink").disabled, true);
  assert.deepEqual(all(field(item, "Import as"), "option").filter(option => (option as HTMLOptionElement).disabled).map(option => option.textContent),
    ["Existing Project rules", "New Project & rules"]);
  assert.match(find(item, ".import-blocked").textContent!, /Linking and project rules import are disabled: Import link record \/cfg\/\.import-links\.json corrupt/);
  await importAll(view, () => scenario.roles.length === 1);
  assert.equal(scenario.imports()[0].mode, "copy");
  await roleList(view);
  await click(find(view, ".config-editor aside button", /^rd$/));
  assert.match(find(view, ".config-editor .import-link").textContent!, /Import link status unknown/);
});

test("clears and restores import link banner live via events without reconnecting", limit, async t => {
  const problem = "Import link record corrupt. Restore /cfg/.import-links.json from backup.";
  const { scenario, client, view } = await open(t, { "/home/u/rd.md": { text: "# RD" } }, scenario => {
    scenario.control.importLinksProblem = problem;
  });
  await preview(view, "/home/u/rd.md", 1);
  const item = () => candidate(view, "/home/u/rd.md");
  const disabledTargets = () => all(field(item(), "Import as"), "option")
    .filter(option => (option as HTMLOptionElement).disabled).map(option => option.textContent);
  const resumes = () => scenario.control.requests.filter(request => request.method === "events.resume").length;
  assert.equal(field(item(), "Replace with symlink").disabled, true);
  assert.equal(all(view, ".import-link-notice").length, 1);
  const resumed = resumes();

  const repaired = Date.now();
  scenario.control.importLinksProblem = undefined;
  scenario.control.emit({ kind: "importLinksProblemChanged", problem: null });
  await until(view, () => all(view, ".import-link-notice").length === 0);
  assert.ok(Date.now() - repaired < 2000, `Banner took ${Date.now() - repaired}ms to disappear`);
  assert.equal(field(item(), "Replace with symlink").disabled, false);
  assert.deepEqual(disabledTargets(), []);
  assert.equal(all(item(), ".import-blocked").length, 0);

  scenario.control.importLinksProblem = problem;
  scenario.control.emit({ kind: "importLinksProblemChanged", problem });
  await until(view, () => all(view, ".import-link-notice").length === 1);
  assert.match(find(view, ".import-link-notice").textContent!, /Import link index error: Import link record corrupt/);
  assert.equal(field(item(), "Replace with symlink").disabled, true);
  assert.deepEqual(disabledTargets(), ["Existing Project rules", "New Project & rules"]);
  assert.equal(resumes(), resumed);
  assert.equal(client.store.getState().status, "connected");
});

test("retries only failed items on subsequent import without recreating projects", limit, async t => {
  const { scenario, view } = await open(t, {
    "/home/u/a.md": { text: "A" }, "/home/u/b.md": { text: "B" }, "/home/u/c.md": { text: "C", prefill: { name: "C Project" } },
  });
  scenario.failures.set("/home/u/b.md", "Cannot read import file: Permission denied");
  scenario.failures.set("/home/u/c.md", "Project rule validation failed");
  await preview(view, "/home/u", 3);
  const c = candidate(view, "/home/u/c.md");
  await type(field<HTMLSelectElement>(c, "Import as"), "newProject");
  for (const [label, value] of [["Repository", "c"], ["Integration branch", "main"], ["Hosting URL", "https://h/c"], ["Worktree root", "/wt"],
    ["Primary machine ID", "machine:control"], ["Machine folder paths", "machine:control /srv/c"]]) await type(field(c, label), value);
  await importAll(view, () => all(wizard(view), "[role=alert]").length === 2);
  assert.match(candidate(view, "/home/u/a.md").textContent!, /Imported as Role "a"/);
  assert.match(candidate(view, "/home/u/b.md").querySelector("[role=alert]")!.textContent!, /Permission denied/);
  assert.match(c.querySelector("[role=alert]")!.textContent!, /Project rule validation failed/);
  assert.match(c.textContent!, /Created Project "C Project"/);

  scenario.failures.clear();
  await importAll(view, () => all(wizard(view), "[role=status]").length === 3);
  assert.deepEqual(scenario.imports().map(input => input.source.path), ["/home/u/a.md", "/home/u/b.md", "/home/u/c.md", "/home/u/b.md", "/home/u/c.md"]);
  assert.deepEqual(scenario.roles.map(role => role.config.name), ["a", "b"]);
  assert.equal(scenario.control.requests.filter(request => request.method === "project.create").length, 1);
  assert.equal(all(wizard(view), "[role=alert]").length, 0);
});

test("lists Markdown on SSH Machine and forces copy mode", limit, async t => {
  const { scenario, view } = await open(t, { "/srv/roles/rd.md": { text: "# RD" } }, scenario => {
    scenario.addMachine({ id: "machine:worker", config: { name: "Worker", canSleep: false }, address: { kind: "ssh", host: "worker" } });
    scenario.addMachine({ id: "machine:laptop", config: { name: "Laptop", canSleep: true }, address: { kind: "desktop", clientId: "desk" } });
  });
  const source = field<HTMLSelectElement>(wizard(view), "Source");
  assert.deepEqual(all(source, "option").map(option => option.textContent), ["Control plane machine", "SSH Machine: Worker", "Files on this desktop"]);
  await type(source, "machine:worker");
  assert.match(find(wizard(view), "label", "Files or folders").textContent!, /on Worker\)/);
  await preview(view, "/srv/roles", 1);
  assert.deepEqual(scenario.control.requests.filter(request => request.method === "config.previewImport").map(request => request.params.input),
    [{ machineId: "machine:worker", path: "/srv/roles" }]);
  const item = candidate(view, "/srv/roles/rd.md");
  assert.equal(all(item, "label", "Replace with symlink").length, 0);
  assert.match(find(item, ".import-mode").textContent!, /Remote files can only be copied/);
  await importAll(view, () => scenario.roles.length === 1);
  assert.deepEqual(scenario.imports()[0], { mode: "copy", pathReplacements: {}, source: { machineId: "machine:worker", path: "/srv/roles/rd.md" },
    target: { kind: "role", name: "rd" } });
});

for (const known of [true, false]) {
  test(known ? "labels removed SSH machine as Unregistered machine when controlMachineId is known"
    : "keeps raw machine id when controlMachineId is not yet known", limit, async t => {
    const { scenario, view } = await open(t, {}, scenario => {
      if (known) scenario.control.controlMachineId = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
      scenario.addMachine({ id: "machine:worker", config: { name: "Worker", canSleep: false }, address: { kind: "ssh", host: "worker" } });
    });
    await type(field<HTMLSelectElement>(wizard(view), "Source"), "machine:worker");
    assert.match(find(wizard(view), "label", "Files or folders").textContent!, /on Worker\)/);
    await act(async () => {
      scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machine", id: "machine:worker" } } });
    });
    await until(view, () => !find(wizard(view), "label", "Files or folders").textContent!.includes("Worker"));
    const hint = find(wizard(view), "label", "Files or folders").textContent!;
    if (known) assert.match(hint, /on Unregistered machine machine:worker\)/);
    else {
      assert.match(hint, /on machine:worker\)/);
      assert.doesNotMatch(hint, /Unregistered/);
    }
  });
}

test("imports desktop folder files with inline content and reports skipped files", limit, async t => {
  const picked: string[] = [];
  const desktop: DesktopFiles = { pick: async kind => {
    picked.push(kind);
    return { files: [{ path: "/Users/me/roles/qa.md", content: "# QA\nWrite result to /Users/me/runs" }, { path: "/Users/me/roles/rd.md", content: "# RD" }],
      skipped: [{ path: "/Users/me/roles/big.md", reason: "Skipped file over 8 MiB" }] };
  } };
  const { scenario, view } = await open(t, {}, () => {}, desktop);
  await type(field<HTMLSelectElement>(wizard(view), "Source"), "desktop");
  assert.equal(all(wizard(view), "textarea").length, 0);
  await click(find(wizard(view), "button", "Select folder..."));
  await until(view, () => all(wizard(view), "fieldset[aria-label^='/']").length === 2);
  assert.deepEqual(picked, ["directory"]);
  assert.deepEqual(scenario.control.requests.filter(request => request.method === "config.previewImport").map(request => request.params.input), [
    { path: "/Users/me/roles/qa.md", content: "# QA\nWrite result to /Users/me/runs" }, { path: "/Users/me/roles/rd.md", content: "# RD" }]);
  assert.match(find(wizard(view), "[role=alert]").textContent!, /\/Users\/me\/roles\/big\.md: Skipped file over 8 MiB/);
  const qa = candidate(view, "/Users/me/roles/qa.md");
  assert.equal(all(qa, "label", "Replace with symlink").length, 0);
  assert.deepEqual(all(qa, "code").map(code => code.textContent), ["/Users/me/runs"]);
  await type(field<HTMLSelectElement>(candidate(view, "/Users/me/roles/rd.md"), "Import as"), "skip");
  await importAll(view, () => scenario.roles.length === 1);
  assert.deepEqual(scenario.imports(), [{ mode: "copy", pathReplacements: {},
    source: { machineId: null, path: "/Users/me/roles/qa.md", content: "# QA\nWrite result to /Users/me/runs" }, target: { kind: "role", name: "qa" } }]);
  assert.equal(scenario.roles[0].config.instructions, "# QA\nWrite result to /Users/me/runs");
});

test("deduplicates files matched by both directory and explicit file path", limit, async t => {
  const { scenario, view } = await open(t, { "/home/u/roles/rd.md": { text: "# RD" }, "/home/u/roles/qa.md": { text: "# QA" } });
  await preview(view, "/home/u/roles\n/home/u/roles/rd.md\n/home/u/roles", 2);
  await importAll(view, () => scenario.roles.length === 2);
  assert.deepEqual(scenario.imports().map(input => input.source.path), ["/home/u/roles/qa.md", "/home/u/roles/rd.md"]);
});

test("updates existing Project in ConfigEditor keeping existing rules and repository paths", limit, async t => {
  const { scenario, view } = await open(t, {}, scenario => scenario.addProject("troupe", "# Troupe rules\nRun make check before merging"));
  const updates: unknown[] = [];
  scenario.control.handle("project.update", input => { updates.push(input); return { ...scenario.projects[0], config: input.config }; });
  await click(find(view, ".config-editor nav button", /^Project$/));
  await click(find(view, ".config-editor aside button", /^troupe$/));
  const form = find(view, ".config-editor form");
  await type(field(form, "Integration branch"), "integration/v1");
  await type(field(form, "Hosting URL"), "https://github.com/acme/app");
  await type(field(form, "Machine folder paths"), "machine:control /srv/troupe");
  await click(find(form, "button", "Save"));
  await until(view, () => updates.length === 1);
  assert.deepEqual(updates, [{ id: "project:troupe", config: { name: "troupe", repository: "troupe", integrationBranch: "integration/v1",
    hostingUrl: "https://github.com/acme/app", trackerUrl: null, worktreeRoot: "/worktrees", primaryMachineId: "machine:control", prepareCommand: null,
    cleanupCommand: null, rules: "# Troupe rules\nRun make check before merging", repositories: [{ machineId: "machine:control", path: "/srv/troupe" }] } }]);
});

test("disables source selector while scanning or importing", limit, async t => {
  const { scenario, view } = await open(t, { "/home/u/roles/qa.md": { text: "# QA" } });
  const sourceField = () => field<HTMLSelectElement>(wizard(view), "Source");
  const releasePreview = scenario.control.hold("config.previewImport");
  await type(field(wizard(view), "Files or folders"), "/home/u/roles");
  await click(find(wizard(view), "button", "Scan Markdown"));
  await until(view, () => scenario.control.requests.some(request => request.method === "config.previewImport"));
  assert.equal(sourceField().disabled, true);
  await act(async () => releasePreview());
  await until(view, () => all(wizard(view), "fieldset[aria-label^='/']").length === 1);
  assert.equal(sourceField().disabled, false);
  const releaseImport = scenario.control.hold("config.import");
  await click(find(wizard(view), "button", "Import selected files"));
  await until(view, () => scenario.imports().length === 1);
  assert.equal(sourceField().disabled, true);
  await act(async () => releaseImport());
  await until(view, () => scenario.roles.length === 1 && !sourceField().disabled);
  assert.equal(all(wizard(view), "fieldset[aria-label^='/']").length, 1);
});
