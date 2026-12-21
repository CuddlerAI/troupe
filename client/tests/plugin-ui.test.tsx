import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { PluginPage } from "../src/plugins";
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

async function mount(t: TestContext, client: ControlClient, terminals = loginTerminals().terminals) {
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<Plugins client={client} terminals={terminals} />));
  return container;
}

function Plugins({ client, terminals }: { client: ControlClient; terminals: Terminals }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <PluginPage client={client} snapshot={snapshot} loginTerminals={terminals} />;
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

const field = <T extends HTMLElement = HTMLInputElement>(root: HTMLElement, label: string) =>
  find(root, "label", new RegExp("^" + label)).querySelector("input, select, textarea") as unknown as T;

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

const cell = (view: HTMLElement, machine: string, cli: string) => {
  const table = find(view, ".plugin-health table");
  const column = [...table.querySelectorAll("thead th")].findIndex(th => th.textContent === cli);
  const row = find(table, "tbody tr", new RegExp("^" + machine));
  return row.querySelectorAll("td")[column] as HTMLElement;
};

async function fillPat(view: HTMLElement, name: string, variable: string) {
  await click(find(view, "button", "+ New plugin"));
  const form = find(view, "form");
  await type(field(form, "Name"), name);
  await type(field(form, "MCP URL"), "https://gitlab.example/mcp");
  await type(field(form, "Authentication"), "pat");
  await type(field(form, "Environment variables"), variable);
  await type(field(form, "Headers"), `Authorization ${variable}`);
  await type(field(form, "Credential file on worker"), "/home/me/.config/troupe/gitlab.env");
  return form;
}

test("saves PAT plugin, warns about missing machines, and runs health checks", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  const form = await fillPat(view, "GitLab", "GITLAB_TOKEN");
  await click(find(form, "button", "Save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.match(find(view, "[role=status]").textContent!, /Missing credential files on: laptop/);
  assert.deepEqual(scenario.plugin("plugin:new1")!.config, { name: "GitLab", roles: { kind: "all" },
    endpoint: { kind: "http", url: "https://gitlab.example/mcp", headerEnv: { Authorization: "GITLAB_TOKEN" } },
    auth: { kind: "pat", envNames: ["GITLAB_TOKEN"], credentialFiles: [{ machineId: "machine:worker", path: "/home/me/.config/troupe/gitlab.env" }] } });
  assert.equal(cell(view, "worker", "claude").textContent, "Not checkedCheck");

  await click(find(view, "button", "Check all"));
  await until(view, () => !cell(view, "laptop", "agy").textContent!.includes("Not checked"));
  assert.match(cell(view, "worker", "claude").textContent!, /^Sign in required · HTTP 401/);
  assert.match(cell(view, "worker", "codex").textContent!, /^Sign in required · HTTP 401/);
  assert.match(cell(view, "worker", "agy").textContent!, /^Unsupported on agy/);
  assert.match(cell(view, "laptop", "claude").textContent!, /^Unconfigured · No credentials configured on Machine/);
  assert.equal(cell(view, "worker", "claude").querySelectorAll("button").length, 1);
});

const requests = (scenario: Scenario, method: string) =>
  scenario.control.requests.filter(r => r.method === method).map(r => (r.params as { input: unknown }).input);

const loggedIn = /^Signed in \(health probes do not attach CLI auth; verify on launch\) · HTTP 401/;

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
  const view = await mount(t, client);
  await click(find(view, "aside button", "Sentry"));
  const form = find(view, "form");
  const labels = [...form.querySelectorAll("fieldset label")].map(label => label.textContent!).filter(text => text.startsWith("Credential file on "));
  assert.deepEqual(labels, ["Credential file on worker", "Credential file on laptop", "Credential file on Control plane", "Credential file on Unregistered machine " + other]);
  assert.equal(field(form, "Credential file on Control plane").value, "/srv/local.env");
  assert.equal(field(form, "Credential file on Unregistered machine " + other).value, "/srv/other.env");
  assert.equal(form.textContent!.includes(local), false);
});

