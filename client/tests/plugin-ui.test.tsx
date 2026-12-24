import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { openPluginJump, PluginPage } from "../src/plugins";
import { FakeRpcError } from "./fake-control";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { pluginScenario } from "./plugin-scenario";

Object.assign(globalThis, { FormData: page.FormData });

type Scenario = ReturnType<typeof pluginScenario>;
const limit = { timeout: 10_000 };

async function connect(t: TestContext, scenario: Scenario) {
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  return client;
}

function loginTerminals() {
  const attached: PaneTarget[] = [];
  const closed: PaneTarget[] = [];
  const mounted: string[] = [];
  const terminals: Terminals = {
    pool: new TerminalPool({ screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }), attach: target => {
      attached.push(target);
      return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close: () => { closed.push(target); } };
    } }),
    mount: terminal => { mounted.push(terminal.target.hcTerminalId); terminal.fitted(80, 24); return () => {}; },
    focus() {},
    storage: { getItem: () => null, setItem() {} },
  };
  return { terminals, attached, closed, mounted };
}

function Plugins({ client, terminals }: { client: ControlClient; terminals: Terminals }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <PluginPage client={client} snapshot={snapshot} loginTerminals={terminals} />;
}

async function mount(t: TestContext, client: ControlClient, terminals = loginTerminals().terminals) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => {
    act(() => root.unmount());
    container.remove();
  });
  await act(async () => root.render(<Plugins client={client} terminals={terminals} />));
  return { view: container, unmount: () => act(() => root.unmount()) };
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}

function find<T extends HTMLElement = HTMLElement>(root: HTMLElement, selector: string, text?: string | RegExp) {
  const found = [...root.querySelectorAll<T>(selector)].filter(el => text === undefined ||
    (typeof text === "string" ? el.textContent?.includes(text) : text.test(el.textContent ?? "")));
  if (found.length !== 1) throw Error(`Found ${found.length} of ${selector} ${String(text ?? "")}`);
  return found[0];
}

