import { page, button, click, fill } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import type { Entity, EntityKey, Manager, Plugin, Project, Role, Team } from "../src/generated/contract";
import { FakeControl } from "./fake-control";
import { mountRoles, openRoleDetails } from "./roles-dom";
import { skillScenario } from "./skill-scenario";

async function publish(control: FakeControl, entity: Entity) {
  await act(async () => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } }));
}

async function remove(control: FakeControl, key: EntityKey) {
  await act(async () => control.emit({ kind: "domainChanged", change: { operation: "delete", key } }));
}

async function escape() {
  await act(async () => { page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
}

async function pointerGesture(start: Element, startX: number, end: Element, endX: number) {
  const pointer = { bubbles: true, cancelable: true, isPrimary: true, pointerId: 1, pointerType: "mouse", clientY: 100 };
  await act(async () => { start.dispatchEvent(new page.PointerEvent("pointerdown", { ...pointer, clientX: startX, buttons: 1 }) as never); });
  await act(async () => {
    end.dispatchEvent(new page.PointerEvent("pointerup", { ...pointer, clientX: endX }) as never);
    end.dispatchEvent(new page.MouseEvent("click", { ...pointer, clientX: endX, detail: 1 }) as never);
  });
}

function fieldMessage(field: HTMLElement) {
  const id = field.getAttribute("aria-describedby");
  return id ? document.getElementById(id)?.textContent : null;
}

test("Settings Roles distinguishes an empty collection from a filtered role list and renders role excerpts", async t => {
  const control = new FakeControl();
  const view = await mountRoles(t, control);
  assert.ok(view.querySelector('[aria-label="Settings: Roles"]'));
  assert.match(view.textContent!, /Global role definitions, default CLI profiles & Markdown import/);
  assert.doesNotMatch(view.textContent!, /Organization|Templates|Local/);
  assert.ok(button(view, "Import Markdown"));
  assert.match(view.textContent!, /No roles yet/i);
  for (const config of [
    { name: "Builder", instructions: "Ship changes." },
    { name: "Reviewer", instructions: "Review ship readiness.", writesCode: false },
    { name: "QA", instructions: "", writesCode: false },
  ]) await publish(control, { resource: "role", value: { id: config.name, config } });
  const visible = () => [...view.querySelectorAll("button[aria-label^='Edit role ']")]
    .map(item => item.getAttribute("aria-label")!.slice("Edit role ".length)).sort();
  assert.ok(view.textContent!.includes("Ship changes."));
  assert.ok(view.textContent!.includes("No base instructions yet."));
  const search = view.querySelector<HTMLInputElement>("input[aria-label='Search roles']")!;
  await fill(search, "SHIP");
  assert.deepEqual(visible(), ["Builder", "Reviewer"]);
  await click(button(view, "Code"));
  assert.deepEqual(visible(), ["Builder"]);
  await click(button(view, "Read-only"));
  assert.deepEqual(visible(), ["Reviewer"]);
  await fill(search, "builder");
  assert.deepEqual(visible(), []);
  assert.match(view.textContent!, /no matching roles|no roles match/i);
  await click(button(view, "All"));
  assert.deepEqual(visible(), ["Builder"]);
  await fill(search, "");
  assert.deepEqual(visible(), ["Builder", "QA", "Reviewer"]);
});

test("RoleConfigModal syncs external snapshot updates when clean, exposes link state and closes when the last role is deleted", async t => {
  const control = new FakeControl();
  const role: Role = { id: "role:review", config: { name: "Reviewer", writesCode: false,
    instructions: "Check the change.\n\nRecord actionable feedback." },
    sourceLink: { originalPath: "/roles/review.md", status: "intact" } };
  await publish(control, { resource: "role", value: role });
  const view = await mountRoles(t, control);
  const dialog = await openRoleDetails(view, "Reviewer");
  assert.equal(dialog.getAttribute("aria-label"), "Global Roles");
  assert.equal(dialog.classList.contains("role-config-dialog"), true);
  assert.equal(dialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Check the change.\n\nRecord actionable feedback.");
  assert.equal(Number(dialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.rows), 10);
  assert.match(dialog.textContent!, /Original path \/roles\/review\.md is linked and intact/);
  assert.ok(dialog.textContent!.includes("1 · Global role"));
  assert.match(dialog.textContent!, /2 · Project rules and 3 · Project role rules/);
  assert.equal(button(dialog, "Read-only").getAttribute("aria-pressed"), "true");

  const renamed: Role = { ...role, config: { ...role.config, name: "Auditor", instructions: "Read release notes." },
    sourceLink: { originalPath: "/roles/audit.md", status: "broken" } };
  await publish(control, { resource: "role", value: renamed });
  assert.equal(dialog.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Auditor");
  assert.equal(dialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Read release notes.");
  assert.match(dialog.textContent!, /Original path \/roles\/audit\.md link is broken/);
  assert.ok(button(dialog, "Default model for Auditor"));
  assert.doesNotMatch(dialog.textContent!, /is linked and intact/);

  await fill(dialog.querySelector("#tpl-role-instructions")!, "Local unsaved note");
  const renamedWhileDirty: Role = { ...renamed, config: { ...renamed.config, name: "External Name", instructions: "Remote update" } };
  await publish(control, { resource: "role", value: renamedWhileDirty });
  assert.equal(dialog.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Auditor", "Dirty Role draft must retain local name across external updates");
  assert.equal(dialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Local unsaved note");
  await click(button(dialog, "Discard"));
  assert.equal(dialog.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "External Name");
  assert.equal(dialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Remote update");

  await remove(control, { resource: "role", id: role.id });
  assert.equal(view.querySelector("dialog[open]") === null, true);
  await publish(control, { resource: "role", value: role });
  assert.equal(view.querySelector("dialog[open]") === null, true);
});

test("RoleConfigModal supports left-rail search, access filtering, multi-role draft preservation, create-and-select, and neighbor selection on delete", async t => {
  const { control } = skillScenario();
  const unusedRole: Role = { id: "role:qa", config: { name: "QA", instructions: "Run checks.", writesCode: true } };
  await publish(control, { resource: "role", value: unusedRole });
  control.handle("role.create", config => {
    const created: Role = { id: "role:sec", config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: created } } });
    return created;
  });
  control.handle("role.update", ({ id, config }) => {
    const updated: Role = { id, config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: updated } } });
    return updated;
  });
  control.handle("role.delete", ({ id }) => {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "role", id } } });
    return null;
  });

  const view = await mountRoles(t, control);
  const modal = await openRoleDetails(view, "RD");
  const rosterOptions = () => [...modal.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Global roles'] [role='option']")];
  assert.equal(rosterOptions().length, 3);
  assert.equal(rosterOptions()[0].getAttribute("aria-selected"), "true");

  await click(button(modal, "Filter read-only roles"));
  assert.equal(rosterOptions().length, 1);
  assert.ok(rosterOptions()[0].textContent?.includes("Reviewer"));
  await click(button(modal, "Filter code roles"));
  assert.equal(rosterOptions().length, 2);
  await click(button(modal, "Filter all roles"));
  const filterInput = modal.querySelector<HTMLInputElement>("input[aria-label='Filter roles']")!;
  await fill(filterInput, "rev");
  assert.equal(rosterOptions().length, 1);
  await fill(filterInput, "");
  assert.equal(rosterOptions().length, 3);

  await fill(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!, "Unsaved RD instructions");
  assert.ok(rosterOptions()[0].querySelector(".dot-amber"), "Dirty Role must show amber dot in left roster");

  await click(rosterOptions()[1]);
  assert.equal(modal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Reviewer");
  assert.ok(modal.querySelector(".home-team-foot")?.textContent?.includes("Also edited: RD"));
  await fill(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!, "Saved Reviewer update");
  await click(button(modal, "Save role"));
  assert.equal(modal.open, true, "Saving a role in Master-Detail modal must keep the modal open");
  assert.ok(modal.querySelector(".home-team-foot")?.textContent?.includes("Also edited: RD"), "Saving Reviewer must retain RD's unsaved draft");

  await click(rosterOptions()[0]);
  assert.equal(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Unsaved RD instructions");
  await click(button(modal, "Discard"));
  assert.equal(rosterOptions()[0].querySelector(".dot-amber") === null, true);

  await click(button(modal, "New role"));
  await act(async () => { await Promise.resolve(); });
  const nameInput = modal.querySelector<HTMLInputElement>("#tpl-role-name")!;
  assert.equal(document.activeElement === nameInput, true, "+ New role inside modal must focus the role name input");
  await fill(nameInput, "Security");
  await fill(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!, "Audit secrets.");
  await click(button(modal, "Save role"));
  assert.equal(modal.open, true);
  assert.equal(modal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Security");
  assert.equal(rosterOptions().length, 4);
  assert.equal(rosterOptions()[3].getAttribute("aria-selected"), "true");

  await click(button(modal, "Delete role"));
  const confirmDel = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  await click(button(confirmDel, "Delete role"));
  assert.equal(modal.open, true, "Deleting a role when others remain must keep the modal open on a neighbor");
  assert.equal(rosterOptions().length, 3);
  assert.equal(modal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "QA");

  await remove(control, { resource: "role", id: unusedRole.id });
  assert.equal(modal.open, true, "External deletion of selected role when others remain must select a neighbor");
  assert.equal(modal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Reviewer");
});

test("RoleConfigModal reports unavailable import link index when sourceLink is absent", async t => {
  const { control } = skillScenario();
  control.importLinksProblem = "The link index is unavailable.";
  const view = await mountRoles(t, control);
  const role = await openRoleDetails(view, "RD");
  assert.match(role.textContent!, /Import link status unknown: link index has a problem/);
  await act(async () => control.emit({ kind: "importLinksProblemChanged", problem: null }));
  assert.doesNotMatch(role.textContent!, /Import link status unknown/);
});

test("RoleConfigModal lists each referencing Project once, guards Plugin references, jumps to Project and saves default model", async t => {
  const { control } = skillScenario();
  await publish(control, {
    resource: "cliProfile",
    value: { id: "cli-profile:codex", config: { name: "Codex max", cli: "codex", model: "gpt-6.3-astra", reasoning: "max", flags: [] } },
  });
  const project: Project = {
    id: "project:troupe",
    hostingAccess: "ready",
    config: { name: "Troupe", primaryMachineId: "machine:m1", repositories: [] },
  };
  const projectTeam: Team = {
    id: "team:proj-private",
    projectId: project.id,
    config: { name: "Troupe Team", roles: [{ roleId: "role:rd", count: 1, cliOrder: ["cli-profile:claude"], overrides: "", skills: [] }] },
  };
  const manager: Manager = {
    id: "manager:m1",
    projectId: project.id,
    config: { name: "Delivery", defaultTeamId: projectTeam.id, cliOrder: ["cli-profile:claude"], scope: "", handbook: "" },
  };
  const plugin: Plugin = {
    id: "plugin:gh",
    checks: [],
    config: {
      name: "github-guard",
      auth: { kind: "none" },
      endpoint: { kind: "stdio", command: "gh", args: [] },
      roles: { kind: "selected", roleIds: ["role:rd"] },
    },
  };
  const unusedRole: Role = { id: "role:unused", config: { name: "Unused", instructions: "Standalone", writesCode: false } };
  for (const entity of [
    { resource: "project", value: project },
    { resource: "team", value: projectTeam },
    { resource: "team", value: { ...projectTeam, id: "team:retired", projectId: null } },
    { resource: "manager", value: manager },
    { resource: "plugin", value: plugin },
    { resource: "role", value: unusedRole },
  ] as Entity[]) await publish(control, entity);

  control.handle("role.create", config => ({ id: "role:created", config }));
  control.handle("role.update", ({ id, config }) => ({ id, config }));
  control.handle("role.delete", () => null);

  const projectJumps: Array<[string, string]> = [];
  const defaultUpdates: Array<[string, string]> = [];
  const view = await mountRoles(t, control, {
    onOpenProjectTeam: (projectId, roleId) => projectJumps.push([projectId, roleId]),
    onRoleDefaultModelChange: (roleId, profileId) => defaultUpdates.push([roleId, profileId]),
  });

  const rdCard = button(view, "Edit role RD");
  assert.match(rdCard.textContent!, /1 project/);
  assert.doesNotMatch(rdCard.textContent!, /team|plugin/i);
  assert.ok(button(view, "Edit role Unused").textContent!.includes("Unused"));

  const modal = await openRoleDetails(view, "RD");
  const deleteBtn = button(modal, "Delete role");
  assert.equal(deleteBtn.disabled, true, "Delete role must be disabled while references exist");
  assert.match(deleteBtn.title, /all projects and Plugins/);
  assert.ok(modal.textContent!.includes("Used by (1)"));
  assert.doesNotMatch(modal.textContent!, /github-guard|Troupe Team|Team templates/);

  await click(button(modal, "Default model for RD"));
  const listbox = modal.querySelector("[role='listbox'][aria-label='Default model for RD']")!;
  await click([...listbox.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("gpt-6.3-astra"))!);
  assert.ok(modal.textContent!.includes("Unsaved changes (RD): Default CLI"));
  await click(button(modal, "Discard"));
  assert.ok(modal.textContent!.includes("Saved · Shared across projects"));

  await click(button(modal, "Default model for RD"));
  const listbox2 = modal.querySelector("[role='listbox'][aria-label='Default model for RD']")!;
  await click([...listbox2.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("gpt-6.3-astra"))!);
  await click(button(modal, "Save role"));
  assert.deepEqual(defaultUpdates, [["role:rd", "cli-profile:codex"]]);
  assert.equal(modal.open, true);

  await click(button(modal, "Troupe"));
  assert.deepEqual(projectJumps, [["project:troupe", "role:rd"]]);
  assert.equal(view.querySelector("dialog[open]") === null, true);

  const unusedModal = await openRoleDetails(view, "Unused");
  const deleteUnused = button(unusedModal, "Delete role");
  assert.equal(deleteUnused.disabled, false);
  await click(deleteUnused);
  const confirmDialog = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  await click(button(confirmDialog, "Delete role"));
  assert.deepEqual(control.requests.filter(req => req.method === "role.delete").map(req => req.params.input), [{ id: "role:unused" }]);
  assert.equal(unusedModal.open, true);
  await click(button(unusedModal, "Close role editor"));

  await click(button(view, "New role"));
  const newModal = view.querySelector<HTMLDialogElement>("dialog[open]")!;
  await fill(newModal.querySelector("#tpl-role-name")!, "Security");
  await click(button(newModal, "Read-only"));
  await click(button(newModal, "Default model for Security"));
  const newList = newModal.querySelector("[role='listbox'][aria-label='Default model for Security']")!;
  await click([...newList.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("gpt-6.3-astra"))!);
  await click(button(newModal, "Save role"));
  assert.deepEqual(defaultUpdates.at(-1), ["role:created", "cli-profile:codex"]);
  assert.equal(newModal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Security");
});

test("Plugin references alone block deletion without adding a Project reference", async t => {
  const { control } = skillScenario();
  await publish(control, { resource: "plugin", value: {
    id: "plugin:gh", checks: [], config: {
      name: "github-guard", auth: { kind: "none" }, endpoint: { kind: "stdio", command: "gh", args: [] },
      roles: { kind: "selected", roleIds: ["role:rd"] },
    },
  } });
  const view = await mountRoles(t, control);
  const modal = await openRoleDetails(view, "RD");
  assert.ok(modal.textContent!.includes("Used by (0)"));
  assert.equal(button(modal, "Delete role").disabled, true);
  await remove(control, { resource: "plugin", id: "plugin:gh" });
  assert.equal(button(modal, "Delete role").disabled, false);
});

test("Clean Role dialogs dismiss on close button and backdrop, while Escape layers combobox before dialog", async t => {
  const { control } = skillScenario();
  const view = await mountRoles(t, control);
  const dialog = await openRoleDetails(view, "RD");
  t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  await pointerGesture(dialog, 30, dialog, 30);
  assert.equal(dialog.open, true);
  await pointerGesture(dialog, 5, dialog, 5);
  assert.equal(dialog.open, false, "A press and release on the backdrop should dismiss a clean dialog.");
  const reopened = await openRoleDetails(view, "RD");
  await click(button(reopened, "Close role editor"));
  assert.equal(view.querySelector("dialog[open]") === null, true);

  const role = await openRoleDetails(view, "RD");
  t.mock.method(role, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  await click(button(role, "Default model for RD"));
  assert.ok(role.querySelector("[role=listbox][aria-label='Default model for RD']"));
  await pointerGesture(role, 5, role, 5);
  assert.equal(role.querySelector("[role=listbox][aria-label='Default model for RD']") === null, true, "A backdrop press dismisses only the model menu");
  assert.equal(role.open, true);
  await click(button(role, "Default model for RD"));
  await escape();
  assert.equal(role.querySelector("[role=listbox][aria-label='Default model for RD']") === null, true);
  assert.equal(role.open, true);
  await escape();
  assert.equal(view.querySelector("dialog[open]") === null, true);
});

test("Dirty Role editors retain changes across text-selection drags and backdrop clicks", async t => {
  const { control } = skillScenario();
  const view = await mountRoles(t, control);
  const dialog = await openRoleDetails(view, "RD");
  t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  const field = dialog.querySelector<HTMLInputElement | HTMLTextAreaElement>("#tpl-role-instructions")!;
  const draft = "Unsaved role";
  await fill(field, draft);
  const assertDraft = () => {
    assert.equal(dialog.open, true, "Keep the editor open when a text selection leaves the dialog or the backdrop is clicked.");
    assert.equal(field.value, draft, "Preserve unsaved editor input across backdrop gestures.");
  };
  await pointerGesture(field, 50, dialog, 5);
  assertDraft();
  await pointerGesture(dialog, 5, dialog, 5);
  assertDraft();
  await click(button(dialog, "Close"));
  assert.equal(dialog.open, false);
});

test("repeated Role saves issue a single update while the RPC is pending", async t => {
  const { control } = skillScenario();
  control.handle("role.update", ({ id, config }) => ({ id, config }));
  const view = await mountRoles(t, control);
  const dialog = await openRoleDetails(view, "RD");
  const form = dialog.querySelector<HTMLFormElement>("form")!;
  await fill(form.querySelector("#tpl-role-name")!, "RD v2");
  const save = button(form, "Save role");
  const release = control.hold("role.update");
  try {
    await act(async () => { save.click(); save.click(); });
    await act(async () => form.requestSubmit());
    assert.equal(control.requests.filter(request => request.method === "role.update").length, 1);
  } finally {
    await act(async () => release());
  }
  assert.equal(dialog.open, true);
  assert.equal(save.disabled, true);
});

test("New role validates its name on blur and focuses it on invalid submit", async t => {
  const { control } = skillScenario();
  control.handle("role.create", config => ({ id: "role:new", config }));
  const view = await mountRoles(t, control);
  await click(button(view, "New role"));
  const form = view.querySelector<HTMLFormElement>("dialog form")!;
  const name = form.querySelector<HTMLInputElement>("#tpl-role-name")!;
  assert.equal(form.querySelector("[aria-invalid=true], .field-error") === null, true);
  await act(async () => { name.focus(); name.blur(); });
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.equal(fieldMessage(name), "Enter a role name.");
  await fill(name, "Valid");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  assert.equal(fieldMessage(name), null);
  await fill(name, "   ");
  assert.equal(fieldMessage(name), "Enter a role name.");
  await click(button(form, "Save role"));
  assert.equal(document.activeElement === name, true);
  assert.equal(control.requests.some(request => request.method === "role.create"), false);
  await fill(name, "  New reviewer  ");
  await click(button(form, "Save role"));
  const request = control.requests.find(item => item.method === "role.create");
  assert.ok(request);
  assert.deepEqual(request.params.input, { name: "New reviewer", writesCode: true, instructions: "" });
});

test("Canceling delete confirmation inside Role editor preserves open dialog and unsaved draft", async t => {
  const { control } = skillScenario();
  const unusedRole: Role = { id: "role:solo", config: { name: "Solo", instructions: "Initial solo instructions", writesCode: false } };
  await publish(control, { resource: "role", value: unusedRole });
  control.handle("role.delete", ({ id }) => {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "role", id } } });
    return null;
  });

  const view = await mountRoles(t, control);
  const roleDialog = await openRoleDetails(view, "Solo");
  const roleInstr = roleDialog.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!;
  await fill(roleInstr, "Unsaved Role Draft");
  await click(button(roleDialog, "Delete role"));
  const confirmRole = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  await click(button(confirmRole, "Cancel"));
  assert.equal(roleDialog.open, true, "Canceling role delete must keep the Role modal open");
  assert.equal(roleInstr.value, "Unsaved Role Draft", "Canceling role delete must preserve unsaved Role edits");
  assert.equal(control.requests.filter(req => req.method === "role.delete").length, 0);

  await click(button(roleDialog, "Delete role"));
  const confirmRole2 = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  await click(button(confirmRole2, "Delete role"));
  assert.equal(roleDialog.open, true, "Confirming role delete when other roles remain must keep RoleConfigModal open on a neighbor");
  assert.equal(roleDialog.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Reviewer");
  assert.equal(control.requests.filter(req => req.method === "role.delete").length, 1);
});

test("RoleConfigModal retains saved config when Default CLI updates before delayed domainChanged and syncs cleanly after arrival", async t => {
  const { control } = skillScenario();
  await publish(control, {
    resource: "cliProfile",
    value: { id: "cli-profile:sonnet", config: { name: "Claude sonnet", cli: "claude", model: "sonnet", reasoning: "medium", flags: [] } },
  });
  const savedRoles: Role[] = [];
  control.handle("role.update", ({ id, config }) => {
    const updated: Role = { id, config };
    savedRoles.push(updated);
    return updated;
  });

  const view = await mountRoles(t, control);
  const modal = await openRoleDetails(view, "RD");
  const instr = modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!;
  await fill(instr, "Async saved role instructions");
  await click(button(modal, "Read-only"));
  await click(button(modal, "Default model for RD"));
  const menu = modal.querySelector("[role='listbox'][aria-label='Default model for RD']")!;
  await click([...menu.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("sonnet"))!);

  await click(button(modal, "Save role"));
  const lastUpdatedRole = savedRoles.at(-1);
  assert.ok(lastUpdatedRole);
  assert.equal(instr.value, "Async saved role instructions",
    "Updating Default CLI before delayed domainChanged must not bounce Role instructions back to stale snapshot");
  assert.equal(button(modal, "Read-only").getAttribute("aria-pressed"), "true",
    "Updating Default CLI before delayed domainChanged must not bounce Role access back to stale snapshot");
  assert.equal(button(modal, "Save role").disabled, true);

  await publish(control, { resource: "role", value: lastUpdatedRole });
  assert.equal(instr.value, "Async saved role instructions");

  await publish(control, {
    resource: "role",
    value: { ...lastUpdatedRole, config: { ...lastUpdatedRole.config, instructions: "External update after sync" } },
  });
  assert.equal(instr.value, "External update after sync",
    "After delayed domainChanged catches up, later external updates must flow into the clean editor");
});

test("RoleConfigModal Discard during pending delayed domainChanged restores saved baseline instead of pre-save snapshot", async t => {
  const { control } = skillScenario();
  const savedRoles: Role[] = [];
  control.handle("role.update", ({ id, config }) => {
    const updated: Role = { id, config };
    savedRoles.push(updated);
    return updated;
  });

  const view = await mountRoles(t, control);
  const modal = await openRoleDetails(view, "RD");
  const instr = modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!;
  await fill(instr, "Saved v1 pending event");
  await click(button(modal, "Save role"));
  assert.equal(instr.value, "Saved v1 pending event");

  await fill(instr, "Temporary v2 edit");
  await click(button(modal, "Discard"));
  assert.equal(instr.value, "Saved v1 pending event",
    "Discard while domainChanged is pending must reset to the saved baseline rather than pre-save snapshot");
  assert.equal(button(modal, "Save role").disabled, true);

  const savedRole = savedRoles.at(-1);
  assert.ok(savedRole);
  await publish(control, { resource: "role", value: savedRole });
  await publish(control, {
    resource: "role",
    value: { ...savedRole, config: { ...savedRole.config, instructions: "External v3" } },
  });
  assert.equal(instr.value, "External v3");
});

test("RoleConfigModal handles trailing-space external sync, neighbor validation reset, create-mode guard and fresh delete closure", async t => {
  const { control } = skillScenario();
  const view = await mountRoles(t, control);
  const modal = await openRoleDetails(view, "RD");
  const nameInput = modal.querySelector<HTMLInputElement>("#tpl-role-name")!;
  const instr = modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!;

  await fill(nameInput, "RD ");
  assert.equal(button(modal, "Save role").disabled, true);
  await publish(control, {
    resource: "role",
    value: { id: "role:rd", config: { name: "RD", instructions: "External sync despite trailing space", writesCode: true } },
  });
  assert.equal(instr.value, "External sync despite trailing space",
    "Trailing whitespace with no effective diff must not block external snapshot synchronization");

  await click(button(modal, "New role"));
  const newName = modal.querySelector<HTMLInputElement>("#tpl-role-name")!;
  await fill(newName, "Architect");
  await fill(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")!, "Keep create draft");
  assert.equal(button(modal, "New role").disabled, true, "Disable + New role while already in create mode");
  assert.equal(newName.value, "Architect");
  assert.equal(modal.querySelector<HTMLTextAreaElement>("#tpl-role-instructions")?.value, "Keep create draft");

  const rdOption = [...modal.querySelectorAll<HTMLButtonElement>(".home-team-roster-list [role='option']")]
    .find(opt => opt.textContent?.includes("RD"))!;
  await click(rdOption);
  const activeName = modal.querySelector<HTMLInputElement>("#tpl-role-name")!;
  await fill(activeName, "   ");
  await act(async () => { activeName.focus(); activeName.blur(); });
  assert.equal(fieldMessage(activeName), "Enter a role name.");
  await remove(control, { resource: "role", id: "role:rd" });
  assert.equal(modal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Reviewer");
  assert.equal(fieldMessage(modal.querySelector<HTMLInputElement>("#tpl-role-name")!), null,
    "External deletion switching to a neighbor role must clear stale validation errors");
  await click(button(modal, "Close role editor"));

  const soloControl = new FakeControl();
  const solo: Role = { id: "role:solo-only", config: { name: "Solo", instructions: "Only role", writesCode: true } };
  await publish(soloControl, { resource: "role", value: solo });
  soloControl.handle("role.delete", () => null);
  const soloView = await mountRoles(t, soloControl);
  const soloModal = await openRoleDetails(soloView, "Solo");
  await click(button(soloModal, "Delete role"));
  const confirmDialog = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  const fresh: Role = { id: "role:fresh-added", config: { name: "Fresh", instructions: "Added while confirming", writesCode: false } };
  await publish(soloControl, { resource: "role", value: fresh });
  await click(button(confirmDialog, "Delete role"));
  assert.equal(soloModal.open, true, "Deleting the previously last role must keep modal open when another role arrived during confirmation");
  assert.equal(soloModal.querySelector<HTMLInputElement>("#tpl-role-name")?.value, "Fresh");
});
