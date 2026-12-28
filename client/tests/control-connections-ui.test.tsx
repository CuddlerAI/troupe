import { page } from "./dom";
import { localApi, uninstalled } from "./local-control-fixture";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { ConnectionStatus, ControlConnectionsContext, type ControlConnections } from "../src/connection-status";
import type { ControlApi, ControlState, TailscaleDiscovery } from "../src/control-profiles";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { button, click, fill } from "./dom";
import { useToastStack } from "../src/toast-stack";

const office = { id: "work", name: "Office", host: "work.example" };
const home = { id: "home", name: "Home", host: "home.example" };
const initial: ControlState = { scope: "office", profiles: [office, home], activeProfileId: office.id, target: office, override: null };

async function mount(t: TestContext, connected = false, changes: Partial<ControlConnections> = {}, methods: Partial<ControlApi> = {}) {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const api: ControlApi = {
    ...localApi,
    getState: async () => initial,
    listLocalSshHosts: async () => [{ host: "lab", hostname: "lab.example", user: "dev", port: 2200 }],
    listTailscalePeers: async () => ({ status: "notInstalled" }),
    saveProfile: async input => ({ ...initial, target: input }),
    selectProfile: async () => ({ ...initial, target: home, activeProfileId: home.id }),
    deleteProfile: async () => ({ ...initial, profiles: [office] }),
    interactiveLogin: () => { throw Error("Unexpected login"); },
    ...methods,
  };
  function App({ settings }: { settings: Partial<ControlConnections> }) {
    const { notify, toastStack } = useToastStack();
    const [state, setState] = useState(initial);
    const value: ControlConnections = { state, api, controlHostName: "work-node", onChanged: setState, onEditing() {}, onRetry() {}, ...settings };
    return <ControlConnectionsContext.Provider value={value}>
      <ConnectionStatus status={connected ? "connected" : "offline"} detail="" onNotify={notify} />
      {toastStack}
    </ControlConnectionsContext.Provider>;
  }
  const render = (settings: Partial<ControlConnections>) => act(async () => root.render(<App settings={{ ...changes, ...settings }} />));
  await render({});
  return Object.assign(view, { renderConnection: render });
}

test("saved connections can be selected, edited and removed", async t => {
  const deleted: string[] = [];
  const view = await mount(t, false, {}, { deleteProfile: async id => {
    deleted.push(id);
    return { ...initial, profiles: [office] };
  } });
  await click(view.querySelector<HTMLButtonElement>('[aria-label="Connect to Home"]')!);
  assert.match(view.querySelector(".connection-state")!.textContent!, /home.example/);
  await click(view.querySelector<HTMLButtonElement>('[aria-label="Edit Home"]')!);
  assert.equal(view.querySelector<HTMLInputElement>('[name="name"]')!.value, "Home");
  await click(button(view, "Saved"));
  const remove = view.querySelector<HTMLButtonElement>('[aria-label="Delete Home"]')!;
  await click(remove);
  assert.match(confirmationDialog().textContent!, /Home.*home.example/);
  await answerConfirmation(false);
  assert.deepEqual(deleted, []);
  await click(remove);
  await answerConfirmation(true);
  assert.deepEqual(deleted, [home.id]);
  assert.equal(view.querySelector('[aria-label="Edit Home"]'), null);
});

test("SSH config aliases and manual entries save the chosen SSH target", async t => {
  const saved: unknown[] = [];
  const editing: boolean[] = [];
  const view = await mount(t, false, { onEditing: active => editing.push(active) }, {
    saveProfile: async input => { saved.push(input); return { ...initial, target: input }; },
  });
  await click(button(view, "SSH config"));
  assert.match(view.textContent!, /dev@lab.example · port 2200/);
  await click(view.querySelector<HTMLButtonElement>('[aria-label="Connect to lab"]')!);
  await click(button(view, "Manual"));
  const entries = { name: "Remote", host: "control.example", user: "me", port: "2222", proxyJump: "hop" };
  for (const [key, val] of Object.entries(entries)) await fill(view.querySelector(`[name="${key}"]`)!, val);
  await click(button(view, "Save and connect"));
  assert.deepEqual(saved, [{ name: "lab", host: "lab", user: "dev", port: 2200 },
    { ...entries, port: 2222 }]);
  assert.ok(editing.includes(true));
});