function field<T extends HTMLElement = HTMLInputElement>(root: HTMLElement, label: string): T {
  const el = find(root, "label", new RegExp("^" + label)).querySelector("input, select, textarea");
  if (!el) throw Error(`Missing form control for ${label}`);
  return el as T;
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

const card = (view: HTMLElement, name: string) => find(view, `article[aria-label='Plugin ${name}']`);
const drawer = (view: HTMLElement) => find(view, "dialog.settings-drawer[open]");

async function openPlugin(view: HTMLElement, name: string, tab: "Configure" | "Health & Sign in" = "Configure") {
  await click(find(card(view, name), "button", tab));
  return drawer(view);
}

async function switchDrawerTab(view: HTMLElement, tab: "Configuration" | "Health & Sign in" | "Danger Zone") {
  await click(find(drawer(view), '[role="tab"]', tab));
}

const cell = (view: HTMLElement, machine: string, cli: string) => {
  const table = find(drawer(view), ".plugin-health table");
  const column = [...table.querySelectorAll("thead th")].findIndex(th => th.textContent === cli);
  const row = find(table, "tbody tr", new RegExp("^" + machine));
  return row.querySelectorAll("td")[column] as HTMLElement;
};

async function fillPat(view: HTMLElement, name: string, variable: string) {
  await click(find(view, "button", "+ New Plugin"));
  const dialog = find(view, 'dialog[open][aria-label="New Plugin"]');
  const form = find(dialog, "form.plugin-form");
  await type(field(form, "Name"), name);
  await type(field(form, "MCP URL"), "https://gitlab.example/mcp");
  await type(field<HTMLSelectElement>(form, "Authentication"), "pat");
  await type(field(form, "Environment variables"), variable);
  await type(field(form, "Headers"), `Authorization ${variable}`);
  await type(field(form, "Credential file on worker"), "/home/me/.config/troupe/gitlab.env");
  return form;
}

const requests = (scenario: Scenario, method: string) =>
  scenario.control.requests.filter(r => r.method === method).map(r => (r.params as { input: unknown }).input);

const loggedIn = /^Signed in \(health probes do not attach CLI auth; verify on launch\) · HTTP 401/;

test("saves PAT plugin via New Plugin modal, warns about missing machines, and runs health checks in drawer", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  const form = await fillPat(view, "GitLab", "GITLAB_TOKEN");
  await click(find(form, "button", "Save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.equal(view.querySelectorAll('dialog[open][aria-label="New Plugin"]').length, 0);
  assert.match(drawer(view).getAttribute("aria-label") ?? "", /Inspect Plugin GitLab/);
  assert.match(find(drawer(view), "[role=status]").textContent!, /Missing credential files on: laptop/);
  assert.deepEqual(scenario.plugin("plugin:new1")!.config, { name: "GitLab", roles: { kind: "all" },
    endpoint: { kind: "http", url: "https://gitlab.example/mcp", headerEnv: { Authorization: "GITLAB_TOKEN" } },
    auth: { kind: "pat", envNames: ["GITLAB_TOKEN"], credentialFiles: [{ machineId: "machine:worker", path: "/home/me/.config/troupe/gitlab.env" }] } });

  await switchDrawerTab(view, "Health & Sign in");
  assert.equal(cell(view, "worker", "claude").textContent, "Not checkedCheck");

  await click(find(drawer(view), "button", "Check all"));
  await until(view, () => !cell(view, "laptop", "agy").textContent!.includes("Not checked"));
  assert.match(cell(view, "worker", "claude").textContent!, /^Sign in required · HTTP 401/);
  assert.match(cell(view, "worker", "codex").textContent!, /^Sign in required · HTTP 401/);
  assert.match(cell(view, "worker", "agy").textContent!, /^Unsupported on agy/);
  assert.match(cell(view, "laptop", "claude").textContent!, /^Unconfigured · No credentials configured on Machine/);
  assert.equal(cell(view, "worker", "claude").querySelectorAll("button").length, 1);
});

test("labels control plane and unregistered cores cleanly for PAT credential files", limit, async t => {
  const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
  const scenario = pluginScenario();
  scenario.control.controlMachineId = local;
  const sentry = scenario.plugin("plugin:sentry")!;
  if (sentry.config.auth.kind !== "pat") throw Error("Sentry should be a PAT plugin");
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "plugin", value: { ...sentry,
    config: { ...sentry.config, auth: { ...sentry.config.auth, credentialFiles: [...sentry.config.auth.credentialFiles,
      { machineId: local, path: "/srv/local.env" }, { machineId: other, path: "/srv/other.env" }] } } } } } });
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Sentry", "Configure");
  const form = find(drawer(view), "form.plugin-form");
  const labels = [...form.querySelectorAll("fieldset label")].map(el => el.textContent!).filter(text => text.startsWith("Credential file on "));
  assert.deepEqual(labels, ["Credential file on worker", "Credential file on laptop", "Credential file on Control plane", "Credential file on Unregistered machine " + other]);
  assert.equal(field(form, "Credential file on Control plane").value, "/srv/local.env");
  assert.equal(field(form, "Credential file on Unregistered machine " + other).value, "/srv/other.env");
  assert.equal(form.textContent!.includes(local), false);
});