test("runs OAuth sign-in terminal, closes it, and re-checks health", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const view = await mount(t, client, login.terminals);
  assert.match(cell(view, "worker", "claude").textContent!, /^Sign in required · HTTP 401CheckSign in$/);
  assert.equal(cell(view, "worker", "agy").querySelectorAll("button").length, 1);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  assert.deepEqual(requests(scenario, "plugin.login"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  const panel = find(view, "[aria-label='Sign-in terminal']");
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
  assert.match(find(view, "[role=status]").textContent!, /^Re-checked$/);
});

test("closes login terminal without checking health and hides Sign in for PAT plugins", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const view = await mount(t, client, login.terminals);
  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => login.attached.length === 1);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t1"]);
  await click(find(view, "button", "Close terminal"));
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
  await click(find(view, "aside button", "Sentry"));
  await until(view, () => scenario.loginTerminals().length === 0);
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal([...find(view, ".plugin-health table").querySelectorAll("button")].filter(b => b.textContent === "Sign in").length, 0);
});

test("confirms OAuth token revocation before deleting OAuth plugin", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(view, "button", "Close terminal"));

  await click(find(view, "button", "Delete plugin"));
  const alert = find(view, "[role=alert]");
  assert.match(alert.textContent!, /Deleting "Linear" removes:/);
  assert.match(alert.textContent!, /Global Antigravity MCP entry troupe-linear/);
  assert.match(alert.textContent!, /Claude MCP registration troupe-linear and its OAuth tokens/);
  assert.match(alert.textContent!, /Local credential files are untouched/);
  assert.equal(requests(scenario, "plugin.delete").length, 0);

  await click(find(alert, "button", "Confirm delete"));
  await until(view, () => view.textContent!.includes("Confirm revoke & delete"));
  assert.match(find(view, "[role=alert]").textContent!, /This clears the Claude grant on this Machine \(worker\)/);
  assert.ok(scenario.plugin("plugin:linear"));
  await click(find(view, "button", "Confirm revoke & delete"));
  await until(view, () => view.textContent!.includes('Deleted "Linear"'));
  assert.deepEqual(requests(scenario, "plugin.delete"), [{ id: "plugin:linear" }, { id: "plugin:linear", confirmOauth: true }]);
  assert.deepEqual(scenario.cleared, ["worker claude troupe-linear", "worker agy troupe-linear"]);
  assert.equal(scenario.plugin("plugin:linear"), undefined);
  assert.equal(view.querySelectorAll("aside button").length, 3);
});

test("deletes PAT plugin on confirmation and does nothing on cancel", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  await click(find(view, "aside button", "Sentry"));
  await click(find(view, "button", "Delete plugin"));
  assert.doesNotMatch(find(view, "[role=alert]").textContent!, /Claude MCP registration/);
  await click(find(view, "[role=alert] button", "Cancel"));
  assert.equal(view.querySelectorAll("[role=alert]").length, 0);
  await click(find(view, "button", "Delete plugin"));
  await click(find(view, "[role=alert] button", "Confirm delete"));
  await until(view, () => view.textContent!.includes('Deleted "Sentry"'));
  assert.deepEqual(requests(scenario, "plugin.delete"), [{ id: "plugin:sentry" }]);
});

test("surfaces denied variable names and variable-file conflicts on save", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  const form = await fillPat(view, "GitLab", "ANTHROPIC_API_KEY");
  await click(find(form, "button", "Save"));
  await until(view, () => !!view.querySelector("[role=status]"));
  assert.equal(find(view, "[role=status]").textContent, "Environment variable ANTHROPIC_API_KEY is not allowed (Invalid or reserved environment variable name); choose another name");
  await type(field(form, "Environment variables"), "SENTRY_TOKEN");
  await type(field(form, "Headers"), "Authorization SENTRY_TOKEN");
  await click(find(form, "button", "Save"));
  await until(view, () => find(view, "[role=status]").textContent!.includes("use variable SENTRY_TOKEN"));
  assert.equal(find(view, "[role=status]").textContent, "Plugins GitLab and Sentry on machine:worker use variable SENTRY_TOKEN with different credential files");
  assert.equal(requests(scenario, "plugin.create").length, 2);
  assert.equal(scenario.plugin("plugin:new1"), undefined);
});

