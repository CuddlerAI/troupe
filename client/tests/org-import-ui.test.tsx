import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { Entity, PortableTeamTemplate } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click, fill, mountTemplates } from "./org-dom";

const template: PortableTeamTemplate = {
  name: "Release team", slug: "release", schemaVersion: 1, docs: [],
  roleDefinitions: [{ slug: "review", name: "Reviewer", instructions: "Review changes", writesCode: false }],
  roles: [{
    roleSlug: "review", count: 1, overrides: "",
    modelPreferences: [{ cli: "codex", model: "gpt", reasoning: "high" }, { cli: "codex", model: "gpt", reasoning: "low" },
      { cli: "codex", model: "gpt-next" }, { cli: "agy", model: "gemini" }],
    skills: [{ sourceUrl: "https://git.example/tools", skill: "lint" }, { sourceUrl: "https://git.example/tools", skill: "ship" }],
  }],
};
const registryId = "org-registry:office";

async function openImport(t: TestContext, profiles = true, source = template) {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  publish({ resource: "orgRegistry", value: { id: registryId, config: { name: "Office", source: { kind: "git", url: "git@git.example:office" } },
    orgName: "Office", docs: [], teams: [source] } });
  for (const name of ["  REVIEWER  ", "Reviewer (copy)"]) {
    publish({ resource: "role", value: { id: "role:" + name.trim(), config: { name, instructions: "Local" } } });
  }
  publish({ resource: "project", value: { id: "project:one", config: { name: "Release", repositories: [], primaryMachineId: "machine:one" }, hostingAccess: "unsupported" } });
  publish({ resource: "skillPack", value: { id: "skill-pack:tools", skills: [{ name: "lint", enabled: true, path: "lint" }], installations: [],
    teamIds: [], config: { name: "Toolbox", source: { kind: "git", url: "HTTPS://Git.Example/tools.git/" }, enabledSkills: ["lint", "ship"] } } });
  if (profiles) {
    publish({ resource: "cliProfile", value: { id: "cli-profile:gpt", config: { cli: "codex", name: "GPT", model: "gpt", flags: [], reasoning: "high" } } });
    publish({ resource: "cliProfile", value: { id: "cli-profile:opus", config: { cli: "claude", name: "Opus", model: "opus", flags: [] } } });
  }
  const view = await mountTemplates(t, control);
  await click(button(view, "Organization"));
  const trigger = button(view, "Import to local...");
  trigger.focus();
  await click(trigger);
  const dialog = view.querySelector<HTMLDialogElement>('dialog[open][aria-label="Import team"]')!;
  assert.ok(dialog);
  assert.equal(document.activeElement, dialog.querySelector('[name="targetTeamName"]'));
  return { control, view, dialog, publish };
}

