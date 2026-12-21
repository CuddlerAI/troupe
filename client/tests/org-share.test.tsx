import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { Entity, OrgPublishPreview, OrgRegistry } from "../src/generated/contract";
import { button, click, fill, mountTemplates, openTemplateDetails } from "./org-dom";
import { FakeControl, FakeRpcError } from "./fake-control";

const team = { id: "team:review", config: { name: "Review team", roles: [] } };
const registry: OrgRegistry = {
  id: "registry:eng", config: { name: "Engineering", source: { kind: "git", url: "git@example.org:teams/eng.git" } },
  orgName: "Engineering", docs: [], teams: [],
};
const preview: OrgPublishPreview = {
  rulesValid: true, hostingToolStatus: "ready", credentialFindings: [], absolutePathFindings: [], droppedLocalSkills: [],
  files: [{ path: "teams/review.json", status: "new" }],
  portable: { slug: "review-team", name: "Review team", schemaVersion: 1, docs: [], roles: [], roleDefinitions: [] },
};
const masked = { object: "reviewer", field: "instructions", kind: "token", line: 3, summary: "ghp_****...****" };
const path = { object: "reviewer", field: "overrides", line: 4, kind: "path", summary: "/home/reviewer/notes" };

async function waitForScan(control: FakeControl, dialog: Element) {
  await act(async () => { await control.until(() => control.requests.filter(req => req.method === "orgRegistry.previewPublish").length > 0); });
  const deadline = Date.now() + 5000;
  while (dialog.textContent?.includes("Scanning preview")) {
    assert.ok(Date.now() < deadline, "Timed out waiting for preview");
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
  }
}

async function share(t: TestContext, control: FakeControl, registries = [registry]) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value: team } } });
  for (const value of registries) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value } } });
  }
  const view = await mountTemplates(t, control);
  const details = await openTemplateDetails(view, "team", team.config.name);
  await click(button(details, "Share to organization"));
  if (registries.length) await waitForScan(control, view.querySelector("dialog")!);
  return view;
}

test("previews the local Team selected in the Organization collection", async t => {
  const control = new FakeControl();
  control.handle("orgRegistry.previewPublish", () => preview);
  for (const value of [team, { ...team, id: "team:design", config: { ...team.config, name: "Design" } }]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value } } });
  }
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "orgRegistry", value: registry } } });
  const view = await mountTemplates(t, control);
  await click(button(view, "Organization"));
  const select = view.querySelector<HTMLSelectElement>('select[aria-label="Local Team to share"]')!;
  const selected = [...select.options].find(option => option.value !== select.value)!;
  await fill(select, selected.value);
  await click(button(view, "Share to organization"));
  await waitForScan(control, view.querySelector("dialog")!);
  assert.equal(control.requests.find(request => request.method === "orgRegistry.previewPublish")?.params.input.teamId, selected.value);
});

test("credentials block publishing even with remaining paths allowed, and only masked findings are visible", async t => {
  const control = new FakeControl();
  const sentinel = "fixture-private-value";
  control.handle("orgRegistry.previewPublish", () => ({ ...preview,
    credentialFindings: [masked], absolutePathFindings: [path], droppedLocalSkills: ["local-notes"],
    portable: { ...preview.portable, roleDefinitions: [{ slug: "reviewer", name: "Reviewer", writesCode: false, instructions: sentinel }] },
  }));
  const view = await share(t, control);
  const dialog = view.querySelector<HTMLElement>('[role="dialog"]')!;
  assert.ok(dialog.querySelector('[role="alert"]')?.textContent?.includes(masked.summary));
  assert.ok(dialog.textContent?.includes("local-notes"));
  assert.match(dialog.textContent!, /Local IDs, CLI flags and Plugin credentials/);
  assert.ok(!dialog.innerHTML.includes(sentinel));
  const allow = [...dialog.querySelectorAll("label")].find(item => item.textContent === "Allow remaining paths")!;
  await click(allow.querySelector("input")!);
  assert.equal(button(dialog, "Publish via Pull Request").disabled, true);
  await click(button(dialog, "Publish via Pull Request"));
  assert.ok(!control.requests.some(request => request.method === "orgRegistry.publishTeam"));
});

function field(dialog: Element, label: string) {
  const node = [...dialog.querySelectorAll("label")].find(item => item.firstChild?.textContent?.trim() === label)
    ?.querySelector<HTMLInputElement>("input, select, textarea");
  assert.ok(node, label);
  return node;
}