const tailnet: TailscaleDiscovery = {
  status: "ready", tailnet: "team.example", magicDnsEnabled: true, peers: [
    { id: "desk", name: "Desk", host: "desk.ts.net", dnsName: "desk.ts.net", ip: "100.64.0.1",
      os: "macOS", online: true, isSelf: true, sshEnabled: false },
    { id: "lab", name: "Lab", host: "fd7a::2", ip: "fd7a::2", os: "linux", online: false, isSelf: false, sshEnabled: true },
  ],
};

test("Saved suggests Tailscale when there are no saved connections", async t => {
  const view = await mount(t, false, { state: { ...initial, profiles: [], activeProfileId: null } });
  assert.match(view.textContent!, /Choose your first control plane/);
  assert.ok(button(view, "Set up & connect"));
  assert.match(view.querySelector('[role="tabpanel"]')!.textContent!, /No saved remote connections.*Tailscale device/);
});

test("Tailscale discovery runs on demand and Refresh shows guidance for each state", async t => {
  const steps: [TailscaleDiscovery, RegExp][] = [
    [{ status: "notInstalled" }, /Install Tailscale/],
    [{ status: "stopped" }, /Start Tailscale/],
    [{ status: "needsLogin" }, /Sign in to Tailscale/],
    [{ status: "unavailable", message: "Check the Tailscale CLI." }, /Check the Tailscale CLI/],
    [{ ...tailnet, peers: [] }, /No devices found/],
  ];
  let calls = 0;
  const view = await mount(t, false, {}, { listTailscalePeers: async () => {
    const step = steps[calls++];
    if (!step) throw Error("Private IPC error");
    return step[0];
  } });
  assert.equal(calls, 0);
  for (const [i, [, hint]] of steps.entries()) {
    await click(button(view, i ? "Refresh" : "Tailscale"));
    assert.equal(calls, i + 1);
    assert.match(view.textContent!, hint);
  }
  await click(button(view, "Refresh"));
  assert.match(view.textContent!, /Could not read Tailscale status/);
  assert.doesNotMatch(view.textContent!, /Private IPC error/);
});

test("Tailscale disables Refresh while loading and ignores stale replies after reopening the tab", async t => {
  const requests: ((result: TailscaleDiscovery) => void)[] = [];
  const view = await mount(t, false, {}, { listTailscalePeers: () => new Promise(resolve => requests.push(resolve)) });
  await click(button(view, "Tailscale"));
  assert.match(view.textContent!, /Looking for Tailscale devices/);
  assert.equal(button(view, "Refresh").disabled, true, "Disable Refresh until device discovery finishes");
  await click(button(view, "Saved"));
  await click(button(view, "Tailscale"));
  await act(async () => requests[1]({ status: "stopped" }));
  assert.equal(button(view, "Refresh").disabled, false);
  await click(button(view, "Refresh"));
  assert.equal(button(view, "Refresh").disabled, true);
  await act(async () => requests[2](tailnet));
  await act(async () => requests[0]({ status: "needsLogin" }));
  assert.ok(button(view, "Connect to Desk"));
  assert.equal(button(view, "Refresh").disabled, false);
  assert.doesNotMatch(view.textContent!, /Start Tailscale|Sign in to Tailscale/);
});

test("without MagicDNS a remote Linux device shows only its SSH IP and no unrelated guidance", async t => {
  const host = "100.64.0.2";
  const peer = { ...tailnet.peers[1], host, ip: host, dnsName: "lab.ts.net" };
  const view = await mount(t, false, {}, {
    listTailscalePeers: async () => ({ ...tailnet, magicDnsEnabled: false, peers: [peer] }),
  });
  await click(button(view, "Tailscale"));
  const panel = view.querySelector('[role="tabpanel"]')!;
  assert.equal(panel.querySelector("small")!.textContent, host, "Show the connection IP and omit the inactive DNS name when MagicDNS is off");
  assert.doesNotMatch(panel.textContent!, /lab\.ts\.net|macOS|Remote Login|public key|pairing code/i);
});