test("imports the selected role resolution, project, model order and Git skills after inline validation", async t => {
  const { control, dialog, view } = await openImport(t);
  const submit = button(dialog, "Import team");
  assert.equal(submit.disabled, true);
  for (const status of ["Exact", "Closest", "Fallback", "Unmatched"]) assert.match(dialog.textContent!, new RegExp(status));
  assert.match(dialog.textContent!, /Toolbox/);
  assert.match(dialog.textContent!, /Missing.*ship|ship.*Missing/s);
  const radio = (kind: string) => dialog.querySelector<HTMLInputElement>(`input[value="${kind}"]`)!;
  const requests = () => control.requests.filter(r => r.method === "orgRegistry.importTeam").map(r => r.params.input);
  await click(radio("reuseExisting"));
  control.handle("orgRegistry.importTeam", () => { throw new FakeRpcError("Rule conflict", 1001, { rule: "Keep release tags" }); });
  await click(submit);
  assert.match(dialog.querySelector("[role=alert]")!.textContent!, /1001.*Keep release tags/s);
  assert.deepEqual(requests()[0].roleResolutions, [{ kind: "reuseExisting", roleSlug: "review", roleId: "role:REVIEWER" }]);
  await click(radio("overwriteExisting"));
  assert.match(dialog.textContent!, /running Worktrees.*frozen/i);
  control.handle("orgRegistry.importTeam", () => { throw new FakeRpcError("Conflict", 1004, { names: ["Reviewer"] }); });
  await click(submit);
  assert.match(dialog.querySelector("[role=alert]")!.textContent!, /1004.*Reviewer/s);
  assert.deepEqual(requests()[1].roleResolutions, [{ kind: "overwriteExisting", roleSlug: "review", roleId: "role:REVIEWER" }]);
  await click(radio("createCopy"));
  const copy = dialog.querySelector<HTMLInputElement>('[aria-label="Copy name for Reviewer"]')!;
  assert.ok(copy.value.trim() && !["reviewer", "reviewer (copy)"].includes(copy.value.trim().toLowerCase()));
  for (const invalid of ["  ", "  reviewer ", "reviewER (copy) "]) {
    await fill(copy, invalid);
    assert.equal(submit.disabled, true);
  }
  await fill(copy, " Release reviewer ");
  await fill(dialog.querySelector("[name=targetTeamName]")!, " Release candidates ");
  await fill(dialog.querySelector("[name=projectId]")!, "project:one");
  await click(button(dialog, "Add model"));
  await click(dialog.querySelector<HTMLButtonElement>('[aria-label="Reviewer model 1"]')!);
  await click([...document.querySelectorAll<HTMLElement>("[role=option]")].find(el => el.textContent?.includes("opus"))!);
  const release = control.hold("orgRegistry.importTeam");
  control.handle("orgRegistry.importTeam", () => ({ team: { id: "team:new", config: { name: "Release candidates", roles: [] } },
    createdRoles: [], updatedRoles: [], reusedRoleIds: [], missingSkills: [template.roles[0].skills[1]] }));
  await click(submit);
  assert.equal(submit.disabled, true);
  await act(async () => { dialog.dispatchEvent(new page.Event("cancel", { cancelable: true }) as never); });
  assert.ok(dialog.open);
  await click(submit);
  assert.deepEqual(requests().slice(2), [{
    registryId, teamSlug: "release", targetTeamName: "Release candidates", projectId: "project:one",
    modelBindings: [{ roleSlug: "review", cliOrder: ["cli-profile:opus", "cli-profile:gpt"] }],
    roleResolutions: [{ kind: "createCopy", roleSlug: "review", newName: "Release reviewer" }],
    skillBindings: [{ roleSlug: "review", skill: "lint", sourceUrl: "https://git.example/tools", packId: "skill-pack:tools" },
      { roleSlug: "review", skill: "ship", sourceUrl: "https://git.example/tools", packId: null }],
  }]);
  await act(async () => release());
  assert.equal(view.querySelector("[role=dialog]"), null);
});

async function submitModels(control: FakeControl, dialog: HTMLDialogElement) {
  control.handle("orgRegistry.importTeam", () => ({ team: { id: "team:new", config: { name: template.name, roles: [] } },
    createdRoles: [], updatedRoles: [], reusedRoleIds: [], missingSkills: [] }));
  await click(button(dialog, "Import team"));
  const request = control.requests.find(r => r.method === "orgRegistry.importTeam");
  return request?.params.input.modelBindings;
}

async function removeProfile(control: FakeControl, model: string) {
  await act(async () => control.emit({ kind: "domainChanged", change: {
    operation: "delete", key: { resource: "cliProfile", id: "cli-profile:" + model },
  } }));
}

for (const [removed, remaining] of [["gpt", "opus"], ["opus", "gpt"]]) {
  test("import keeps only " + remaining + " when the selected " + removed + " profile disappears", async t => {
    const { control, dialog } = await openImport(t);
    await click(dialog.querySelector<HTMLInputElement>('[value="reuseExisting"]')!);
    await click(button(dialog, "Add model"));
    await removeProfile(control, removed);
    assert.equal(button(dialog, "Import team").disabled, false);
    assert.ok(button(dialog, "Reviewer model 1").textContent?.includes(remaining));
    assert.equal(dialog.querySelector('[aria-label="Reviewer model 2"]'), null);
    assert.deepEqual(await submitModels(control, dialog), [{ roleSlug: "review", cliOrder: ["cli-profile:" + remaining] }]);
  });
}