test("runs OAuth sign-in terminal inside slide-over drawer, closes it, and re-checks health", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  await openPlugin(view, "Linear", "Health & Sign in");
  assert.match(cell(view, "worker", "claude").textContent!, /^Sign in required · HTTP 401CheckSign in$/);
  assert.equal(cell(view, "worker", "agy").querySelectorAll("button").length, 1);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  assert.deepEqual(requests(scenario, "plugin.login"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  const panel = find(drawer(view), "[aria-label='Sign-in terminal']");
  assert.match(panel.textContent!, /Sign in to Linear \(claude on worker\)/);
  assert.match(panel.textContent!, /Copy the callback URL/);
  assert.deepEqual(login.attached, [{ paneId: "plugin:linear", hcMachineId: "worker", hcTerminalId: "worker/t1", label: "troupe-plugin" }]);
  assert.deepEqual(login.mounted, ["worker/t1"]);
  assert.ok(find(panel, "[aria-label='Sign-in terminal (claude on worker)'] .pane-screen"));

  assert.deepEqual(scenario.loginTerminals(), ["worker/t1"]);
  await click(find(panel, "button", "Finish & re-check"));
  await until(view, () => cell(view, "worker", "claude").textContent!.startsWith("Signed in"));
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.deepEqual(login.closed, login.attached);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  assert.deepEqual(scenario.loginTerminals(), []);
  assert.match(cell(view, "worker", "claude").textContent!, loggedIn);
  assert.equal(cell(view, "worker", "claude").className, "health-loggedIn");
  assert.match(find(drawer(view), "[role=status]").textContent!, /^Re-checked$/);
});

test("closes login terminal on Close terminal, drawer close, and tab switch, and hides Sign in for PAT plugins", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  await openPlugin(view, "Linear", "Health & Sign in");
  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => login.attached.length === 1);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t1"]);
  await click(find(drawer(view), "button", "Close terminal"));
  await until(view, () => scenario.loginTerminals().length === 0);
  assert.deepEqual(login.closed, login.attached);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "codex" }]);
  assert.equal(requests(scenario, "plugin.check").length, 0);

  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => login.attached.length === 2);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t2"]);
  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => login.attached.length === 3);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t3"]);
  assert.equal(requests(scenario, "plugin.closeLogin").length, 1);
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 1);

  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  await until(view, () => scenario.loginTerminals().length === 0);
  assert.equal(view.querySelectorAll("dialog.settings-drawer[open]").length, 0);

  await openPlugin(view, "Sentry", "Health & Sign in");
  assert.equal([...find(drawer(view), ".plugin-health table").querySelectorAll("button")].filter(b => b.textContent === "Sign in").length, 0);
});

test("confirms OAuth token revocation in Danger Zone before deleting OAuth plugin", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Linear", "Health & Sign in");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await switchDrawerTab(view, "Danger Zone");
  await until(view, () => scenario.loginTerminals().length === 0);

  await click(find(drawer(view), "button", "Delete plugin"));
  const alert = find(drawer(view), "[role=alert]");
  assert.match(alert.textContent!, /Deleting "Linear" removes:/);
  assert.match(alert.textContent!, /Global Antigravity MCP entry troupe-linear/);
  assert.match(alert.textContent!, /Claude MCP registration troupe-linear and its OAuth tokens/);
  assert.match(alert.textContent!, /Local credential files are untouched/);
  assert.equal((drawer(view).textContent!.match(/Global Antigravity MCP entry/g) ?? []).length, 1);
  assert.equal(requests(scenario, "plugin.delete").length, 0);

  await click(find(alert, "button", "Confirm delete"));
  await until(view, () => drawer(view).textContent!.includes("Confirm revoke & delete"));
  assert.match(find(drawer(view), "[role=alert]").textContent!, /This clears the Claude grant on this Machine \(worker\)/);
  assert.ok(scenario.plugin("plugin:linear"));
  await click(find(drawer(view), "button", "Confirm revoke & delete"));
  await until(view, () => view.textContent!.includes('Deleted "Linear"'));
  assert.equal(view.querySelectorAll("dialog.settings-drawer[open]").length, 0);
  assert.deepEqual(requests(scenario, "plugin.delete"), [{ id: "plugin:linear" }, { id: "plugin:linear", confirmOauth: true }]);
  assert.deepEqual(scenario.cleared, ["worker claude troupe-linear", "worker agy troupe-linear"]);
  assert.equal(scenario.plugin("plugin:linear"), undefined);
  assert.equal(view.querySelectorAll("article.plugin-card").length, 1);
});

test("deletes PAT plugin on confirmation and does nothing on cancel", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Sentry", "Configure");
  await switchDrawerTab(view, "Danger Zone");
  await click(find(drawer(view), "button", "Delete plugin"));
  assert.doesNotMatch(find(drawer(view), "[role=alert]").textContent!, /Claude MCP registration/);
  await click(find(drawer(view), "[role=alert] button", "Cancel"));
  assert.equal(drawer(view).querySelectorAll("[role=alert]").length, 0);
  await click(find(drawer(view), "button", "Delete plugin"));
  await click(find(drawer(view), "[role=alert] button", "Confirm delete"));
  await until(view, () => view.textContent!.includes('Deleted "Sentry"'));
  assert.deepEqual(requests(scenario, "plugin.delete"), [{ id: "plugin:sentry" }]);
});

