import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { Machine } from "../src/generated/contract";
import type { MachineApi } from "../src/machine-api";
import { MachineList } from "../src/machine-list";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { FakeControl, FakeRpcError } from "./fake-control";

const limit = { timeout: 10_000 };

const api: MachineApi = {
  localHc: async () => ({ supported: true, version: "0.1.22" }),
  localName: async () => "Studio",
  installLocalHc: async () => {},
  register: async () => ({ kind: "ready", id: "local" }),
  remove: async () => { throw Error("Desktop Machine must preserve local hc registration"); },
  login: () => ({ write() {}, close() {} }),
};

function desktop(setup: Machine["setup"], connection: Machine["connection"] = "connecting", clientId = "desk"): Machine {
  return {
    id: "machine:" + clientId,
    config: { name: "Studio", canSleep: true },
    address: { kind: "desktop", clientId },
    hcMachineId: setup.kind === "probing" ? null : "desk-core",
    hcVersion: null,
    hcVersionStatus: "unknown",
    setup,
    connection,
    cliHealth: [],
    toolHealth: [],
  };
}

async function setup(t: TestContext, machines = api) {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<MachineList client={client} api={machines} visible />));
  return { control, view: container };
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI:" + view.textContent);
  }
}

const buttons = (view: HTMLElement, text: string) =>
  [...view.querySelectorAll<HTMLButtonElement>("button")].filter(b => b.textContent === text);
const click = (view: HTMLElement, text: string) => act(async () => {
  const found = buttons(view, text);
  if (found.length !== 1) throw Error(`Found ${found.length} buttons labeled ${text}`);
  found[0].click();
});
const upsert = (control: FakeControl, value: Machine) =>
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value } } });

test("Connect this computer as a Machine, show progress and allow retries", limit, async t => {
  const { control, view } = await setup(t);
  await until(view, () => buttons(view, "Connect this desktop").length === 1);
  control.handle("machine.create", () => {
    const probing = desktop({ kind: "probing" });
    upsert(control, probing);
    return probing;
  });
  await click(view, "Connect this desktop");
  await until(view, () => control.requests.some(r => r.method === "machine.create"));
  const create = control.requests.find(r => r.method === "machine.create")!;
  assert.deepEqual(create.params.input, {
    address: { kind: "desktop", clientId: "desk" },
    config: { name: "Studio", canSleep: true },
  });
  const dialog = view.querySelector("dialog")!;
  assert.ok(dialog.open);
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.equal(dialog.getAttribute("aria-labelledby"), dialog.querySelector("h2")?.id);
  await until(view, () => dialog.textContent!.includes("Registering: control plane is connecting to this desktop's hc"));
  assert.equal(buttons(view, "Connect this desktop").length, 0);
  assert.equal(view.querySelector("[aria-label='Machines']")!.textContent!.includes("Studio"), true);

  upsert(control, desktop({ kind: "failed", message: "hc machine add: herdr-core is not installed here" }, "offline"));
  await until(view, () => dialog.querySelector("[role='alert']")?.textContent ===
    "Registration failed: hc machine add: herdr-core is not installed here");
  assert.equal(buttons(view, "Rescan").length, 0);
  assert.equal(buttons(view, "Copy command").length, 0);
  control.handle("machine.check", ({ id }) => {
    assert.equal(id, "machine:desk");
    const ready = desktop({ kind: "ready" }, "online");
    upsert(control, ready);
    return ready;
  });
  await click(view, "Retry check");
  await until(view, () => dialog.textContent!.includes("Connected as Machine"));
  assert.equal(buttons(view, "Retry check").length, 0);
});

