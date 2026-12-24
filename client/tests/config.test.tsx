import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { ControlClient } from "../src/control-client";
import { ConfigEditor, ProjectInputs } from "../src/config-editor";
import { emptySnapshot } from "../src/domain-state";
import { FakeControl } from "./fake-control";

test("the Team editor identifies a missing Role while retaining its stable ID", async t => {
  const control = new FakeControl();
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "team", value: { id: "team:a", projectId: "project:a", config: { name: "Delivery", roles: [
      { roleId: "role:removed", count: 1, cliOrder: ["cli-profile:a"], skills: [], overrides: "" },
    ] } },
  } } });
  const client = new ControlClient(control.open, "editor");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const view = renderToStaticMarkup(<ConfigEditor client={client} snapshot={client.store.getState().snapshot} />);
  assert.match(view, /Delivery/);
  assert.match(view, /Deleted \(role:removed\)/);
});

test("ConfigEditor requires a Project and limits the default Team to that Project", () => {
  const client = new ControlClient(new FakeControl().open, "editor");
  const snapshot = emptySnapshot();
  snapshot.teams = ["project:a", "project:b", null].map((projectId, index) => ({
    id: "team:" + index, projectId, config: { name: "Delivery " + index, roles: [] },
  }));
  const teams = renderToStaticMarkup(<ConfigEditor client={client} snapshot={snapshot} initialTarget={{ kind: "team", id: "" }} />);
  assert.match(teams, /name="projectId"[^>]*required/);
  assert.doesNotMatch(teams, /Delivery 2|Global/);
  const manager = renderToStaticMarkup(<ConfigEditor client={client} snapshot={snapshot} initialTarget={{ kind: "manager", projectId: "project:a" }} />);
  assert.match(manager, /Delivery 0/);
  assert.doesNotMatch(manager, /Delivery [12]/);
});

test("Tracker URL guidance is available in Project settings and prefixed import forms", () => {
  for (const prefix of ["", "import-"]) {
    const html = renderToStaticMarkup(<ProjectInputs machines={[]} prefix={prefix} />);
    assert.match(html, new RegExp('name="' + prefix + 'trackerUrl"'));
    assert.ok(html.includes('placeholder="https://linear.app/workspace or https://github.com/org/repo/issues"'));
    assert.match(html, /automatically link.*ticket.*work item ID/i);
  }
});

test("ConfigEditor Order options append launch flags on custom-named profiles and keep plain profiles distinct", async t => {
  const control = new FakeControl();
  const base = { machineId: "machine:gpu", cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max" };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "cli-profile:default", config: { ...base, name: "gpu-box-01 · gpt-6.3-astra · max", flags: [] } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "cli-profile:work", config: { ...base, name: "Work · max", flags: ["-p", "custom"] } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "cli-profile:custom", config: { ...base, name: "custom · max", flags: ["-p", "custom"] } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "team", value: { id: "team:a", projectId: "project:a", config: { name: "Delivery", roles: [
      { roleId: "role:rd", count: 1, cliOrder: ["cli-profile:default", "cli-profile:work"], skills: [], overrides: "" },
    ] } },
  } } });
  const client = new ControlClient(control.open, "editor");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().snapshot.cliProfiles.length === 3);
  const view = renderToStaticMarkup(<ConfigEditor client={client} snapshot={client.store.getState().snapshot} />);
  assert.ok(view.includes("gpu-box-01 · gpt-6.3-astra · max</option>"));
  assert.ok(view.includes("Work · max · -p custom</option>"));
  assert.ok(view.includes("custom · max · -p custom</option>"));
});