test("surfaces denied variable names and variable-file conflicts on save without closing modal", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  const form = await fillPat(view, "GitLab", "ANTHROPIC_API_KEY");
  await click(find(form, "button", "Save"));
  await until(view, () => !!form.querySelector("[role=status]"));
  assert.equal(find(form, "[role=status]").textContent, "Environment variable ANTHROPIC_API_KEY is not allowed (Invalid or reserved environment variable name); choose another name");
  await type(field(form, "Environment variables"), "SENTRY_TOKEN");
  await type(field(form, "Headers"), "Authorization SENTRY_TOKEN");
  await click(find(form, "button", "Save"));
  await until(view, () => find(form, "[role=status]").textContent!.includes("use variable SENTRY_TOKEN"));
  assert.equal(find(form, "[role=status]").textContent, "Plugins GitLab and Sentry on machine:worker use variable SENTRY_TOKEN with different credential files");
  assert.equal(requests(scenario, "plugin.create").length, 2);
  assert.equal(scenario.plugin("plugin:new1"), undefined);
});

test("supports selected roles including Manager and locks OAuth URL and auth mode", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Linear", "Configure");
  const oauth = find(drawer(view), "form.plugin-form");
  assert.equal(field(oauth, "MCP URL").disabled, true);
  assert.equal(field<HTMLSelectElement>(oauth, "Authentication").disabled, true);
  assert.match(oauth.textContent!, /OAuth plugin URL and auth mode cannot be changed after saving/);
  await click(find(drawer(view), "button[aria-label='Close drawer']"));

  await click(find(view, "button", "+ New Plugin"));
  const form = find(view, 'dialog[open][aria-label="New Plugin"] form.plugin-form');
  await type(field(form, "Name"), "Local tool");
  await type(field<HTMLSelectElement>(form, "MCP transport"), "stdio");
  await type(field(form, "Command"), "npx");
  await type(field(form, "Arguments"), "-y\n@acme/mcp");
  await click(find(form, "label", "Selected roles only").querySelector("input")!);
  await click(find(form, "label", /^Manager$/).querySelector("input")!);
  await click(find(form, "label", /^Reviewer$/).querySelector("input")!);
  assert.match(form.textContent!, /Antigravity registers MCP globally on the machine/);
  await click(find(form, "button", "Save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.equal(find(drawer(view), "[role=status]").textContent, "Saved");
  assert.deepEqual(scenario.plugin("plugin:new1")!.config, { name: "Local tool", auth: { kind: "none" },
    endpoint: { kind: "stdio", command: "npx", args: ["-y", "@acme/mcp"] }, roles: { kind: "selected", roleIds: ["role:manager", "role:reviewer"] } });
});

test("reports rejected login without opening terminal and hides Sign in on offline machines", limit, async t => {
  const scenario = pluginScenario();
  scenario.takeClaudeName();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  await openPlugin(view, "Linear", "Health & Sign in");
  assert.equal([...cell(view, "laptop", "claude").querySelectorAll("button")].map(b => b.textContent).join(), "Check");
  assert.match(find(drawer(view), ".plugin-health").textContent!, /Offline machines can sign in once reconnected/);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!drawer(view).querySelector(".plugin-health [role=status]"));
  assert.equal(find(drawer(view), ".plugin-health [role=status]").textContent, "Claude user configuration already has an MCP registration with this name");
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(login.attached.length, 0);
});

