import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import type { Entity, EntityKey, Role } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click, fill, mountTemplates, openTemplateDetails } from "./org-dom";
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

test("Local distinguishes an empty collection from a filtered role list", async t => {
  const control = new FakeControl();
  const view = await mountTemplates(t, control);
  assert.match(view.textContent!, /No global team templates yet/i);
  assert.match(view.textContent!, /No roles yet/i);
  for (const config of [
    { name: "Builder", instructions: "Ship changes." },
    { name: "Reviewer", instructions: "Review ship readiness.", writesCode: false },
    { name: "QA", instructions: "Check regressions.", writesCode: false },
  ]) await publish(control, { resource: "role", value: { id: config.name, config } });
  const visible = () => [...view.querySelectorAll("button[aria-label^='View role ']")]
    .map(item => item.getAttribute("aria-label")!.slice("View role ".length)).sort();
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
  assert.doesNotMatch(view.textContent!, /Ship changes\./);
});

test("Role details expose full instructions and import link state from the latest snapshot", async t => {
  const control = new FakeControl();
  const role: Role = { id: "role:review", config: { name: "Reviewer", writesCode: false,
    instructions: "Check the change.\n\nRecord actionable feedback." },
    sourceLink: { originalPath: "/roles/review.md", status: "intact" } };
  await publish(control, { resource: "role", value: role });
  const view = await mountTemplates(t, control);
  const dialog = await openTemplateDetails(view, "role", "Reviewer");
  assert.match(dialog.textContent!, /Check the change\.\s+Record actionable feedback\./);
  assert.match(dialog.textContent!, /Original path \/roles\/review.md is linked and intact/);
  assert.match(dialog.textContent!, /Read-only/);
  const renamed: Role = { ...role, config: { ...role.config, name: "Auditor", instructions: "Read release notes." },
    sourceLink: { originalPath: "/roles/audit.md", status: "broken" } };
  await publish(control, { resource: "role", value: renamed });
  assert.equal(dialog.getAttribute("aria-label"), "Auditor");
  assert.match(dialog.textContent!, /Read release notes\./);
  assert.match(dialog.textContent!, /Original path \/roles\/audit.md link is broken/);
  assert.ok(button(dialog, "Default model for Auditor"));
  assert.doesNotMatch(dialog.textContent!, /Record actionable feedback|is linked and intact/);
  await remove(control, { resource: "role", id: role.id });
  assert.equal(view.querySelector("dialog[open]"), null);
  await publish(control, { resource: "role", value: role });
  assert.equal(view.querySelector("dialog[open]"), null);
});

test("Role details report an unavailable import link index for a role without a source link", async t => {
  const { control } = skillScenario();
  control.importLinksProblem = "The link index is unavailable.";
  const view = await mountTemplates(t, control);
  const role = await openTemplateDetails(view, "role", "RD");
  assert.match(role.textContent!, /Import link status unknown: link index has a problem/);
  await act(async () => control.emit({ kind: "importLinksProblemChanged", problem: null }));
  assert.doesNotMatch(role.textContent!, /Import link status unknown/);
});

test("open Team details follow changes to the team and its members, and close on deletion", async t => {
  const { control, teams } = skillScenario();
  const [team] = teams();
  const view = await mountTemplates(t, control);
  const dialog = await openTemplateDetails(view, "team", team.config.name);
  assert.match(dialog.textContent!, /Reviewer/);
  assert.match(dialog.textContent!, /opus/);
  const rd = team.config.roles[0];
  await publish(control, { resource: "team", value: { ...team,
    config: { name: "Core team", roles: [{ ...rd, count: 0 }] } } });
  await publish(control, { resource: "role", value: { id: rd.roleId, config: { name: "Dev", instructions: "", writesCode: true } } });
  assert.equal(dialog.getAttribute("aria-label"), "Core team");
  assert.match(dialog.textContent!, /Dev/);
  assert.match(dialog.textContent!, /On-demand/);
  assert.doesNotMatch(dialog.textContent!, /Reviewer/);
  await remove(control, { resource: "team", id: team.id });
  assert.equal(view.querySelector("dialog[open]"), null);
  await publish(control, { resource: "team", value: team });
  assert.equal(view.querySelector("dialog[open]"), null);
});

test("Team and Role details dismiss on their close buttons and backdrop", async t => {
  const { control, teams } = skillScenario();
  const view = await mountTemplates(t, control);
  for (const [kind, name] of [["team", teams()[0].config.name], ["role", "RD"]] as const) {
    const dialog = await openTemplateDetails(view, kind, name);
    t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
    await pointerGesture(dialog, 30, dialog, 30);
    assert.ok(dialog.open);
    await pointerGesture(dialog, 5, dialog, 5);
    assert.ok(!dialog.open, "A press and release on the backdrop should dismiss the details.");
    const reopened = await openTemplateDetails(view, kind, name);
    await click(button(reopened, `Close ${kind} details`));
    assert.equal(view.querySelector("dialog[open]"), null);
  }
});