test("import blocks an empty selection after profile removal until a replacement is chosen", async t => {
  const { control, dialog } = await openImport(t);
  await click(dialog.querySelector<HTMLInputElement>('[value="reuseExisting"]')!);
  await click(button(dialog, "Add model"));
  await click(button(dialog, "Remove Reviewer model 1"));
  await removeProfile(control, "opus");
  const submit = button(dialog, "Import team");
  assert.equal(submit.disabled, true);
  await click(submit);
  assert.equal(control.requests.some(r => r.method === "orgRegistry.importTeam"), false);
  const picker = button(dialog, "Reviewer model 1");
  assert.match(picker.textContent!, /Choose a local model/);
  await click(picker);
  await click(document.querySelector<HTMLElement>("[role=option]")!);
  assert.equal(submit.disabled, false);
  assert.deepEqual(await submitModels(control, dialog), [{ roleSlug: "review", cliOrder: ["cli-profile:gpt"] }]);
});

test("import displays and submits the first five distinct profiles for oversized preferences", async t => {
  const models = ["alpha", "beta", "gamma", "delta", "epsilon"];
  const member = template.roles[0];
  const { control, dialog, publish } = await openImport(t, true, {
    ...template, roles: [{ ...member, modelPreferences: [
      member.modelPreferences[0], member.modelPreferences[0], ...models.map(model => ({ cli: "codex" as const, model })),
    ] }],
  });
  await act(async () => {
    for (const model of models) publish({ resource: "cliProfile", value: {
      id: "cli-profile:" + model, config: { cli: "codex", name: model, model, flags: [] },
    } });
  });
  await click(dialog.querySelector<HTMLInputElement>('[value="reuseExisting"]')!);
  assert.equal(dialog.querySelectorAll('[aria-label^="Reviewer model "]').length, 5);
  assert.doesNotMatch(dialog.textContent!, /Add model/);
  assert.deepEqual(await submitModels(control, dialog), [{ roleSlug: "review", cliOrder: [
    "cli-profile:gpt", "cli-profile:alpha", "cli-profile:beta", "cli-profile:gamma", "cli-profile:delta",
  ] }]);
});

test("guides users without local models to Machines & Models and dismisses import with Escape", async t => {
  const { dialog, view, control } = await openImport(t, false);
  await click(dialog.querySelector<HTMLInputElement>('[value="reuseExisting"]')!);
  assert.match(dialog.textContent!, /Machines & Models/);
  assert.equal(button(dialog, "Import team").disabled, true);
  await act(async () => { document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never); });
  assert.equal(view.querySelector("[role=dialog]"), null);
  assert.equal(document.activeElement, button(view, "Import to local..."));
  assert.equal(control.requests.some(r => r.method === "orgRegistry.importTeam"), false);
});

test("rechecks Git skill bindings against enabled and conflict-free entries in the current catalog", async t => {
  const { control, dialog } = await openImport(t);
  const skills = [{ name: "lint", path: "lint", enabled: false }, { name: "ship", path: "ship", enabled: true, conflict: "reserved" }];
  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "skillPack",
      value: { id: "skill-pack:tools", skills, installations: [], teamIds: [], config: {
        name: "Toolbox", source: { kind: "git", url: "https://git.example/tools" }, enabledSkills: ["lint", "ship"],
      } },
    } } });
  });
  assert.doesNotMatch(dialog.textContent!, /Matched · Toolbox/);
  await click(dialog.querySelector<HTMLInputElement>('[value="reuseExisting"]')!);
  control.handle("orgRegistry.importTeam", () => ({ team: { id: "team:new", config: { name: "Release team", roles: [] } },
    createdRoles: [], updatedRoles: [], reusedRoleIds: [], missingSkills: template.roles[0].skills }));
  await click(button(dialog, "Import team"));
  const request = control.requests.find(r => r.method === "orgRegistry.importTeam");
  assert.deepEqual(request?.params.input.skillBindings.map(binding => [binding.skill, binding.packId]), [["lint", null], ["ship", null]]);
});
