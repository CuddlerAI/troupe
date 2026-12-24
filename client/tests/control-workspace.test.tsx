import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlWorkspace, type DesktopBridge } from "../src/control-workspace";
import type { ControlState } from "../src/control-profiles";
import { controlStorage } from "../src/control-storage";
import { editMessage } from "../src/conversation-drafts";
import { creationScenario } from "./board-creation";
import { FakeControl } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { openWorkspace, press } from "./workspace-dom";

function desktopBridge(open: DesktopBridge["open"], control: Pick<DesktopBridge["control"], "getState" | "selectProfile">): DesktopBridge {
  return {
    open,
    control: {
      ...control, listLocalSshHosts: async () => [],
      listTailscalePeers: async () => ({ status: "notInstalled" }),
      deleteProfile: async () => { throw Error("Unexpected delete"); },
      saveProfile: async () => { throw Error("Unexpected save"); },
      interactiveLogin: () => { throw Error("Unexpected login"); },
    },
    readPreparation: async () => "", readManagerTerminal: async () => "",
    machines: { localHc: async () => ({ supported: false }), localName: async () => "Desktop",
      installLocalHc: async () => {}, register: async () => ({ kind: "ready", id: "desktop" }),
      remove: async () => {}, login: () => ({ write() {}, close() {} }) },
    files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
    panes: { attach: () => { throw Error("Unexpected attachment"); } },
  };
}

const checklistKey = "troupe.setupChecklistDismissed";

async function mountControl(t: TestContext, bridge: DesktopBridge, profiles: ControlState) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => { act(() => root.unmount()); host.remove(); });
  await act(async () => root.render(<ControlWorkspace clientId="desktop" bridge={bridge} profiles={profiles} />));
  return host;
}

test("Setup guide stays out of the app sidebar while connecting and at 2/2 but opens from Settings", async t => {
  page.localStorage.clear();
  const { control } = sessionScenario(creationScenario());
  const release = control.hold("control.info");
  const state: ControlState = { profiles: [], activeProfileId: null, override: null, target: null, scope: "ready" };
  const bridge = desktopBridge(control.open, { getState: async () => state, selectProfile: async () => state });
  const host = await mountControl(t, bridge, state);
  assert.match(host.querySelector(".connection-state")?.textContent ?? "", /Reconnecting/);
  assert.equal(host.querySelectorAll(".checklist-entry").length, 0);
  await act(async () => { release(); await control.until(() => !!host.querySelector('[aria-label="App sidebar"]')); });
  assert.equal(host.querySelectorAll(".checklist-entry").length, 0);
  assert.equal(controlStorage(window.localStorage, state.scope).getItem(checklistKey), null);
  await press(host, /Settings/);
  const settings = host.querySelector('[aria-label="Settings navigation"]')!;
  const settingsFoot = settings.querySelector(".sidebar-foot")!;
  assert.equal(settingsFoot.querySelectorAll("button").length, 1);
  assert.doesNotMatch(settingsFoot.textContent ?? "", /Setup guide/);
  await press(settings, /Control Plane/);
  const systemPage = host.querySelector('[aria-label="Settings: Control Plane & Updates"]')!;
  assert.ok(systemPage);
  assert.match(systemPage.textContent ?? "", /2 \/ 2 completed/);
  assert.ok(systemPage.querySelector(".checklist-ring"));
  await press(systemPage, /Open Setup Guide/);
  assert.ok(host.querySelector("dialog.ob-dialog[open]"));
});

test("Setup guide Hide at 0/2 survives a control plane remount and leaves the empty workspace action available", async t => {
  page.localStorage.clear();
  const profiles = [{ id: "office", host: "office", name: "Office" }, { id: "home", host: "home", name: "Home" }];
  const state = (id: string): ControlState => ({ profiles, override: null, target: profiles.find(p => p.id === id)!,
    activeProfileId: id, scope: id });
  const control = new FakeControl();
  const bridge = desktopBridge(control.open, { getState: async () => state("office"), selectProfile: async id => state(id) });
  const host = await mountControl(t, bridge, state("office"));
  const closeGuide = async () => {
    await act(() => control.until(() => !!host.querySelector("dialog.ob-dialog[open]")));
    await press(host, "Set up later");
  };
  await closeGuide();
  assert.equal(host.querySelector(".checklist-count")?.textContent, "0/2");
  await press(host, "Hide");
  assert.equal(host.querySelectorAll(".checklist-entry").length, 0);
  assert.equal(controlStorage(window.localStorage, "office").getItem(checklistKey), "1");
  assert.equal(controlStorage(window.localStorage, "home").getItem(checklistKey), null);
  await press(host, "Open Setup guide");
  await closeGuide();
  await press(host, "Control plane connection");
  await press(document.body, "Switch to Home");
  await closeGuide();
  assert.equal(host.querySelector(".checklist-count")?.textContent, "0/2");
  await press(host, "Control plane connection");
  await press(document.body, "Switch to Office");
  await closeGuide();
  assert.equal(host.querySelectorAll(".checklist-entry").length, 0);
});