test("Escape dismisses the Role model picker before the drawer and also closes Team details", async t => {
  const { control, teams } = skillScenario();
  const view = await mountTemplates(t, control);
  const role = await openTemplateDetails(view, "role", "RD");
  await click(button(role, "Default model for RD"));
  assert.ok(role.querySelector("[role=listbox]"));
  await escape();
  assert.equal(role.querySelector("[role=listbox]"), null);
  assert.ok(role.open);
  await escape();
  assert.equal(view.querySelector("dialog[open]"), null);
  const team = await openTemplateDetails(view, "team", teams()[0].config.name);
  assert.ok(team.open);
  await escape();
  assert.equal(view.querySelector("dialog[open]"), null);
});

test("dragging Role instructions outside leaves details open", async t => {
  const { control } = skillScenario();
  await publish(control, { resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "Select these instructions." } } });
  const view = await mountTemplates(t, control);
  const dialog = await openTemplateDetails(view, "role", "RD");
  t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  const instructions = dialog.querySelector(".template-instructions")!;
  await pointerGesture(instructions, 50, dialog, 5);
  assert.ok(dialog.open, "Keep Role details open when a text selection starts inside and ends outside the drawer.");
});

test("one backdrop click dismisses just the Role model list", async t => {
  const { control } = skillScenario();
  const view = await mountTemplates(t, control);
  const dialog = await openTemplateDetails(view, "role", "RD");
  t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  await click(button(dialog, "Default model for RD"));
  assert.ok(dialog.querySelector("[role=listbox]"));
  await pointerGesture(dialog, 5, dialog, 5);
  assert.ok(!dialog.querySelector("[role=listbox]"), "A backdrop press should dismiss the model list.");
  assert.ok(dialog.open, "A backdrop press that dismisses a model list must leave its Role drawer open.");
  await pointerGesture(dialog, 5, dialog, 5);
  assert.ok(!dialog.open, "A subsequent backdrop press should dismiss the Role drawer.");
});

test("Role and Team editors retain changes across text-selection drags and backdrop clicks", async t => {
  const { control } = skillScenario();
  const view = await mountTemplates(t, control);
  for (const kind of ["role", "team"] as const) {
    if (kind === "role") await click(button(await openTemplateDetails(view, "role", "RD"), "Edit role"));
    else await click(button(view, "New team template"));
    const dialog = view.querySelector<HTMLDialogElement>("dialog[open]")!;
    t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
    const field = dialog.querySelector<HTMLInputElement | HTMLTextAreaElement>(kind === "role" ? "#tpl-role-instructions" : "#tpl-team-name")!;
    const draft = "Unsaved " + kind;
    await fill(field, draft);
    const assertDraft = () => {
      assert.ok(dialog.open, "Keep the editor open when a text selection leaves the dialog or the backdrop is clicked.");
      assert.equal(field.value, draft, "Preserve unsaved editor input across backdrop gestures.");
    };
    await pointerGesture(field, 50, dialog, 5);
    assertDraft();
    await pointerGesture(dialog, 5, dialog, 5);
    assertDraft();
    if (kind === "team") {
      await click(button(dialog, "RD model"));
      assert.ok(dialog.querySelector("[role=listbox]"));
      await pointerGesture(dialog, 5, dialog, 5);
      assert.ok(!dialog.querySelector("[role=listbox]"), "Dismiss only the Team editor's model list.");
      assertDraft();
    }
    await click(button(dialog, "Cancel"));
    assert.ok(!dialog.open);
  }
});

for (const [kind, method, saveLabel] of [
  ["team", "team.update", "Save template"],
  ["role", "role.update", "Save role"],
] as const) {
  test(`repeated ${kind} saves issue a single update while the RPC is pending`, async t => {
    const { control, teams } = skillScenario();
    control.handle("role.update", ({ id, config }) => ({ id, config }));
    const view = await mountTemplates(t, control);
    const name = kind === "team" ? teams()[0].config.name : "RD";
    await click(button(await openTemplateDetails(view, kind, name), `Edit ${kind}`));
    const form = view.querySelector<HTMLFormElement>("dialog[open] form")!;
    const save = button(form, saveLabel);
    const release = control.hold(method);
    try {
      await act(async () => { save.click(); save.click(); });
      await act(async () => form.requestSubmit());
      assert.equal(control.requests.filter(request => request.method === method).length, 1,
        `Ignore additional ${kind} form submits until the pending ${method} finishes.`);
    } finally {
      await act(async () => release());
    }
    assert.ok(!view.querySelector("dialog[open]"));
  });
}