test("Desktop removal calls only machine.delete and resends with confirmOauth after Claude confirmation", limit, async t => {
  const { control, view } = await setup(t);
  upsert(control, desktop({ kind: "ready" }, "online"));
  await until(view, () => buttons(view, "Manage").length === 1);
  let reason: unknown = "Will revoke Claude OAuth on Studio";
  control.handle("machine.delete", input => {
    if (!input.confirmOauth)
      throw new FakeRpcError("Machine authorization needs confirmation", 1003, { target: { resource: "machine", id: input.id }, reason });
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machine", id: input.id } } });
    return { warning: "Desktop unreachable; Skill copies remain", paths: ["~/.local/share/troupe/skills"] };
  });
  await click(view, "Manage");
  await click(view, "Remove Machine");
  const deletes = () => control.requests.filter(r => r.method === "machine.delete").map(r => r.params.input);
  assert.match(confirmationDialog().textContent!, /on this desktop/i);
  assert.deepEqual(deletes(), []);
  await answerConfirmation(true);
  assert.match(confirmationDialog().textContent!, /Will revoke Claude OAuth on Studio/);
  await answerConfirmation(false);
  assert.deepEqual(deletes(), [{ id: "machine:desk" }]);
  reason = { detail: "unrecognized format" };
  await click(view, "Remove Machine");
  await answerConfirmation(true);
  assert.match(confirmationDialog().textContent!, /Machine authorization needs confirmation/);
  await answerConfirmation(true);
  await until(view, () => buttons(view, "Connect this desktop").length === 1);
  assert.deepEqual(deletes(), [{ id: "machine:desk" }, { id: "machine:desk" }, { id: "machine:desk", confirmOauth: true }]);
  assert.equal(view.querySelector("dialog[open]"), null);
  assert.equal(view.querySelector("[aria-label='Machines'] [role='alert']")?.textContent,
    "Desktop unreachable; Skill copies remain. Remaining paths: ~/.local/share/troupe/skills");
});

test("Another desktop keeps the local connect option and removal identifies the other computer", limit, async t => {
  const { control, view } = await setup(t);
  upsert(control, desktop({ kind: "ready" }, "online", "other"));
  await until(view, () => buttons(view, "Manage").length === 1);
  assert.equal(buttons(view, "Connect this desktop").length, 1);
  await click(view, "Manage");
  await click(view, "Remove Machine");
  assert.match(confirmationDialog().textContent!, /on that desktop/);
  await answerConfirmation(false);
  assert.equal(control.requests.filter(r => r.method === "machine.delete").length, 0);
});

test("Show the local control plane address type and remove only its registration", limit, async t => {
  const { control, view } = await setup(t);
  const machine: Machine = {
    ...desktop({ kind: "ready" }, "online"),
    id: "machine:control",
    config: { name: "GPU1", canSleep: false },
    address: { kind: "control" },
    hcMachineId: "control-core",
  };
  upsert(control, machine);
  await until(view, () => buttons(view, "Manage").length === 1);
  assert.match(view.querySelector("article")!.textContent!, /Control server/);
  control.handle("machine.delete", () => ({ paths: [] }));
  await click(view, "Manage");
  await click(view, "Remove Machine");
  assert.match(confirmationDialog().textContent!, /Remove GPU1 from the control plane\?/);
  await answerConfirmation(true);
  assert.deepEqual(control.requests.filter(r => r.method === "machine.delete").map(r => r.params.input), [{ id: machine.id }]);
  assert.equal(view.querySelector("dialog[open]"), null);
});

test("confirming this Desktop Machine installs the matching local trp and rechecks its health", limit, async t => {
  const version = "0.1.1+001122334455.stable.feed1234feed1234";
  const installed: string[] = [];
  const { control, view } = await setup(t, { ...api, installLocalTrp: async expected => { installed.push(expected); } });
  const pending = desktop({ kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: version }] }, "online");
  control.handle("machine.create", () => { upsert(control, pending); return pending; });
  control.handle("machine.check", () => {
    const ready = desktop({ kind: "ready" }, "online");
    upsert(control, ready);
    return ready;
  });
  await click(view, "Connect this desktop");
  await until(view, () => buttons(view, "Confirm install").length === 1);
  assert.deepEqual(installed, []);
  await click(view, "Confirm install");
  await until(view, () => view.textContent!.includes("Connected as Machine"));
  assert.deepEqual(installed, [version]);
  assert.deepEqual(control.requests.filter(r => r.method === "machine.install"), []);
});