test("Tailscale shows Mac and pairing guidance independently and never repeats the fallback IP", async t => {
  const peer = tailnet.peers[1];
  let device = { ...peer, os: "DaRwIn" };
  const view = await mount(t, false, {}, { listTailscalePeers: async () => ({ ...tailnet, peers: [device] }) });
  await click(button(view, "Tailscale"));
  const panel = view.querySelector('[role="tabpanel"]')!;
  assert.equal(panel.querySelector("small")!.textContent, peer.host);
  assert.match(panel.textContent!, /Remote Login.*public key/);
  assert.doesNotMatch(panel.textContent!, /pairing code/i);
  device = { ...peer, os: "linux", isSelf: true };
  await click(button(view, "Refresh"));
  assert.doesNotMatch(panel.textContent!, /macOS|Remote Login|public key/i);
  assert.match(panel.textContent!, /pairing code/);
});

test("Tailscale shows peer details and saves just the selected SSH destination", async t => {
  let saved: unknown;
  const view = await mount(t, false, {}, {
    listTailscalePeers: async () => tailnet,
    saveProfile: async input => { saved = input; return initial; },
  });
  await click(button(view, "Tailscale"));
  assert.match(view.textContent!, /team\.example.*Remote Login.*public key.*pairing code/);
  assert.match(view.textContent!, /Desk.*This machine.*Online.*macOS.*desk\.ts\.net · 100\.64\.0\.1/);
  const self = [...view.querySelectorAll(".badge")].find(badge => badge.textContent === "This machine");
  assert.ok(self?.classList.contains("badge-cyan"), "Use badge-cyan for machine identity and reserve badge-blue for progress");
  assert.match(view.textContent!, /Lab.*Offline.*linux.*Tailscale SSH.*fd7a::2/);
  await click(button(view, "Connect to Desk"));
  assert.deepEqual(saved, { name: "Desk", host: "desk.ts.net" });
  assert.equal(button(view, "Saved").getAttribute("aria-selected"), "true");
});

test("Manage connections can edit a Tailscale device in Manual before connecting", async t => {
  let saved: unknown;
  const view = await mount(t, true, {}, {
    listTailscalePeers: async () => tailnet,
    saveProfile: async input => { saved = input; return initial; },
  });
  await click(view.querySelector("button")!);
  await click(button(document.body, "Manage connections..."));
  const dialog = document.querySelector<HTMLElement>('[aria-label="Manage connections"]')!;
  await click(button(dialog, "Tailscale"));
  await click(button(dialog, "Edit Lab"));
  assert.equal(saved, undefined);
  assert.equal(button(dialog, "Manual").getAttribute("aria-selected"), "true");
  assert.equal(dialog.querySelector<HTMLInputElement>('[name="name"]')!.value, "Lab");
  assert.equal(dialog.querySelector<HTMLInputElement>('[name="host"]')!.value, "fd7a::2");
  for (const [field, value] of Object.entries({ user: "dev", port: "2222", proxyJump: "relay" }))
    await fill(dialog.querySelector(`[name="${field}"]`)!, value);
  await click(button(dialog, "Save and connect"));
  assert.deepEqual(saved, { name: "Lab", host: "fd7a::2", user: "dev", port: 2222, proxyJump: "relay" });
  assert.equal(dialog.isConnected, false);
});

test("Tailscale SSH checks offer interactive verification for the current target", async t => {
  const view = await mount(t, false, { diagnostic: "tailscaleAuthCheck" });
  assert.equal(button(view, "Sign in interactively").disabled, false);
  assert.match(view.querySelector<HTMLInputElement>('[aria-label="Verification command"]')!.value, /BatchMode=no.*work.example/);
});