function fieldMessage(field: HTMLElement) {
  const id = field.getAttribute("aria-describedby");
  return id ? document.getElementById(id)?.textContent : null;
}

for (const { open, selector, save, method, message } of [
  { open: "New team template", selector: "#tpl-team-name", save: "Save template", method: "team.create", message: "Enter a template name." },
  { open: "New role", selector: "#tpl-role-name", save: "Save role", method: "role.create", message: "Enter a role name." },
] as const) {
  test(open + " validates its name on blur and focuses it on invalid submit", async t => {
    const { control } = skillScenario();
    control.handle("role.create", config => ({ id: "role:new", config }));
    control.handle("team.create", input => ({ id: "team:new", ...input }));
    const view = await mountTemplates(t, control);
    await click(button(view, open));
    const form = view.querySelector<HTMLFormElement>("dialog form")!;
    const name = form.querySelector<HTMLInputElement>(selector)!;
    assert.equal(form.querySelector("[aria-invalid=true], .field-error"), null);
    await act(async () => { name.focus(); name.blur(); });
    assert.equal(name.getAttribute("aria-invalid"), "true");
    assert.equal(fieldMessage(name), message);
    await fill(name, "Valid");
    assert.equal(name.hasAttribute("aria-invalid"), false);
    assert.equal(fieldMessage(name), null);
    await fill(name, "   ");
    assert.equal(fieldMessage(name), message);
    await click(button(form, save));
    assert.equal(document.activeElement, name);
    assert.equal(control.requests.some(request => request.method === method), false);
    await fill(name, "  New template  ");
    await click(button(form, save));
    const request = control.requests.find(item => item.method === method);
    assert.ok(request);
    if (method === "role.create") {
      assert.deepEqual(request.params.input, { name: "New template", writesCode: true, instructions: "" });
    }
  });
}

test("Team templates can save an empty selection and keep RPC errors in the form", async t => {
  const { control } = skillScenario();
  const view = await mountTemplates(t, control);
  await click(button(view, "New team template"));
  const form = view.querySelector<HTMLFormElement>("dialog form")!;
  const picker = form.querySelector<HTMLElement>('[role="group"][aria-label="Pick roles"]')!;
  const toggles = [...picker.querySelectorAll<HTMLButtonElement>(".role-toggle")];
  for (const toggle of toggles) await click(toggle);
  await act(async () => { toggles[0].focus(); toggles[1].focus(); });
  assert.equal(document.activeElement, toggles[1]);
  assert.equal(picker.querySelector("[aria-invalid], [data-invalid]"), null, "Moving within the role picker must not mark its buttons invalid.");
  assert.equal(form.querySelector(".field-error"), null);
  await click(button(form, "Save template"));
  const name = form.querySelector<HTMLInputElement>("#tpl-team-name")!;
  assert.equal(document.activeElement, name);
  assert.equal(fieldMessage(name), "Enter a template name.");
  assert.ok(!picker.hasAttribute("aria-invalid") && !picker.hasAttribute("aria-describedby"));
  await fill(name, "Triage");
  control.handle("team.create", () => { throw new FakeRpcError("Team name already exists.", -32602); });
  await click(button(form, "Save template"));
  assert.match(form.querySelector("[role='alert']")?.textContent || "", /Team name already exists/);
  assert.equal(name.value, "Triage");
  assert.equal(form.querySelector("[aria-invalid=true]"), null);
  control.handle("team.create", input => ({ id: "team:new", ...input }));
  await fill(name, "Solo");
  await click(button(form, "Save template"));
  assert.deepEqual(control.requests.filter(item => item.method === "team.create").at(-1)?.params.input,
    { projectId: null, config: { name: "Solo", roles: [] } });
});