test("supports selected roles including Manager and locks OAuth URL and auth mode", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  const oauth = find(view, "form");
  assert.equal(field(oauth, "MCP URL").disabled, true);
  assert.equal(field<HTMLSelectElement>(oauth, "Authentication").disabled, true);
  assert.match(oauth.textContent!, /OAuth plugin URL and auth mode cannot be changed after saving/);

  await click(find(view, "button", "+ New plugin"));
  const form = find(view, "form");
  await type(field(form, "Name"), "Local tool");
  await type(field(form, "MCP transport"), "stdio");
  await type(field(form, "Command"), "npx");
  await type(field(form, "Arguments"), "-y\n@acme/mcp");
  await click(find(form, "label", "Selected roles only").querySelector("input")!);
  await click(find(form, "label", /^Manager$/).querySelector("input")!);
  await click(find(form, "label", /^Reviewer$/).querySelector("input")!);
  assert.match(form.textContent!, /Antigravity registers MCP globally on the machine/);
  await click(find(form, "button", "Save"));
  await until(view, () => view.textContent!.includes("Saved"));
  assert.equal(find(view, "[role=status]").textContent, "Saved");
  assert.deepEqual(scenario.plugin("plugin:new1")!.config, { name: "Local tool", auth: { kind: "none" },
    endpoint: { kind: "stdio", command: "npx", args: ["-y", "@acme/mcp"] }, roles: { kind: "selected", roleIds: ["role:manager", "role:reviewer"] } });
});

test("reports rejected login without opening terminal and hides Sign in on offline machines", limit, async t => {
  const scenario = pluginScenario();
  scenario.takeClaudeName();
  const client = await connect(t, scenario);
  const login = loginTerminals();
  const view = await mount(t, client, login.terminals);
  assert.equal([...cell(view, "laptop", "claude").querySelectorAll("button")].map(b => b.textContent).join(), "Check");
  assert.match(find(view, ".plugin-health").textContent!, /Offline machines can sign in once reconnected/);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector(".plugin-health [role=status]"));
  assert.equal(find(view, ".plugin-health [role=status]").textContent, "Claude user configuration already has an MCP registration with this name");
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(login.attached.length, 0);
});

test("allows reusing variable name with different credential file when role scopes do not overlap", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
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
  const view = await mount(t, client);
  const table = find(view, ".plugin-health table");
  const machineCell = (name: string) => find(table, "tbody tr", new RegExp("^" + name)).querySelector("td")!.textContent;
  assert.equal(machineCell("laptop"), "laptop (offline)No Machine Profile selected");
  assert.equal(machineCell("worker"), "worker");
  const check = find<HTMLButtonElement>(cell(view, "laptop", "codex"), "button", "Check");
  assert.equal(check.disabled, false);
});

test("tracks OAuth sign-in per CLI independently", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(view, "button", "Finish & re-check"));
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
  const view = await mount(t, client, login.terminals);
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  const finish = () => find<HTMLButtonElement>(view, "[aria-label='Sign-in terminal'] button", "Finish & re-check");
  assert.equal(finish().disabled, false);
  const release = scenario.control.hold("plugin.login");
  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => requests(scenario, "plugin.login").length === 2);
  assert.equal(finish().disabled, true);
  assert.equal(find<HTMLButtonElement>(view, "[aria-label='Sign-in terminal'] button", "Close terminal").disabled, true);
  assert.match(find(view, "[aria-label='Sign-in terminal']").textContent!, /Sign in to Linear \(claude on worker\)/);
  await act(async () => release());
  await until(view, () => find(view, "[aria-label='Sign-in terminal']").textContent!.includes("codex on worker"));
  await until(view, () => scenario.loginTerminals().length === 1);
  assert.equal(finish().disabled, false);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
  assert.deepEqual(scenario.loginTerminals(), ["worker/t2"]);
  assert.deepEqual(login.attached.map(target => target.hcTerminalId), ["worker/t1", "worker/t2"]);
});