test("re-scans the selected repository and path replacements before publishing a single pull request", async t => {
  const control = new FakeControl();
  const prUrl = "https://example.org/engineering/teams/pull/3";
  control.handle("orgRegistry.previewPublish", input => ({ ...preview,
    files: [...preview.files, { path: "roles/reviewer.md", status: "modified" }, { path: "roles/writer.md", status: "unchanged" }],
    absolutePathFindings: input.pathReplacements[path.summary] === "docs/notes" ? [] : [path],
  }));
  control.handle("orgRegistry.publishTeam", () => ({ branch: "share-review", commit: "abc123", prUrl }));
  const otherRegistry = { ...registry, id: "registry:docs", config: { ...registry.config, name: "Documentation" } };
  const view = await share(t, control, [registry, otherRegistry]);
  const dialog = view.querySelector("dialog")!;
  await fill(field(dialog, "Organization repository"), otherRegistry.id);
  await fill(field(dialog, "Team slug"), "review");
  await fill(field(dialog, "Description"), "Review changes");
  await fill(field(dialog, "PR title"), "Share the review team");
  await waitForScan(control, dialog);
  for (const status of ["New", "Modified", "Unchanged"]) assert.ok(dialog.textContent?.includes(status));
  assert.ok(dialog.textContent?.includes("reviewer · overrides · line 4"));
  await click(dialog.querySelector<HTMLInputElement>(`input[aria-label="Replace ${path.summary}"]`)!);
  await fill(dialog.querySelector(`input[aria-label="Replacement for ${path.summary}"]`)!, "docs/notes");
  assert.equal(button(dialog, "Publish via Pull Request").disabled, true);
  await click(button(dialog, "Re-scan preview"));
  await waitForScan(control, dialog);
  const release = control.hold("orgRegistry.publishTeam");
  const publish = button(dialog, "Publish via Pull Request");
  assert.equal(publish.disabled, false);
  await act(async () => { publish.click(); publish.click(); });
  assert.equal(publish.disabled, true);
  await act(async () => { page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  assert.ok(dialog.open);
  const requests = control.requests.filter(request => request.method === "orgRegistry.publishTeam");
  assert.deepEqual(requests.map(req => req.params.input), [{
    registryId: otherRegistry.id, teamId: team.id, teamSlug: "review", description: "Review changes", prTitle: "Share the review team",
    pathReplacements: { [path.summary]: "docs/notes" }, allowRemainingPaths: false,
  }]);
  await act(async () => release());
  assert.equal(dialog.querySelector("a")?.getAttribute("href"), prUrl);
  assert.equal(dialog.querySelector("a")?.textContent, prUrl);
});

test("allows reviewed remaining paths and shows the pushed branch when no hosting CLI can open the request", async t => {
  const control = new FakeControl();
  control.handle("orgRegistry.previewPublish", () => ({ ...preview, absolutePathFindings: [path], hostingToolStatus: "missing" }));
  const fallbackHint = "Create a merge request from share-review to main.";
  control.handle("orgRegistry.publishTeam", () => ({ branch: "share-review", commit: "abc123", prUrl: null, fallbackHint }));
  const view = await share(t, control);
  const dialog = view.querySelector("dialog")!;
  const publish = button(dialog, "Publish via Pull Request");
  assert.equal(publish.disabled, true);
  await click([...dialog.querySelectorAll("label")].find(item => item.textContent === "Allow remaining paths")!.querySelector("input")!);
  const replace = dialog.querySelector<HTMLInputElement>(`input[aria-label="Replace ${path.summary}"]`)!;
  await click(replace);
  assert.equal(publish.disabled, true);
  await click(replace);
  assert.equal(publish.disabled, false);
  await click(publish);
  const request = control.requests.find(item => item.method === "orgRegistry.publishTeam");
  assert.equal(request?.params.input.allowRemainingPaths, true);
  assert.ok(dialog.textContent?.includes("Branch pushed"));
  assert.equal(dialog.querySelector("code")?.textContent, "share-review");
  assert.ok(dialog.textContent?.includes(fallbackHint));
  await act(async () => { page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  assert.equal(view.querySelector("dialog"), null);
});

test("invalidates a previous preview immediately and surfaces rule and publish-time blocks inline", async t => {
  const control = new FakeControl();
  control.handle("orgRegistry.previewPublish", input => {
    if (input.description === "Invalid overrides") throw new FakeRpcError("Unvalidated detail", 1001, { rule: "rule text" });
    return preview;
  });
  control.handle("orgRegistry.publishTeam", () => {
    throw new FakeRpcError("private raw error", 1007, { credentials: [masked], absolutePaths: [path], reasons: ["blocked"] });
  });
  const view = await share(t, control);
  const dialog = view.querySelector("dialog")!;
  const publish = button(dialog, "Publish via Pull Request");
  assert.equal(publish.disabled, false);
  await fill(field(dialog, "Description"), "Invalid overrides");
  assert.equal(publish.disabled, true);
  await waitForScan(control, dialog);
  assert.match(dialog.querySelector('[role="alert"]')!.textContent!, /1001/);
  assert.match(dialog.querySelector('[role="alert"]')!.textContent!, /rule text/);
  assert.ok(!dialog.textContent?.includes("Unvalidated detail"));
  await fill(field(dialog, "Description"), "Ready");
  await waitForScan(control, dialog);
  await click(publish);
  assert.match(dialog.textContent!, /1007/);
  assert.ok(dialog.textContent?.includes(masked.summary));
  assert.ok(!dialog.textContent?.includes("private raw error"));
  await click([...dialog.querySelectorAll("label")].find(item => item.textContent === "Allow remaining paths")!.querySelector("input")!);
  assert.equal(publish.disabled, true);
});

test("shows the blocked rule for publish and each structured reason when there are no findings", async t => {
  const control = new FakeControl();
  const rule = "Keep approvals for release changes.";
  const reasons = ["The reviewer CLI Profile was deleted.", "The proposed branch is invalid."];
  control.handle("orgRegistry.previewPublish", () => preview);
  control.handle("orgRegistry.publishTeam", () => { throw new FakeRpcError("raw publish failure", 1001, { rule }); });
  const view = await share(t, control);
  const dialog = view.querySelector("dialog")!;
  const publish = button(dialog, "Publish via Pull Request");
  await click(publish);
  assert.ok(dialog.querySelector('[role="alert"]')?.textContent?.includes(rule));
  assert.ok(!dialog.textContent?.includes("raw publish failure"));
  control.handle("orgRegistry.publishTeam", () => {
    throw new FakeRpcError("raw publish failure", 1007, { credentials: [], absolutePaths: [], reasons });
  });
  await click(button(dialog, "Re-scan preview"));
  await waitForScan(control, dialog);
  await click(publish);
  const alert = dialog.querySelector('[role="alert"]')!.textContent!;
  assert.match(alert, /1007/);
  for (const reason of reasons) assert.ok(alert.includes(reason));
  assert.ok(!dialog.textContent?.includes("raw publish failure"));
  assert.equal(publish.disabled, true);
});

test("points users to Organization when no repositories are connected", async t => {
  const control = new FakeControl();
  const view = await share(t, control, []);
  const dialog = view.querySelector("dialog")!;
  assert.match(dialog.textContent!, /Connect a repository in the Organization tab/);
  assert.equal(button(dialog, "Publish via Pull Request").disabled, true);
  assert.ok(!control.requests.some(req => req.method === "orgRegistry.previewPublish"));
});

test("requires an explicit repository choice if the original target is removed while the dialog is open", async t => {
  const control = new FakeControl();
  control.handle("orgRegistry.previewPublish", () => preview);
  const other = { ...registry, id: "registry:other", config: { ...registry.config, name: "Other" } };
  const view = await share(t, control, [registry, other]);
  const dialog = view.querySelector("dialog")!;
  await act(async () => { control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "orgRegistry", id: registry.id } } }); });
  assert.equal(field(dialog, "Organization repository").value, "");
  assert.ok(button(dialog, "Publish via Pull Request").disabled);
  await fill(field(dialog, "Organization repository"), other.id);
  await waitForScan(control, dialog);
  assert.equal(button(dialog, "Publish via Pull Request").disabled, false);
});