test("pairing preview requires a valid code and confirmation before connecting", async t => {
  const saved: unknown[] = [];
  const view = await mount(t, false, {}, { saveProfile: async input => { saved.push(input); return initial; } });
  await click(button(view, "Pairing code"));
  const field = view.querySelector("textarea")!;
  const code = (payload: Record<string, unknown>) => "troupe-pair:v1:" + Buffer.from(JSON.stringify(payload)).toString("base64url");
  await fill(field, code({ v: 1, host: "control.example", token: "discard" }));
  assert.ok(view.querySelector('[role="alert"]'));
  assert.ok(button(view, "Save and connect").disabled);
  await fill(field, code({ v: 1, name: "Lab", host: "control.example", user: "me", port: 2222, proxyJump: "jump" }));
  assert.match(view.textContent!, /me@control.example · port 2222/);
  assert.match(view.textContent!, /Jump host: jump/);
  assert.deepEqual(saved, []);
  await click(button(view, "Save and connect"));
  assert.deepEqual(saved, [{ name: "Lab", host: "control.example", user: "me", port: 2222, proxyJump: "jump" }]);
});

test("inline SSH verification opens a terminal and retries only after successful login", async t => {
  t.mock.method(Terminal.prototype, "open", () => {});
  t.mock.method(Terminal.prototype, "focus", () => {});
  let finish: ((ok: boolean) => void) | undefined;
  let attempts = 0, closed = 0;
  const client = new ControlClient(() => { attempts++; throw Error("Offline"); }, "desktop");
  t.after(() => client.stop());
  const view = await mount(t, false, {
    diagnostic: "hostKeyUnknown",
    onRetry() { client.retryNow(); },
    onEditing(editing) { client.setEditing(editing); },
  }, {
    interactiveLogin(input, _, onEnd) {
      assert.deepEqual(input, office);
      finish = onEnd;
      return { write() {}, close() { closed++; } };
    },
  });
  assert.match(view.querySelector<HTMLInputElement>('[aria-label="Verification command"]')!.value, /-- work.example trp --version$/);
  await click(button(view, "Sign in interactively"));
  assert.ok(view.querySelector('[aria-label="SSH login terminal"]'));
  assert.equal(attempts, 0);
  await act(async () => finish!(true));
  assert.equal(attempts, 1, "Successful SSH sign-in must open exactly one control plane connection");
  assert.equal(closed, 1);
  assert.equal(view.querySelector('[aria-label="SSH login terminal"]'), null);
});

for (const [tab, outcome] of [["Manual", "cancel"], ["Pairing code", "failure"]] as const) {
  test(`an unfinished ${tab} draft keeps retries paused after SSH sign-in ${outcome}`, async t => {
    t.mock.method(Terminal.prototype, "open", () => {});
    t.mock.method(Terminal.prototype, "focus", () => {});
    let paused = false;
    let finish!: (ok: boolean) => void;
    const view = await mount(t, false, { diagnostic: "authFailed", onEditing(value) { paused = value; } }, {
      interactiveLogin(_target, _data, onEnd) { finish = onEnd; return { write() {}, close() {} }; },
    });
    await click(button(view, tab));
    const field = tab === "Manual" ? view.querySelector<HTMLInputElement>('[name="name"]')! : view.querySelector("textarea")!;
    await fill(field, "unfinished");
    assert.equal(paused, true);
    await click(button(view, "Sign in interactively"));
    if (outcome === "cancel") await click(button(view, "Cancel sign-in"));
    else await act(async () => finish(false));
    assert.equal(field.value, "unfinished");
    assert.equal(paused, true, "Closing SSH sign-in must keep retries paused while the connection form is being edited");
    await click(button(view, "Saved"));
    assert.equal(paused, false);
  });
}