test("unavailable Role errors focus the corresponding Remove action while other missing models stay editable", async t => {
  const { control } = skillScenario();
  const view = await mountTemplates(t, control);
  await click(button(view, "New team template"));
  const form = view.querySelector<HTMLFormElement>("dialog form")!;
  await fill(form.querySelector("#tpl-team-name")!, "Triage");
  await publish(control, { resource: "role", value: { id: "role:audit", config: { name: "Auditor", instructions: "" } } });
  await click(button(form, "Auditor"));
  const rows = [...form.querySelectorAll(".member-grid-row")];
  await remove(control, { resource: "role", id: "role:rd" });
  await remove(control, { resource: "role", id: "role:reviewer" });
  await remove(control, { resource: "cliProfile", id: "cli-profile:claude" });
  const first = button(rows[0], "Remove"), second = button(rows[1], "Remove");
  const model = rows[2].querySelector<HTMLButtonElement>('button[role="combobox"]')!;
  await click(button(form, "Save template"));
  assert.equal(document.activeElement, first);
  assert.equal(form.querySelectorAll(".field-error").length, 3);
  for (const target of [first, second]) {
    assert.equal(target.hasAttribute("aria-invalid"), false);
    assert.equal(target.dataset.invalid, "true");
    assert.equal(fieldMessage(target), "Remove this unavailable role before saving.");
    const detail = document.getElementById(target.getAttribute("aria-describedby")!);
    assert.ok(detail?.matches("span.field-error") && target.closest(".member-grid-row")?.contains(detail));
  }
  assert.notEqual(first.getAttribute("aria-describedby"), second.getAttribute("aria-describedby"));
  assert.ok(!form.querySelector('button:not([role="combobox"])[aria-invalid], [role="group"][aria-invalid]'));
  assert.equal(model.getAttribute("aria-invalid"), "true");
  assert.match(fieldMessage(model) || "", /Enable at least one model/);
  assert.equal(model.getAttribute("aria-expanded"), "false");
  assert.equal(model.getAttribute("aria-disabled"), "true");
  await click(first);
  await click(button(form, "Save template"));
  assert.equal(document.activeElement, second);
  await click(second);
  await click(button(form, "Save template"));
  assert.equal(document.activeElement, model);
  assert.equal(form.querySelectorAll(".field-error").length, 1);
  assert.equal(control.requests.some(item => item.method === "team.create"), false);
});

test("Team model fields identify each missing model, then use the available profile for on-demand roles", async t => {
  const { control } = skillScenario();
  await remove(control, { resource: "cliProfile", id: "cli-profile:claude" });
  control.handle("team.create", input => ({ id: "team:new", ...input }));
  const view = await mountTemplates(t, control);
  await click(button(view, "New team template"));
  const form = view.querySelector<HTMLFormElement>("dialog form")!;
  await fill(form.querySelector("#tpl-team-name")!, "On call");
  const first = button(form, "RD model"), second = button(form, "Reviewer model");
  assert.equal(form.querySelector(".field-error"), null);
  await act(async () => { first.focus(); first.blur(); });
  assert.match(fieldMessage(first) || "", /Enable at least one model/);
  assert.equal(fieldMessage(second), null);
  await click(button(form, "Save template"));
  assert.equal(document.activeElement, first);
  assert.equal(first.getAttribute("aria-invalid"), "true");
  assert.equal(second.getAttribute("aria-invalid"), "true");
  assert.notEqual(first.getAttribute("aria-describedby"), second.getAttribute("aria-describedby"));
  assert.equal(control.requests.some(item => item.method === "team.create"), false);
  await publish(control, { resource: "cliProfile", value: {
    id: "cli-profile:ready", config: { name: "Ready", cli: "codex", model: "available", flags: [] },
  } });
  assert.equal(form.querySelector(".field-error, [aria-invalid=true]"), null);
  assert.match(button(form, "RD model").textContent!, /available/);
  await click(button(form, "Save template"));
  const request = control.requests.find(item => item.method === "team.create");
  assert.deepEqual(request?.params.input, { projectId: null, config: { name: "On call", roles: [
    { roleId: "role:rd", count: 0, cliOrder: ["cli-profile:ready"], overrides: "", skills: [] },
    { roleId: "role:reviewer", count: 0, cliOrder: ["cli-profile:ready"], overrides: "", skills: [] },
  ] } });
});

test("Manager-only templates can be created and renamed with an empty Role and CLI Profile catalog", async t => {
  const control = new FakeControl();
  const team = { id: "team:manager", projectId: null, config: { name: "Solo", roles: [] } };
  await publish(control, { resource: "team", value: team });
  control.handle("team.create", input => ({ id: "team:new", ...input }));
  control.handle("team.update", ({ id, config }) => ({ id, config, projectId: null }));
  const view = await mountTemplates(t, control);
  const details = await openTemplateDetails(view, "team", team.config.name);
  assert.match(details.textContent || "", /Manager only/);
  await click(button(details, "Edit team"));
  const edit = view.querySelector<HTMLFormElement>("dialog form")!;
  await fill(edit.querySelector("#tpl-team-name")!, "Renamed");
  await click(button(edit, "Save template"));
  assert.deepEqual(control.requests.find(item => item.method === "team.update")?.params.input,
    { id: team.id, config: { name: "Renamed", roles: [] } });
  await click(button(view, "New team template"));
  const create = view.querySelector<HTMLFormElement>("dialog form")!;
  await fill(create.querySelector("#tpl-team-name")!, "New solo team");
  await click(button(create, "Save template"));
  assert.deepEqual(control.requests.find(item => item.method === "team.create")?.params.input,
    { projectId: null, config: { name: "New solo team", roles: [] } });
});