test("refreshes scans and path approval when publication inputs change while ignoring Pane activity", async t => {
  const control = new FakeControl();
  control.handle("orgRegistry.previewPublish", () => ({ ...preview, absolutePathFindings: [path] }));
  const view = await share(t, control);
  const dialog = view.querySelector("dialog")!;
  const publish = button(dialog, "Publish via Pull Request");
  const approve = () => click([...dialog.querySelectorAll("label")].find(item => item.textContent === "Allow remaining paths")!.querySelector("input")!);
  const changes: Entity[] = [
    { resource: "team", value: { ...team, config: { ...team.config, roles: [{ roleId: "role:reviewer", cliOrder: ["cli:review"],
      count: 1, overrides: "Review docs", skills: [{ packId: "pack:review", skill: "review" }] }] } } },
    { resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "Review changes" } } },
    { resource: "cliProfile", value: { id: "cli:review", config: { name: "Review", cli: "codex", flags: [], model: "review" } } },
    { resource: "skillPack", value: { id: "pack:review", config: { name: "Reviews", enabledSkills: ["review"], source: { kind: "git", url: "git@example.org:skills.git" } },
      skills: [], installations: [], teamIds: [] } },
    { resource: "orgRegistry", value: { ...registry, config: { ...registry.config, lockedCommit: "f".repeat(40) } } },
  ];
  for (const entity of changes) {
    await approve();
    assert.equal(publish.disabled, false);
    await act(async () => { control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } }); });
    assert.equal(publish.disabled, true, entity.resource);
    await waitForScan(control, dialog);
    assert.equal(publish.disabled, true, entity.resource);
  }
  await approve();
  await act(async () => { control.emit({ kind: "paneStateChanged", paneId: "pane:other", state: { kind: "known", activity: { kind: "idle" } } }); });
  assert.equal(publish.disabled, false);
});