test("a diagnostic change closes SSH sign-in and re-enables retry and editing", async t => {
  t.mock.method(Terminal.prototype, "open", () => {});
  t.mock.method(Terminal.prototype, "focus", () => {});
  let closed = 0, retries = 0;
  let finish!: (ok: boolean) => void;
  const view = await mount(t, false, { diagnostic: "authFailed", onRetry() { retries++; } }, {
    interactiveLogin(_target, _data, onEnd) { finish = onEnd; return { write() {}, close() { closed++; } }; },
  });
  await click(button(view, "Sign in interactively"));
  await view.renderConnection({ diagnostic: "hostKeyChanged" });
  assert.equal(closed, 1);
  assert.equal(button(view, "Retry now").disabled, false, "Retry must be enabled when SSH sign-in is unavailable");
  assert.equal(view.querySelector("fieldset")!.disabled, false, "The form must be enabled when SSH sign-in is unavailable");
  await act(async () => finish(true));
  assert.equal(retries, 0);
  await view.renderConnection({ diagnostic: "authFailed" });
  assert.equal(view.querySelector('[aria-label="SSH login terminal"]'), null);
});

test("the manual form omits whitespace-only optional SSH fields", async t => {
  let saved: unknown;
  const view = await mount(t, false, {}, { saveProfile: async input => { saved = input; return initial; } });
  await click(button(view, "Manual"));
  for (const [key, value] of Object.entries({ name: "Lab", host: "lab.example", user: "  ", proxyJump: "  " }))
    await fill(view.querySelector(`[name="${key}"]`)!, value);
  await click(button(view, "Save and connect"));
  assert.deepEqual(saved, { name: "Lab", host: "lab.example" }, "Blank optional SSH fields must be omitted");
});

test("a changed host key never offers interactive sign-in", async t => {
  const view = await mount(t, false, { diagnostic: "hostKeyChanged" });
  assert.doesNotMatch(view.textContent!, /Sign in interactively/);
});

test("the control plane row keeps its host hint outside the status and marks the selected profile", async t => {
  const view = await mount(t, true);
  const trigger = button(view, "Control plane connection");
  assert.ok(trigger.matches(".conn-badge.control-trigger:not(.badge, .badge-green)"));
  assert.equal(trigger.title, "Connected to Office");
  assert.equal(trigger.getAttribute("aria-haspopup"), "dialog");
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(trigger.querySelector(".dot-green"));
  assert.equal(trigger.querySelector('[role="status"]')?.textContent, "Office");
  assert.equal(trigger.querySelector(".control-host")?.textContent, "work-node");
  await click(trigger);
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.match(menu.querySelector('[aria-current="true"]')!.textContent!, /Office/);
  assert.ok(menu.querySelector('[aria-current="true"] svg'));
  await click(button(menu, "Switch to Home"));
  assert.equal(menu.isConnected, false);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(trigger.querySelector('[role="status"]')?.textContent, "Home");
  assert.equal(document.activeElement, trigger);
});

test("a failed switch leaves the current connection selected and allows a retry", async t => {
  let fail!: (error: Error) => void;
  const view = await mount(t, true, { controlHostName: null }, {
    selectProfile: () => new Promise((_, reject) => { fail = reject; }),
  });
  const trigger = button(view, "Control plane connection");
  assert.equal(trigger.querySelector(".control-host")?.textContent, office.host);
  await click(trigger);
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  const other = button(menu, "Switch to Home");
  await click(other);
  assert.equal(other.disabled, true);
  await act(async () => fail(Error("Could not connect to Home")));
  assert.equal(menu.querySelector('[role="alert"]')?.textContent, "Could not connect to Home");
  assert.equal(other.disabled, false);
  assert.match(menu.querySelector('[aria-current="true"]')!.textContent!, /Office/);
  await act(async () => { window.dispatchEvent(new window.Event("resize")); });
  assert.equal(menu.isConnected, false);
  assert.equal(document.activeElement, trigger);
});

test("a single active profile still offers This machine without duplicating the host hint", async t => {
  const only = { ...office, host: office.name };
  const view = await mount(t, true, { controlHostName: only.name, state: { ...initial, profiles: [only], target: only } });
  const trigger = button(view, "Control plane connection");
  assert.equal(trigger.querySelector(".control-host"), null);
  await click(trigger);
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  assert.ok(button(menu, "Switch to This machine"));
  assert.ok(button(menu, "Manage connections..."));
  await act(async () => { document.body.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true })); });
  assert.equal(menu.isConnected, false);
  assert.equal(document.activeElement, trigger);
});