test("closes active login terminal when unmounting PluginPage", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  await act(async () => root.render(<Plugins client={client} terminals={loginTerminals().terminals} />));
  await click(find(cell(container, "worker", "claude"), "button", "Sign in"));
  await until(container, () => scenario.loginTerminals().length === 1);
  await act(async () => root.unmount());
  await scenario.control.until(() => scenario.loginTerminals().length === 0);
  assert.deepEqual(requests(scenario, "plugin.closeLogin"), [{ pluginId: "plugin:linear", machineId: "machine:worker", cli: "claude" }]);
});

test("renders health overview matrix across machines and plugins", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  const overview = find(view, "[aria-label='Health overview'] table");
  assert.deepEqual([...overview.querySelectorAll("thead th")].map(th => th.textContent), ["Machine", "Linear", "Sentry"]);
  const row = (machine: string) => [...find(overview, "tbody tr", new RegExp("^" + machine)).querySelectorAll("td")].map(td => td.textContent);
  assert.deepEqual(row("worker"), ["worker", "claude: Sign in requiredcodex: Not checkedagy: Not checked", "claude: Not checkedcodex: Not checkedagy: Not checked"]);
  assert.deepEqual(row("laptop"), ["laptop (offline)", "claude: Not checkedcodex: Not checkedagy: Not checked", "claude: Not checkedcodex: Not checkedagy: Not checked"]);

  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(view, "button", "Finish & re-check"));
  await until(view, () => cell(view, "worker", "claude").textContent!.startsWith("Signed in"));
  assert.deepEqual([...overview.querySelectorAll("thead th")].map(th => th.textContent), ["Machine", "Linear", "Sentry"]);
  assert.deepEqual(row("worker").slice(0, 2), ["worker", "claude: Signed incodex: Not checkedagy: Not checked"]);
  await click(find(view, "aside button", "Sentry"));
  await click(find(view, "button", "Check all"));
  await until(view, () => find(view, "[role=status]").textContent === "Health checks completed");
  assert.deepEqual(row("worker"), ["worker", "claude: Signed incodex: Not checkedagy: Not checked", "claude: Readycodex: Readyagy: Unsupported on agy"]);
  assert.deepEqual(row("laptop"), ["laptop (offline)", "claude: Not checkedcodex: Not checkedagy: Not checked", "claude: Unconfiguredcodex: Unconfiguredagy: Unsupported on agy"]);
  const loggedInLine = [...find(overview, "tbody tr", /^worker/).querySelectorAll("td div")].find(div => div.textContent === "claude: Signed in")!;
  assert.equal(loggedInLine.className, "health-loggedIn");
});

test("dismisses login panel and reports error when plugin.closeLogin fails", limit, async t => {
  const scenario = pluginScenario();
  const client = await connect(t, scenario);
  const view = await mount(t, client);
  scenario.failCloseLogin("Machine disconnected");
  await click(find(cell(view, "worker", "claude"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(view, "button", "Close terminal"));
  await until(view, () => !!view.querySelector(".plugin-health [role=status]"));
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(find(view, ".plugin-health [role=status]").textContent, "Failed to close login terminal: Machine disconnected");

  await click(find(cell(view, "worker", "codex"), "button", "Sign in"));
  await until(view, () => !!view.querySelector("[aria-label='Sign-in terminal']"));
  await click(find(view, "button", "Finish & re-check"));
  await until(view, () => find(view, ".plugin-health [role=status]").textContent!.startsWith("Re-checked"));
  assert.equal(view.querySelectorAll("[aria-label='Sign-in terminal']").length, 0);
  assert.equal(find(view, ".plugin-health [role=status]").textContent, "Re-checked; Failed to close login terminal: Machine disconnected");
});