test("allows reusing variable name with different credential file when role scopes do not overlap", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  const form = await fillPat(view, "GitLab", "SENTRY_TOKEN");
  await click(find(form, "label", "Selected roles only").querySelector("input")!);
  await click(find(form, "label", /^RD$/).querySelector("input")!);
  await click(find(form, "button", "Save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.deepEqual(scenario.plugin("plugin:new1")!.config.roles, { kind: "selected", roleIds: ["role:rd"] });
});

test("flags unprofiled machines in health table while keeping Check enabled", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Linear", "Health & Sign in");
  const table = find(drawer(view), ".plugin-health table");
  const machineCell = (name: string) => find(table, "tbody tr", new RegExp("^" + name)).querySelector("td")!.textContent;
  assert.equal(machineCell("laptop"), "laptop (offline)No Machine Profile selected");
  assert.equal(machineCell("worker"), "worker");
  const check = find<HTMLButtonElement>(cell(view, "laptop", "codex"), "button", "Check");
  assert.equal(check.disabled, false);
});

test("tracks OAuth sign-in per CLI independently", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  await openPlugin(view, "Linear", "Health & Sign in");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(drawer(view), "button", "Finish & re-check"));
  await until(view, () => cell(view, "worker", "claude").textContent!.startsWith("Signed in"));
  await click(find(cell(view, "worker", "codex"), "button", "Check"));
  await until(view, () => cell(view, "worker", "codex").textContent!.startsWith("Sign in required"));
  assert.match(cell(view, "worker", "codex").textContent!, /^Sign in required · HTTP 401CheckSign in$/);
  assert.match(cell(view, "worker", "claude").textContent!, loggedIn);
});

test("disables terminal actions during pending login and closes previous terminal when replaced", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  await openPlugin(view, "Linear", "Health & Sign in");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  const finish = () => find<HTMLButtonElement>(drawer(view), "[aria-label='Sign-in terminal'] button", "Finish & re-check");
  assert.equal(finish().disabled, false);
  const release = scenario.control.hold("plugin.login");
  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => requests(scenario, "plugin.login").length === 2);
  assert.equal(finish().disabled, true);
  assert.equal(find<HTMLButtonElement>(drawer(view), "[aria-label='Sign-in terminal'] button", "Close terminal").disabled, true);
  assert.match(find(drawer(view), "[aria-label='Sign-in terminal']").textContent!, /Sign in to Linear \(claude on worker\)/);
  await act(async () => release());
  await until(view, () => find(drawer(view), "[aria-label='Sign-in terminal']").textContent!.includes("codex on worker"));
  await until(view, () => scenario.loginTerminals().length === 1);
  assert.equal(finish().disabled, false);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t2"]);
  assert.deepEqual(login.attached.map(target => target.hcTerminalId), ["worker/t1", "worker/t2"]);
});

test("closes active login terminal when unmounting PluginPage", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(() => container.remove());
  await act(async () => root.render(<Plugins client={client} terminals={loginTerminals().terminals} />));
  await openPlugin(container, "Linear", "Health & Sign in");
  await click(find(cell(container, "worker", "claude"), "button", "Sign in"));
  await until(container, () => scenario.loginTerminals().length === 1);
  await act(async () => root.unmount());
  await scenario.control.until(() => scenario.loginTerminals().length === 0);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
});