test("a single saved profile is still reachable when the active profile has been removed", async t => {
  const view = await mount(t, true, { state: { ...initial, profiles: [home], activeProfileId: null } });
  await click(button(view, "Control plane connection"));
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  assert.equal(button(menu, "Switch to Home").disabled, false);
});

test("connected switcher copies host details and opens connection management in a Portal", async t => {
  let copied = "";
  const descriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (s: string) => { copied = s; } } });
  t.after(() => {
    if (descriptor) Object.defineProperty(navigator, "clipboard", descriptor);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  const view = await mount(t, true, { state: { ...initial, target: { ...office, host: "office-alias", user: "chosen" } } }, {
    listLocalSshHosts: async () => [
      { host: "office-alias", hostname: "office.example", user: "from-config", port: 2244, proxyJump: "ops@edge:5522,bastion" },
      { host: "edge", hostname: "2001:db8::1", port: 2222, user: "from-config" },
      { host: "bastion", hostname: "relay.example", port: 2022, user: "gateway" },
    ],
  });
  const trigger = view.querySelector("button")!;
  await click(trigger);
  const menu = document.body.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  assert.equal(menu.parentElement, document.body);
  await click(button(menu, "Copy pairing code"));
  assert.ok(copied.startsWith("troupe-pair:v1:"));
  assert.deepEqual(JSON.parse(Buffer.from(copied.split(":")[2], "base64url").toString()), {
    v: 1, name: "Office", host: "office.example", user: "chosen", port: 2244,
    proxyJump: "ops@[2001:db8::1]:5522,gateway@relay.example:2022", controlHostName: "work-node",
  });
  assert.match(document.body.textContent!, /Pairing code copied/);
  await click(button(menu, "Manage connections..."));
  const dialog = document.querySelector<HTMLElement>('[aria-label="Manage connections"]')!;
  assert.equal(dialog.parentElement, document.body);
  assert.ok(button(dialog, "Manual"));
  await click(dialog.querySelector<HTMLButtonElement>('[aria-label="Delete Home"]')!);
  await act(async () => { confirmationDialog().dispatchEvent(new page.Event("cancel", { cancelable: true }) as never); });
  assert.equal(document.querySelector("dialog.confirm-dialog"), null);
  assert.ok(dialog.isConnected);
  assert.ok(dialog.querySelector('[aria-label="Delete Home"]'));
  await act(async () => { dialog.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never); });
  assert.equal(document.querySelector('[aria-label="Manage connections"]'), null);
});

test("a command override disables saved targets and explains why a pairing code is unavailable", async t => {
  const view = await mount(t, true, { state: { ...initial, target: null, override: "TROUPE_CONTROL_COMMAND" } });
  const trigger = button(view, "Control plane connection");
  assert.ok(trigger.querySelector(".dot-amber"));
  assert.equal(trigger.querySelector('[role="status"]')?.textContent, "Custom command");
  await click(trigger);
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  assert.ok(menu.querySelector(".dot-amber"));
  assert.equal(menu.querySelector('[aria-current="true"]'), null);
  assert.match(menu.textContent!, /TROUPE_CONTROL_COMMAND/);
  assert.match(menu.textContent!, /no shareable SSH address/);
  assert.doesNotMatch(menu.textContent!, /Copy pairing code/);
  assert.equal(menu.querySelector<HTMLButtonElement>('[aria-label="Switch to Home"]')!.disabled, true);
});

test("an unreadable SSH config does not prevent copying the current connection", async t => {
  const view = await mount(t, true, {}, { listLocalSshHosts: async () => { throw Error("Cannot read SSH config"); } });
  await click(view.querySelector("button")!);
  const menu = document.querySelector<HTMLElement>('[aria-label="Control plane switcher"]')!;
  await click(button(menu, "Copy pairing code"));
  const code = view.querySelector<HTMLTextAreaElement>('.toast-item[role="alert"] textarea')?.value;
  assert.ok(code, "Offer the selected SSH destination for manual copying when the SSH config is unreadable");
  assert.equal(JSON.parse(Buffer.from(code.split(":")[2], "base64url").toString()).host, office.host);
});

