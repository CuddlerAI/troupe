import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import type { OrgRegistry } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click, fill, mountTemplates } from "./org-dom";

async function openRepositories(view: Element) {
  const summary = [...view.querySelectorAll("summary")].find(item => item.textContent?.includes("Manage repositories"));
  assert.ok(summary);
  const details = summary.closest("details")!;
  assert.equal(details.open, false);
  await click(summary);
  assert.equal(details.open, true);
  return details;
}

test("connects with local Git credentials, then syncs, pins and confirms removal through domain events", async t => {
  const control = new FakeControl();
  const original = "a".repeat(40);
  const latest = "b".repeat(40);
  let registry: OrgRegistry = {
    id: "org-registry:design", orgName: "Design office", docs: [], teams: [],
    config: { name: "Design", source: { kind: "git", url: "git@example.org:design/shared" }, lockedCommit: original },
  };
  function update(value: OrgRegistry) {
    registry = value;
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value } } });
    return value;
  }
  control.handle("orgRegistry.create", input => update({ ...registry, config: { ...input, lockedCommit: original } }));
  control.handle("orgRegistry.sync", () => update({ ...registry, availableCommit: latest, lastSyncedAt: "2026-12-01T10:00:00Z" }));
  control.handle("orgRegistry.pin", ({ commit }) => update({ ...registry, config: { ...registry.config, lockedCommit: commit } }));
  control.handle("orgRegistry.delete", ({ id }) => {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "orgRegistry", id } } });
    return null;
  });
  const view = await mountTemplates(t, control);
  assert.ok(button(view, "Local"));
  await click(button(view, "Organization"));
  const repositories = await openRepositories(view);
  const form = repositories.querySelector("form")!;
  await fill(form.querySelector("[name=name]")!, "Design");
  const url = form.querySelector("[name=url]")!;
  for (const invalid of ["https://user:pass@example.org/repo", "HTTPS://token@example.org/repo", "user:pass@host:repo"]) {
    await fill(url, invalid);
    assert.equal(button(form, "Connect").disabled, true);
    assert.match(form.textContent!, /embedded credentials/i);
  }
  assert.equal(control.requests.some(r => r.method === "orgRegistry.create"), false);
  await fill(url, "git@example.org:design/shared");
  await fill(form.querySelector("[name=branch]")!, "develop");
  await click(button(form, "Connect"));
  const request = control.requests.find(r => r.method === "orgRegistry.create");
  assert.deepEqual(request?.params.input, { name: "Design", source: { kind: "git", url: "git@example.org:design/shared", branch: "develop" } });
  assert.match(view.textContent!, /Design office/);
  assert.match(view.textContent!, /aaaaaaa/);
  await click(button(view, "Sync now"));
  assert.match(view.textContent!, /Update available/);
  await click(button(view, "Update to latest"));
  assert.deepEqual(control.requests.find(r => r.method === "orgRegistry.pin")?.params.input, { id: registry.id, commit: latest });
  assert.match(view.textContent!, /bbbbbbb/);
  await click(button(view, "Remove"));
  assert.equal(control.requests.some(r => r.method === "orgRegistry.delete"), false);
  await click(button(view, "Cancel"));
  await click(button(view, "Remove"));
  await click(button(view, "Confirm removal"));
  assert.deepEqual(control.requests.find(r => r.method === "orgRegistry.delete")?.params.input, { id: registry.id });
  assert.doesNotMatch(view.textContent!, /Design office/);
});

test("keeps sync warnings separate from failed repository updates and removal", async t => {
  const control = new FakeControl();
  const registry: OrgRegistry = { id: "org-registry:design", orgName: "Design", docs: [], teams: [],
    config: { name: "Design", source: { kind: "git", url: "git@example.org:design/shared" }, lockedCommit: "a".repeat(40) },
    availableCommit: "b".repeat(40), syncError: "Private sync detail" };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value: registry } } });
  for (const method of ["orgRegistry.sync", "orgRegistry.pin", "orgRegistry.delete"] as const) {
    control.handle(method, () => { throw new FakeRpcError("Private action detail", -32602); });
  }
  const view = await mountTemplates(t, control);
  await click(button(view, "Organization"));
  const repositories = await openRepositories(view);
  const card = repositories.querySelector("article")!;
  await click(button(card, "Sync now"));
  assert.equal(card.querySelectorAll("[role=alert]").length, 1);
  assert.match(card.textContent!, /Sync failed/);
  await click(button(card, "Update to latest"));
  assert.match(card.textContent!, /Could not update the locked commit/);
  await click(button(card, "Remove"));
  await click(button(card, "Confirm removal"));
  assert.match(card.textContent!, /Could not remove the repository/);
  assert.match(card.textContent!, /Sync failed/);
  assert.doesNotMatch(card.textContent!, /Private (sync|action) detail|Could not update the locked commit/);
});