test("Fleet Health Matrix jumps directly into Plugin drawer and pre-opens OAuth login on loginRequired pill", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  await click(find(view, '[role="tab"]', "Fleet Health Matrix"));
  const matrix = find(view, "[aria-label='Fleet Health Matrix'] table");
  assert.deepEqual([...matrix.querySelectorAll("thead th")].map(th => th.textContent), ["Machine", "Linear", "Sentry"]);
  const row = (machine: string) => [...find(matrix, "tbody tr", new RegExp("^" + machine)).querySelectorAll("td")].map(td => td.textContent);
  assert.deepEqual(row("worker"), ["worker", "claude: Sign in requiredcodex: Not checkedagy: Not checked", "claude: Not checkedcodex: Not checkedagy: Not checked"]);
  assert.deepEqual(row("laptop"), ["laptop (offline)", "claude: Not checkedcodex: Not checkedagy: Not checked", "claude: Not checkedcodex: Not checkedagy: Not checked"]);

  const oauthPill = find<HTMLButtonElement>(find(matrix, "tbody tr", /^worker/), "button", "claude: Sign in required");
  await click(oauthPill);
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  assert.deepEqual(requests(scenario, "plugin.login"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  assert.match(drawer(view).getAttribute("aria-label") ?? "", /Inspect Plugin Linear/);
  await click(find(drawer(view), "button", "Finish & re-check"));
  await until(view, () => cell(view, "worker", "claude").textContent!.startsWith("Signed in"));
  await click(find(drawer(view), "button[aria-label='Close drawer']"));

  assert.deepEqual(row("worker").slice(0, 2), ["worker", "claude: Signed incodex: Not checkedagy: Not checked"]);
  const loggedInPill = find(find(matrix, "tbody tr", /^worker/), "button", "claude: Signed in");
  assert.match(loggedInPill.className, /health-loggedIn/);

  const sentryPill = [...find(matrix, "tbody tr", /^worker/).querySelectorAll("td")[2].querySelectorAll("button")][0] as HTMLElement;
  await click(sentryPill);
  await click(find(drawer(view), "button", "Check all"));
  await until(view, () => find(drawer(view), "[role=status]").textContent === "Health checks completed");
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  assert.deepEqual(row("worker"), ["worker", "claude: Signed incodex: Not checkedagy: Not checked", "claude: Readycodex: Readyagy: Unsupported on agy"]);
  assert.deepEqual(row("laptop"), ["laptop (offline)", "claude: Not checkedcodex: Not checkedagy: Not checked", "claude: Unconfiguredcodex: Unconfiguredagy: Unsupported on agy"]);
});

test("supports deep-link openPluginJump for OAuth auto-login, repeated jumps, offline fallback, unchecked badge and external deletion", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const { view } = await mount(t, client, login.terminals);
  assert.match(card(view, "Sentry").textContent!, /Not checked/);
  assert.doesNotMatch(card(view, "Sentry").textContent!, /0\/3 checked/);

  await act(async () => {
    openPluginJump(client, client.store.getState().snapshot, {
      entityId: "plugin:linear",
      pluginTab: "health",
      pluginLogin: { machineId: "machine:worker", cli: "claude" },
    });
  });
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  assert.deepEqual(requests(scenario, "plugin.login"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  await until(view, () => scenario.loginTerminals().length === 0);
  assert.equal(view.querySelectorAll("dialog.settings-drawer[open]").length, 0);

  await act(async () => {
    openPluginJump(client, client.store.getState().snapshot, {
      entityId: "plugin:linear",
      pluginTab: "health",
      pluginLogin: { machineId: "machine:laptop", cli: "claude" },
    });
  });
  await until(view, () => find(drawer(view), "[role=status]").textContent!.includes("offline"));
  assert.equal(requests(scenario, "plugin.login").length, 1);

  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  await act(async () => {
    openPluginJump(client, client.store.getState().snapshot, { entityId: "plugin:sentry", pluginTab: "config" });
  });
  assert.match(drawer(view).getAttribute("aria-label") ?? "", /Inspect Plugin Sentry/);
  assert.ok(drawer(view).querySelector("form.plugin-form"));

  await act(async () => {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "plugin", id: "plugin:sentry" } } });
  });
  await until(view, () => drawer(view).textContent!.includes("This Plugin was deleted."));
  assert.equal(drawer(view).textContent!.includes("plugin:sentry"), false);
});