const localState: ControlState = { ...initial, scope: "local", activeProfileId: "local",
  target: { kind: "local", id: "local", name: "This machine", host: "studio" } };

test("Saved confirms setup before starting, shows a live step and recovers from a missing herdr-core", async t => {
  const actions: string[] = [];
  let finish!: () => void;
  const gate = new Promise<void>(resolve => { finish = resolve; });
  const view = await mount(t, false, { onChanged: state => actions.push(state.scope) }, {
    async setupLocalControl(progress) {
      actions.push("setup");
      progress(2);
      await gate;
      if (actions.length === 1) return { ok: false, message: "Missing", command: "herdr-core --version", missingHc: true };
      return { ok: true, state: localState };
    },
    async installLocalHc() { actions.push("install"); return { ok: true, state: initial }; },
  });
  assert.equal(view.querySelectorAll('[role="tab"]').length, 5);
  await click(button(view, "Set up & connect"));
  assert.match(view.textContent!, /bundled trp.*background service.*herdr-core/);
  await click(button(view, "Cancel"));
  assert.deepEqual(actions, []);
  await click(button(view, "Set up & connect"));
  await click(button(view, "Install & connect"));
  assert.equal(view.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow"), "2");
  await act(async () => finish());
  assert.ok(button(view, "Retry"));
  assert.ok(button(view, "Copy command"));
  assert.match(view.textContent!, /herdr-core --version/);
  await click(button(view, "Install herdr-core & retry"));
  assert.deepEqual(actions, ["setup", "install", "setup", "local"]);
});

test("returning to Saved or reopening Manage connections ignores a stale local probe", async t => {
  let finish!: () => void;
  let calls = 0;
  const view = await mount(t, true, {}, {
    getLocalStatus: async () => {
      if (++calls === 1) await new Promise<void>(resolve => { finish = resolve; });
      else return { ...uninstalled, installed: true };
      return { ...uninstalled, host: "old-probe", installed: true, running: true };
    },
  });
  const open = async () => {
    await click(button(view, "Control plane connection"));
    await click(button(document.body, "Manage connections..."));
  };
  await open();
  await click(button(document.body, "Manual"));
  await click(button(document.body, "Saved"));
  assert.ok(button(document.body, "Start & connect"));
  await click(button(document.body, "Close"));
  await open();
  await act(async () => finish());
  assert.ok(button(document.body, "Start & connect"));
  assert.doesNotMatch(document.body.textContent!, /old-probe/);
});

test("local disconnect offers a service restart instead of SSH and the connected menu hides pairing", async t => {
  let retries = 0;
  const offline = await mount(t, false, { state: localState, diagnostic: "authFailed", onRetry() { retries++; } }, {
    getLocalStatus: async () => ({ ...uninstalled, installed: true }),
    restartLocalControl: async () => ({ ok: true, state: localState }),
  });
  assert.doesNotMatch(offline.textContent!, /Sign in interactively/);
  await click(button(offline, "Start & reconnect"));
  assert.equal(retries, 1);
  const view = await mount(t, true, { state: localState, controlHostName: "studio" });
  await click(button(view, "Control plane connection"));
  const menu = document.querySelector('[aria-label="Control plane switcher"]')!;
  assert.match(menu.textContent!, /Direct local.*studio.*Service/);
  assert.doesNotMatch(menu.textContent!, /Copy pairing code/);
  assert.ok(button(menu, "Switch to Office"));
});

test("switching to an uninstalled local service opens Manage connections without installing", async t => {
  const view = await mount(t, true, {}, {
    selectLocal: async () => ({ ok: false, message: "Not installed", command: "trp control status --json", notInstalled: true }),
  });
  await click(button(view, "Control plane connection"));
  await click(button(document.body, "Switch to This machine"));
  assert.ok(button(document.body, "Set up & connect"));
});