test("Setup guide Hide still works in memory when the control plane storage rejects reads and writes", async t => {
  const attempts: string[] = [];
  const storage = {
    getItem(key: string) {
      if (key !== checklistKey) return null;
      attempts.push("read");
      throw new DOMException("Access denied", "SecurityError");
    },
    setItem(key: string, value: string) {
      if (key !== checklistKey) return;
      attempts.push(`write ${value}`);
      throw new DOMException("Full", "QuotaExceededError");
    },
  };
  const { view } = await openWorkspace(t, sessionScenario().control, undefined, undefined, { storage });
  assert.equal(view.querySelector(".checklist-count")?.textContent, "1/2");
  assert.deepEqual(attempts, ["read"]);
  await press(view, "Hide");
  assert.deepEqual(attempts, ["read", "write 1"]);
  assert.equal(view.querySelectorAll(".checklist-entry").length, 0);
});

for (const resource of ["project", "cliProfile"] as const) {
  test(`Setup guide returns after removing the last ${resource} unless manually hidden`, async t => {
    const { control } = sessionScenario(creationScenario());
    const storage = controlStorage(window.localStorage, resource);
    const { view, client } = await openWorkspace(t, control, undefined, undefined, { storage });
    const { projects, cliProfiles } = client.store.getState().snapshot;
    const entity = resource === "project" ? { resource, value: projects[0] } : { resource, value: cliProfiles[0] };
    const remove = () => act(async () => control.emit({ kind: "domainChanged", change: {
      operation: "delete", key: { resource, id: entity.value.id },
    } }));
    const restore = () => act(async () => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } }));
    assert.equal(view.querySelectorAll(".checklist-entry").length, 0);
    await remove();
    assert.equal(view.querySelector(".checklist-count")?.textContent, "1/2");
    await restore();
    assert.equal(view.querySelectorAll(".checklist-entry").length, 0);
    assert.equal(storage.getItem(checklistKey), null);
    await remove();
    await press(view, "Hide");
    assert.equal(storage.getItem(checklistKey), "1");
    await restore();
    await remove();
    assert.equal(view.querySelectorAll(".checklist-entry").length, 0);
  });
}

