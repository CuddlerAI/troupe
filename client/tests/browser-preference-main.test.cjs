const assert = require("node:assert/strict");
const child = require("node:child_process");
const { EventEmitter } = require("node:events");
const { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } = require("node:fs");
const { homedir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { browserDirectories, checkBrowserPath, detectBrowsers, prepareBrowserPreference, resolveExternalBrowser } = require("../dist/src/browser-preference-main");
const { defaultBrowserPreference } = require("../dist/src/browser-preference-api");

const chrome = { kind: "detected", id: "chrome" };
const app = { mode: "external", externalBrowser: chrome };
const link = "https://example.com/a?x=$(echo)&y=1";
const mail = "mailto:me@example.org";

function fixture(t, platform = "linux") {
  const directory = mkdtempSync(join(__dirname, "browser-test-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const path = join(directory, "userData", "browser-preference.json");
  const opened = [];
  const desktop = {
    platform, directories: [directory],
    openSystem: async url => { opened.push(url); },
    systemName: async () => "Safari.app",
    pick: t.mock.fn(async () => ({ filePaths: [], canceled: true })),
  };
  function start() {
    const mainFrame = {};
    const ipc = new EventEmitter();
    const handlers = new Map();
    ipc.handle = (name, handle) => handlers.set(name, handle);
    const links = prepareBrowserPreference(join(directory, "userData"), desktop);
    links.register({ mainFrame, ipc });
    function call(name, value, senderFrame = mainFrame) {
      const event = { senderFrame };
      const channel = name.includes(":") ? name : "browserPreference:" + name;
      if (handlers.has(channel)) return handlers.get(channel)(event, value);
      assert.ok(ipc.emit(channel, event, value), "Register " + channel);
      return event.returnValue;
    }
    return { call, open: links.openExternalUrl };
  }
  return { directory, path, opened, desktop, start };
}

test("only top-frame preference IPC can read, validate, pick, save, scan or launch", t => {
  const { desktop, opened, directory, start } = fixture(t);
  const { call } = start();
  for (const frame of [{}, null]) {
    for (const method of ["read", "save", "checkPath"]) assert.equal(call(method, defaultBrowserPreference, frame), null);
    for (const method of ["rescan", "pickCustomApp", "board:openExternal", "markdown:openExternal"]) {
      assert.throws(() => call(method, link, frame), /main frame/);
    }
  }
  assert.deepEqual(readdirSync(directory), []);
  assert.equal(desktop.pick.mock.callCount(), 0);
  assert.deepEqual(opened, []);
});

test("atomic 0600 preferences survive restart, ignore corruption and do not change on rejected or failed saves", async t => {
  const { path, directory, start } = fixture(t);
  const { call } = start();
  assert.deepEqual(call("read"), defaultBrowserPreference);
  assert.equal(call("save", app), false);
  assert.equal(call("save", { mode: "built-in", externalBrowser: { kind: "custom", path: "relative" } }), false);
  assert.deepEqual(readdirSync(directory), []);
  const binary = join(directory, "google-chrome");
  writeFileSync(binary, "", { mode: 0o700 });
  await call("rescan");
  assert.equal(call("save", app), true);
  assert.deepEqual(JSON.parse(readFileSync(path)), app);
  assert.equal(statSync(path).mode & 0o777, 0o600);
  assert.deepEqual(start().call("read"), app);
  renameSync(binary, binary + "-removed");
  const split = { ...app, mode: "built-in" };
  assert.equal(call("save", split), true);
  assert.equal((await call("rescan")).available, false);
  assert.deepEqual(call("read"), split);
  writeFileSync(path, "{");
  assert.deepEqual(start().call("read"), defaultBrowserPreference);
  renameSync(path, path + ".bak");
  mkdirSync(path);
  assert.equal(call("save", defaultBrowserPreference), false);
  assert.deepEqual(call("read"), split);
  assert.ok(!readdirSync(join(directory, "userData")).some(entry => entry.endsWith(".tmp")));
});

test("Linux discovery skips unsafe PATH entries and non-executable or directory shadows and deduplicates aliases", async t => {
  const { directory, desktop, start } = fixture(t);
  const other = join(directory, "more");
  mkdirSync(other);
  mkdirSync(join(directory, "firefox"));
  writeFileSync(join(directory, "google-chrome"), "", { mode: 0o600 });
  const env = ["", ".", "relative", directory, other, other].join(":");
  const dirs = browserDirectories("linux", "/home/example", env);
  assert.deepEqual(dirs, [directory, other]);
  for (const bin of ["google-chrome-stable", "chromium-browser", "firefox", "brave-browser", "microsoft-edge", "vivaldi", "zen-browser"]) {
    writeFileSync(join(other, bin), "", { mode: 0o700 });
  }
  writeFileSync(join(directory, "chromium"), "", { mode: 0o700 });
  const scan = await detectBrowsers("linux", dirs);
  assert.deepEqual(scan.map(browser => browser.id).sort(), ["brave", "chrome", "chromium", "edge", "firefox", "vivaldi", "zen"]);
  assert.equal(scan.find(browser => browser.id === "chromium").path, join(directory, "chromium"));
  assert.equal(resolveExternalBrowser(chrome, scan, false).app.path, join(other, "google-chrome-stable"));
  assert.deepEqual(resolveExternalBrowser(chrome, [], false), { kind: "missing", name: "Google Chrome" });
  assert.deepEqual(resolveExternalBrowser({ kind: "custom", path: "/opt/App" }, [], false), { kind: "missing", name: "App" });
  assert.deepEqual(resolveExternalBrowser({ kind: "system" }, [], false), { kind: "system" });
  const { call } = start();
  assert.equal(await call("pickCustomApp"), null);
  assert.deepEqual(desktop.pick.mock.calls[0].arguments[0], { properties: ["openFile"] });
});

test("macOS discovers app bundles in directory order, ignores failed default lookup and picks applications", async t => {
  const { directory, desktop, start } = fixture(t, "darwin");
  assert.deepEqual(browserDirectories("darwin", "/Users/test", ""), ["/Applications", "/System/Applications",
    "/System/Volumes/Preboot/Cryptexes/App/System/Applications", "/Users/test/Applications"]);
  const other = join(directory, "Applications");
  mkdirSync(other);
  desktop.directories.push(other);
  const safari = join(other, "Safari.app");
  mkdirSync(safari);
  mkdirSync(join(other, "Zen.app"));
  writeFileSync(join(directory, "Safari.app"), "");
  assert.equal(checkBrowserPath(other, "darwin"), false);
  assert.equal(checkBrowserPath(join(directory, "Safari.app"), "darwin"), false);
  const { call } = start();
  const result = await call("rescan");
  assert.equal(result.systemName, "Safari");
  assert.deepEqual(result.installed[0], { id: "safari", name: "Safari", shortName: "Safari", path: safari, bundleId: "com.apple.Safari" });
  assert.equal(result.installed[1].id, "zen");
  desktop.systemName = async () => { throw Error("unavailable"); };
  assert.equal((await call("rescan")).systemName, undefined);
  desktop.pick = t.mock.fn(async () => ({ canceled: false, filePaths: [safari] }));
  assert.equal(await call("pickCustomApp"), safari);
  assert.deepEqual(desktop.pick.mock.calls[0].arguments[0], {
    defaultPath: "/Applications", properties: ["openFile"], filters: [{ name: "Applications", extensions: ["app"] }],
  });
});

test("macOS passes separate bundle and app arguments and falls back once on launch failure", async t => {
  const { directory, start, opened } = fixture(t, "darwin");
  const path = join(directory, "My Browser; Test.app");
  mkdirSync(path);
  mkdirSync(join(directory, "Google Chrome.app"));
  let error = null;
  const exec = t.mock.method(child, "execFile", (_bin, _args, _options, done) => done(error));
  const { call } = start();
  await call("rescan");
  assert.equal(call("save", app), true);
  assert.deepEqual(await call("markdown:openExternal", link), { ok: true, usedFallback: false });
  assert.deepEqual(exec.mock.calls[0].arguments.slice(0, 3), ["open", ["-b", "com.google.Chrome", link], { cwd: homedir() }]);
  assert.equal(call("save", { mode: "built-in", externalBrowser: { kind: "custom", path } }), true);
  error = Error("failed");
  assert.deepEqual(await call("board:openExternal", link), { ok: true, usedFallback: true, missingBrowserName: "My Browser; Test" });
  assert.deepEqual(exec.mock.calls[1].arguments.slice(0, 3), ["open", ["-a", path, link], { cwd: homedir() }]);
  assert.deepEqual(opened, [link]);
});

test("Linux launch detaches after spawn, retains no Worktree handles and handles async errors and missing executables", async t => {
  const { directory, start, desktop, opened } = fixture(t);
  const path = join(directory, "browser with spaces");
  writeFileSync(path, "", { mode: 0o700 });
  const proc = Object.assign(new EventEmitter(), { unref: t.mock.fn() });
  const spawn = t.mock.method(child, "spawn", () => proc);
  const { call, open } = start();
  const custom = { kind: "custom", path, name: "Preview" };
  assert.equal(call("checkPath", path), true);
  assert.equal(call("save", { mode: "built-in", externalBrowser: custom }), true);
  const pending = open(link);
  assert.equal(proc.unref.mock.callCount(), 0);
  proc.emit("spawn");
  assert.deepEqual(await pending, { ok: true, usedFallback: false });
  assert.equal(proc.unref.mock.callCount(), 1);
  assert.deepEqual(spawn.mock.calls[0].arguments, [path, [link], { detached: true, cwd: homedir(), stdio: "ignore" }]);
  const failing = open(link);
  proc.emit("error", Error("EACCES"));
  const fallback = { ok: true, usedFallback: true, missingBrowserName: "Preview" };
  assert.deepEqual(await failing, fallback);
  chmodSync(path, 0o600);
  assert.equal(call("checkPath", path), false);
  assert.equal((await call("rescan")).available, false);
  assert.deepEqual(await open(link), fallback);
  assert.deepEqual(await call("markdown:openExternal", mail), { ok: true, usedFallback: false });
  assert.equal(spawn.mock.callCount(), 2);
  assert.deepEqual(opened, [link, link, mail]);
  desktop.openSystem = async () => { throw Error("failed"); };
  assert.deepEqual(await open(link), { ...fallback, ok: false, error: "The system could not open the link." });
});

test("unsafe URLs cause no side effects and board restrictions survive the unified launcher", async t => {
  const { directory, start, opened } = fixture(t);
  const { call, open } = start();
  for (const value of ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,test", "https://a\n-b", null]) {
    assert.equal((await open(value)).ok, false);
  }
  for (const value of [mail, "http://example.com/", "https://localhost/", "https://user@example.com/"]) {
    assert.equal((await call("board:openExternal", value)).ok, false);
  }
  assert.deepEqual(opened, []);
  await open(link);
  const path = join(directory, "google-chrome");
  writeFileSync(path, "", { mode: 0o700 });
  await call("rescan");
  call("save", app);
  rmSync(path);
  assert.deepEqual(await open(link), { ok: true, usedFallback: true, missingBrowserName: "Google Chrome" });
  assert.deepEqual(opened, [link, link]);
});