test("filters templates and docs, inspects the locked copy offline, and copies document text", async t => {
  const control = new FakeControl();
  const registry: OrgRegistry = {
    id: "org-registry:tools", orgName: "Tooling", config: { name: "Tools", source: { kind: "git", url: "ssh://git@example.com/templates" } },
    syncError: "Private server diagnostic",
    teams: [{ schemaVersion: 1, slug: "delivery", name: "Delivery", description: "Release support",
      docs: ["playbook"], roleDefinitions: [{ slug: "auditor", name: "Auditor", writesCode: false, instructions: "Verify the release." },
        { slug: "expert", name: "Expert", writesCode: false, instructions: "Investigate." }],
      roles: [{ roleSlug: "auditor", count: 2, overrides: "Read the changelog.",
        modelPreferences: [{ cli: "codex", model: "atlas", reasoning: "high" }, { cli: "agy", model: "quick" }],
        skills: [{ sourceUrl: "https://example.com/skills", skill: "lint" }] },
        { roleSlug: "expert", count: 0, overrides: "", modelPreferences: [{ cli: "codex", model: "atlas" }], skills: [] }] }],
    docs: [{ slug: "playbook", title: "Playbook", content: "Use the checklist." }],
  };
  for (const value of [registry, { ...registry, id: "org-registry:empty", orgName: "Studio", docs: [], teams: [] }]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value } } });
  }
  const view = await mountTemplates(t, control);
  await click(button(view, "Organization"));
  const repositories = await openRepositories(view);
  assert.match(repositories.textContent!, /Sync failed/);
  assert.doesNotMatch(view.textContent!, /Private server diagnostic/);
  const templates = view.querySelector("section[aria-label='Shared team templates']")!;
  const search = templates.querySelector('input[aria-label="Search templates"]')!;
  for (const query of ["DELIV", "release", "auditor"]) {
    await fill(search, query);
    assert.match(templates.textContent!, /Delivery/);
  }
  await fill(search, "other");
  assert.doesNotMatch(templates.textContent!, /Delivery/);
  await fill(search, "");
  const source = view.querySelector('select[aria-label="Organization"]')!;
  await fill(source, "org-registry:empty");
  assert.doesNotMatch(templates.textContent!, /Delivery/);
  await fill(source, "");
  assert.match(templates.textContent!, /Tooling/);
  assert.doesNotMatch(templates.textContent!, /Pre-start|On-demand|atlas|Verify the release/);
  const inspect = button(templates, "Inspect");
  assert.equal(inspect.getAttribute("aria-expanded"), "false");
  await click(inspect);
  assert.equal(inspect.getAttribute("aria-expanded"), "true");
  assert.match(templates.textContent!, /On-demand/);
  assert.doesNotMatch(templates.textContent!, /×\s*0|Instances:\s*0/);
  for (const text of ["Read-only", "Pre-start ×2", "Verify the release.", "Read the changelog.", "codex · atlas · high",
    "agy · quick", "https://example.com/skills", "Playbook"]) assert.ok(templates.textContent!.includes(text), text);
  const docs = view.querySelector("section[aria-label='Shared docs']")!;
  await click(button(templates, "Close details"));
  assert.doesNotMatch(templates.textContent!, /Verify the release/);
  const docSearch = docs.querySelector('input[aria-label="Search docs"]')!;
  await fill(docSearch, "other");
  assert.doesNotMatch(docs.textContent!, /Playbook/);
  await fill(docSearch, "checklist");
  await click(docs.querySelector("summary")!);
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  const copy = t.mock.method(page.navigator.clipboard, "writeText", async () => {});
  await click(button(docs, "Copy"));
  assert.deepEqual(copy.mock.calls[0].arguments, ["Use the checklist."]);
  assert.match(docs.textContent!, /Copied/);
  copy.mock.mockImplementation(async () => { throw Error("Permission denied"); });
  await click(button(docs, "Copy"));
  assert.match(docs.textContent!, /Clipboard unavailable/);
});

test("closes the import form when the locked template disappears and keeps it closed after a resync", async t => {
  const control = new FakeControl();
  const registry: OrgRegistry = {
    id: "registry:lab", orgName: "Lab", docs: [],
    config: { name: "Lab", source: { kind: "git", url: "git@example.org:lab/templates" } },
    teams: [{ slug: "review", name: "Review", schemaVersion: 1, docs: [], roles: [], roleDefinitions: [] }],
  };
  function update(value: OrgRegistry) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value } } });
  }
  update(registry);
  const view = await mountTemplates(t, control);
  await click(button(view, "Organization"));
  await click(button(view, "Import to local..."));
  const dialog = () => view.querySelector('[role="dialog"][aria-label="Import team"]');
  assert.ok(dialog());
  await act(async () => update({ ...registry, teams: [] }));
  assert.equal(dialog(), null);
  await act(async () => update(registry));
  assert.equal(dialog(), null);
  await click(button(view, "Import to local..."));
  assert.ok(dialog());
});