test("switching from the sidebar drops old tasks and history while the second control plane handshakes", async t => {
  page.localStorage.clear();
  const office = controlStorage(window.localStorage, "one");
  const home = controlStorage(window.localStorage, "two");
  const key = "troupe.conversationDraft.session:demo";
  const removed = "troupe.conversationDraft.session:removed";
  const quotedKey = "troupe.conversationDraftV2.session:demo";
  const quotedRemoved = "troupe.conversationDraftV2.session:removed";
  const quote = { author: "User", excerpt: "Home note", entryId: "entry:prior" };
  home.setItem(quotedKey, JSON.stringify({ text: "Home draft", quote }));
  home.setItem(quotedRemoved, JSON.stringify({ text: "", quote }));
  office.setItem(key, "Office draft");
  home.setItem(key, "Home draft");
  home.setItem(removed, "Keep until the snapshot arrives");
  const first = sessionScenario();
  first.update({ name: "First task", managerState: { kind: "known", activity: {
    kind: "blocked", reason: "question", message: "Office needs a decision", actions: [],
  } } });
  first.transcribe({ user: "First conversation" }, { kind: "manager", text: "Review the plan", options: [] });
  const second = sessionScenario();
  second.update({ name: "Second task", managerState: { kind: "known", activity: {
    kind: "blocked", reason: "permission", message: "Home needs permission", actions: [],
  } } });
  second.transcribe({ user: "Second conversation" });
  let peer = first.control;
  const release = second.control.hold("control.info");
  const profiles = [{ id: "one", host: "one", name: "Office" }, { id: "two", host: "two", name: "Home" }];
  const state = (i: number): ControlState => ({ profiles, override: null, target: profiles[i],
    activeProfileId: profiles[i].id, scope: profiles[i].id });
  const bridge = desktopBridge((data, ended) => peer.open(data, ended), {
    getState: async () => state(0),
    selectProfile: async id => { assert.equal(id, "two"); peer = second.control; return state(1); },
  });
  const root = createRoot(document.body.appendChild(document.createElement("div")));
  t.after(() => act(() => root.unmount()));
  const button = (label: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
  const waitFor = (text: string) => act(() => peer.until(() => document.body.textContent!.includes(text)));
  await act(async () => root.render(<ControlWorkspace clientId="desktop" bridge={bridge} profiles={state(0)} />));
  await waitFor("First conversation");
  const composer = () => document.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  assert.equal(composer().value, "Office draft");
  assert.ok(!document.querySelector('[aria-label="Since you were away"]'), "Catch-up region must not render");
  assert.ok(!document.querySelector(".catch-up"), "Catch-up bar must not render");
  assert.match(document.querySelector(".manager-status")?.textContent ?? "", /Office needs a decision/);
  assert.equal(document.querySelector("header.sidebar-head .pending-pill")?.textContent, "1 waiting");
  await act(async () => button("Control plane connection").click());
  act(() => editMessage("session:demo", "Office edits before switching"));
  await act(async () => button("Switch to Home").click());
  assert.doesNotMatch(document.body.textContent!, /First task|First conversation/);
  await second.control.until(() => second.control.requests.some(r => r.method === "control.info"));
  assert.equal(office.getItem(quotedKey), JSON.stringify({ text: "Office edits before switching" }));
  assert.equal(home.getItem(removed), "Keep until the snapshot arrives");
  assert.ok(home.getItem(quotedRemoved));
  first.transcribe({ user: "Old connection update" });
  await act(async () => { release(); await second.control.until(() => second.control.requests.some(r => r.method === "conversation.read")); });
  await waitFor("Second conversation");
  assert.equal(composer().value, "Home draft");
  assert.equal(home.getItem(removed), null);
  assert.equal(home.getItem(quotedRemoved), null);
  assert.ok(button("Remove quote"));
  assert.ok(!document.querySelector('[aria-label="Since you were away"]'), "Catch-up region must not render after switching control plane");
  assert.match(document.querySelector(".manager-status")?.textContent ?? "", /Home needs permission/);
  assert.doesNotMatch(document.body.textContent!, /Office needs a decision/);
  assert.equal(document.querySelector("header.sidebar-head .pending-pill")?.textContent, "1 waiting");
  assert.match(document.body.textContent!, /Second task/);
  assert.doesNotMatch(document.body.textContent!, /First task|First conversation|Old connection update/);
  assert.deepEqual(peer.requests.find(r => r.method === "events.resume")?.params.input, {});
  await act(async () => second.update({ phase: "archived" }));
  assert.equal(home.getItem(key), null);
  assert.equal(home.getItem(quotedKey), null);
  assert.equal(office.getItem(quotedKey), JSON.stringify({ text: "Office edits before switching" }));
  const next = await act(async () => second.update({ id: "session:new", phase: "draft" }));
  act(() => {
    editMessage(next.id, "Final edits before closing");
    window.dispatchEvent(new window.Event("pagehide"));
  });
  assert.equal(home.getItem("troupe.conversationDraftV2." + next.id), JSON.stringify({ text: "Final edits before closing" }));
});

test("legacy session and model preferences belong only to the first control plane and survive switching back", () => {
  page.localStorage.clear();
  page.localStorage.setItem("troupe.selectedSession", "session:original");
  page.localStorage.setItem("troupe.roleDefaultModels", '{"reviewer":"office"}');
  page.localStorage.setItem("troupe.machineRoutes", '{"machine":"office-core"}');
  const office = controlStorage(window.localStorage, "office");
  const home = controlStorage(window.localStorage, "home");
  for (const key of ["troupe.selectedSession", "troupe.roleDefaultModels", "troupe.machineRoutes"]) {
    assert.ok(office.getItem(key));
    assert.equal(home.getItem(key), null);
    assert.equal(page.localStorage.getItem(key), null);
  }
  home.setItem("troupe.selectedSession", "session:home");
  assert.equal(controlStorage(window.localStorage, "office").getItem("troupe.selectedSession"), "session:original");
});

for (const failure of ["getter", "operations"]) {
  test(`the workspace accepts draft edits when localStorage denies ${failure}`, async t => {
    const scenario = sessionScenario();
    scenario.update({ name: "Draft task" });
    const state: ControlState = { profiles: [], activeProfileId: null, override: null, target: null, scope: "locked" };
    const bridge = desktopBridge(scenario.control.open, { getState: async () => state, selectProfile: async () => state });
    const deny = () => { throw new DOMException("Access denied", "SecurityError"); };
    const inaccessible: Storage = { length: 1, key: () => "troupe.selectedSession", getItem: deny, setItem: deny, removeItem: deny, clear: deny };
    t.mock.getter(window, "localStorage", failure === "getter" ? deny : () => inaccessible);
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    t.after(() => { act(() => root.unmount()); host.remove(); });
    await act(async () => root.render(<ControlWorkspace clientId="desktop" bridge={bridge} profiles={state} />));
    const composer = () => host.querySelector<HTMLTextAreaElement>("[data-manager-input]");
    await act(() => scenario.control.until(() => !!composer()));
    act(() => editMessage("session:demo", "Unsaved text"));
    assert.equal(composer()?.value, "Unsaved text");
  });
}

test("a quota failure during migration leaves the original legacy preference available", () => {
  const entries = new Map([["troupe.selectedSession", "session:old"]]);
  const full: Storage = {
    get length() { return entries.size; },
    key: index => [...entries.keys()][index] ?? null,
    getItem: key => entries.get(key) ?? null,
    setItem: () => { throw new DOMException("Full", "QuotaExceededError"); },
    removeItem: key => { entries.delete(key); },
    clear: () => entries.clear(),
  };
  const storage = controlStorage(full, "full");
  assert.equal(entries.get("troupe.selectedSession"), "session:old");
  assert.equal(storage.getItem("troupe.selectedSession"), null);
});

test("a replying Session displays its acknowledged draft in the queue and restores automatic sends after draining", async t => {
  page.localStorage.clear();
  const task = sessionScenario();
  task.transcribe({ kind: "manager", text: "Check the branch", options: [] });
  task.update({ conversationState: { kind: "replying" } });
  const state: ControlState = { profiles: [], activeProfileId: null, override: null, target: null, scope: "queue" };
  const bridge = desktopBridge(task.control.open, { getState: async () => state, selectProfile: async () => state });
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => { act(() => root.unmount()); host.remove(); });
  task.control.handle("conversation.send", ({ text, mode, quote }) => {
    if (mode === "queue") task.update({ queuedMessages: [{ id: "next", createdAt: new Date(0).toISOString(), text, attachments: [], quote }] });
    return null;
  });
  await act(async () => root.render(<ControlWorkspace clientId="desktop" bridge={bridge} profiles={state} />));
  const input = () => host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await act(() => task.control.until(() => !!input()));
  await act(async () => editMessage("session:demo", "Run the checks"));
  const source = host.querySelector<HTMLElement>('[data-entry-author="Manager"]')!;
  t.mock.method(host.querySelector(".conversation-scroll")!, "getBoundingClientRect", () => new window.DOMRect(0, 0, 400, 300));
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => new window.DOMRect(20, 50, 120, 18));
  await act(async () => {
    const range = document.createRange();
    range.selectNodeContents(source.querySelector("[data-quote-text] p")!);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new window.Event("selectionchange"));
  });
  await act(async () => document.querySelector<HTMLButtonElement>(".selection-quote")!.click());
  assert.equal(document.activeElement, input());
  assert.equal(input().value, "Run the checks");
  assert.match(host.querySelector('[aria-label="Reply quote"]')!.textContent!, /Check the branch/);
  const quote = { author: "Manager", entryId: source.dataset.entryId, excerpt: "Check the branch" };
  await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Queue message"]')!.click());
  const cards = () => host.querySelector('[aria-label="Queued messages"]');
  assert.match(cards()!.textContent!, /Run the checks/);
  assert.equal(input().value, "");
  assert.equal(host.querySelector('[aria-label="Reply quote"]'), null);
  assert.match(cards()!.textContent!, /Check the branch/);
  await act(async () => task.update({ conversationState: { kind: "ready" }, queuePaused: true, queuedMessages: [] }));
  await act(async () => task.update({ queuePaused: false }));
  assert.equal(cards(), null);
  await act(async () => editMessage("session:demo", "Continue"));
  await act(async () => input().dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })));
  assert.deepEqual(task.control.requests.filter(r => r.method === "conversation.send").map(r => r.params.input), [
    { sessionId: "session:demo", mode: "queue", text: "Run the checks", quote },
    { sessionId: "session:demo", mode: "auto", text: "Continue" },
  ]);
});