test("closes in-flight plugin.login on unmount, drawer close, and deep-link jump without dropping target login", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view, unmount } = await mount(t, client);

  await openPlugin(view, "Linear", "Health & Sign in");
  const releaseClose = scenario.control.hold("plugin.login");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => requests(scenario, "plugin.login").length === 1);
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  await act(async () => releaseClose());
  await scenario.control.until(() => requests(scenario, "plugin.closeLogin").length === 1);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  assert.deepEqual(scenario.loginTerminals(), []);

  await openPlugin(view, "Linear", "Health & Sign in");
  const releaseJump = scenario.control.hold("plugin.login");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => requests(scenario, "plugin.login").length === 2);
  await act(async () => {
    openPluginJump(client, client.store.getState().snapshot, {
      entityId: "plugin:linear",
      pluginTab: "health",
      pluginLogin: { machineId: "machine:worker", cli: "codex" },
    });
  });
  await until(view, () => requests(scenario, "plugin.login").length === 3);
  await act(async () => releaseJump());
  await until(view, () => find(drawer(view), "[aria-label='Sign-in terminal']").textContent!.includes("codex on worker"));
  await scenario.control.until(() => requests(scenario, "plugin.closeLogin").length === 2);
  assert.deepEqual(requests(scenario, "plugin.closeLogin").at(-1), { pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" });
  await click(find(drawer(view), "button", "Close terminal"));
  await scenario.control.until(() => scenario.loginTerminals().length === 0);

  const releaseUnmount = scenario.control.hold("plugin.login");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => requests(scenario, "plugin.login").length === 4);
  await unmount();
  await act(async () => releaseUnmount());
  await scenario.control.until(() => requests(scenario, "plugin.closeLogin").length === 4);
  assert.deepEqual(requests(scenario, "plugin.closeLogin").at(-1), { pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" });
  assert.deepEqual(scenario.loginTerminals(), []);
});

test("stops checkAll and prevents stale status bleed after closing or switching drawer", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);

  await openPlugin(view, "Linear", "Health & Sign in");
  const releaseCheck = scenario.control.hold("plugin.check");
  await click(find(drawer(view), "button", "Check all"));
  await until(view, () => requests(scenario, "plugin.check").length === 1);
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  await openPlugin(view, "Sentry", "Health & Sign in");
  assert.equal(cell(view, "worker", "claude").textContent?.includes("Checking..."), false);
  await act(async () => releaseCheck());
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)); });
  assert.equal(requests(scenario, "plugin.check").length, 1);
  assert.equal(drawer(view).querySelector("[role=status]"), null);
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  assert.equal(view.querySelector("[role=status]"), null);
});

test("surfaces non-1003 plugin.delete error inside Danger Zone and blocks Escape while New Plugin modal is busy", limit, async t => {
  const scenario = pluginScenario();
  scenario.control.handle("plugin.delete", () => {
    throw new FakeRpcError("Control plane rejected deletion", -32603);
  });
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);

  await openPlugin(view, "Sentry", "Configure");
  await switchDrawerTab(view, "Danger Zone");
  await click(find(drawer(view), "button", "Delete plugin"));
  await click(find(drawer(view), "button", "Confirm delete"));
  await until(view, () => !!drawer(view).querySelector("[role=status]"));
  assert.equal(find(drawer(view), "[role=status]").textContent, "Control plane rejected deletion");
  await click(find(drawer(view), "button[aria-label='Close drawer']"));
  assert.equal(view.querySelector("[role=status]"), null);

  const releaseCreate = scenario.control.hold("plugin.create");
  const form = await fillPat(view, "GitLab", "GITLAB_TOKEN");
  await click(find(form, "button", "Save"));
  await until(view, () => requests(scenario, "plugin.create").length === 1);
  const dialog = find(view, 'dialog[open][aria-label="New Plugin"]');
  assert.equal(find<HTMLButtonElement>(dialog, "button[aria-label='Close']").disabled, true);
  await act(async () => {
    document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(view.querySelectorAll('dialog[open][aria-label="New Plugin"]').length, 1);
  await act(async () => releaseCreate());
  await until(view, () => view.querySelectorAll('dialog[open][aria-label="New Plugin"]').length === 0);
});

test("dismisses login panel and reports error when plugin.closeLogin fails", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const { view } = await mount(t, client);
  scenario.failCloseLogin("Machine disconnected");
  await openPlugin(view, "Linear", "Health & Sign in");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(drawer(view), "button", "Close terminal"));
  await until(view, () => !!drawer(view).querySelector(".plugin-health [role=status]"));
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(find(drawer(view), ".plugin-health [role=status]").textContent, "Failed to close login terminal: Machine disconnected");

  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(drawer(view), "button", "Finish & re-check"));
  await until(view, () => find(drawer(view), ".plugin-health [role=status]").textContent!.startsWith("Re-checked"));
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(find(drawer(view), ".plugin-health [role=status]").textContent, "Re-checked; Failed to close login terminal: Machine disconnected");
});
