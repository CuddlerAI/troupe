const { app, BrowserWindow, session, WebContentsView } = require("electron");
const { realpathSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { basename, dirname, join } = require("node:path");
const { registerBrowser } = require("../../dist/src/browser-main");
const { ControlProfiles } = require("../../dist/src/control-profiles-main");
const { profileIpc } = require("../../dist/src/control-profile-ipc");
const { sessionScenario } = require("../../dist/tests/session-scenario");
const { pane } = require("../../dist/tests/terminal-scenario");

const data = app.commandLine.getSwitchValue("user-data-dir");
if (dirname(data) !== tmpdir() || !/^troupe-browser-[a-zA-Z0-9]{6}$/.test(basename(data))) {
  throw Error("Run verify.cjs to create a dedicated temporary browser profile.");
}
const local = "http://127.0.0.1:" + app.commandLine.getSwitchValue("fixture-port");
const links = process.platform === "darwin" ? [
  ["report", "Example", "https://example.com/"],
  ["ticket", "Linear", "https://linear.app/"],
  ["ticket", "ENG-108", "https://linear.app/workspace/issue/ENG-108"],
  ["pr", "GitHub", "https://github.com/electron/electron/pull/44367"],
  ["pr", "GitLab", "https://gitlab.com/gitlab-org/gitlab/-/merge_requests/1"],
] : [
  ["report", "Example", local + "/report"],
  ["ticket", "Local ticket", local + "/ticket"],
];

if (process.platform === "darwin") app.setActivationPolicy("accessory");
app.whenReady().then(async () => {
  if (realpathSync(app.getPath("userData")) !== realpathSync(data)) throw Error("Unexpected browser profile");
  app.setPath("downloads", data);
  const win = new BrowserWindow({ title: "Troupe browser acceptance", width: 1320, height: 840,
    show: false, skipTaskbar: true,
    webPreferences: { preload: join(__dirname, "../../dist/preload.js"), sandbox: true, contextIsolation: true, backgroundThrottling: false } });
  win.on("page-title-updated", event => event.preventDefault());
  const profiles = new ControlProfiles(data, {});
  const external = [];
  const browser = registerBrowser(win, () => profiles.getState().scope, {
    app, session, WebContentsView, shell: { openExternal: async url => { external.push(url); } },
  });
  profileIpc(win.webContents, profiles, browser.reset);
  const scenario = sessionScenario();
  scenario.start();
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
  const sessionId = "session:demo", at = "2026-12-08T12:00:00Z";
  scenario.control.setBoard(sessionId, {
    items: [{ itemId: "linked", sessionId, position: 0, title: "Evidence pages", state: "inProgress", version: 1,
      meta: {}, createdAt: at, updatedAt: at,
      links: links.map(([kind, label, url]) => ({ kind, label, provider: new URL(url).host, externalId: label, url })) }],
    events: [{ sessionId, rev: "1", kind: "itemCreated", title: "Evidence pages", inputs: [], outputs: [], recordedAt: at }],
  });
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "cli-profile:dev", config: { name: "Developer", cli: "codex", model: "dev", flags: [] } },
  } } });
  const pipes = new Map();
  const owner = win.webContents;
  owner.ipc.on("control:open", (_e, id) => pipes.set(id, scenario.control.open(
    bytes => owner.send("control:data", id, bytes), reason => owner.send("control:end", id, reason))));
  owner.ipc.on("control:write", (_e, id, bytes) => pipes.get(id)?.write(bytes));
  owner.ipc.on("control:close", (_e, id) => { pipes.get(id)?.close(); pipes.delete(id); });
  owner.ipc.handle("window:isFullScreen", () => false);
  owner.ipc.handle("machine:localName", () => "Fixture Mac");
  owner.ipc.handle("machine:localHc", () => ({ supported: true, version: "0.1.22" }));
  win.show();
  global.fixture = { win, profiles, external };
  await win.loadFile(join(__dirname, "../../dist/index.html"));
});
