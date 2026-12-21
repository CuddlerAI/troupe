import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { EventEmitter, once } from "node:events";
import { mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { createServer, type ServerResponse } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { DesktopUpdater } from "../src/desktop-updater";
import { registerDesktopUpdater, type UpdateHandler } from "../src/desktop-updater-main";
import type { DesktopUpdateState } from "../src/desktop-updater-api";

const dmg = Buffer.from("Troupe installer bytes");
const digest = createHash("sha256").update(dmg).digest("hex");
const latest = "/releases/latest/download/release-manifest.json";
function release(version = "1.10.0", channel = "stable") {
  const asset = (filename: string) => ({ filename, sha256: digest, size: dmg.length });
  const targets = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-apple-darwin"];
  return {
    version, channel, tag: "v" + version, publishedAt: "2026-12-15T17:00:00Z", notes: "Improved task navigation.",
    contractVersion: "sha256:0123456789abcdef",
    desktop: { "darwin-arm64": asset("Troupe-" + version + "-darwin-arm64.dmg"), "darwin-x64": asset("Troupe-" + version + "-darwin-x64.dmg") },
    trp: Object.fromEntries(targets.map(target => [target, asset("trp-" + target)])),
  };
}

async function fixture(t: TestContext) {
  const directory = await mkdtemp(join(tmpdir(), "desktop-update-"));
  const requests: string[] = [];
  const remote = {
    manifest: release(),
    serve(path: string, res: ServerResponse) {
      res.end(path.endsWith(".json") ? JSON.stringify(remote.manifest) : dmg);
    },
  };
  const server = createServer((req, res) => {
    requests.push(req.url!);
    remote.serve(req.url!, res);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const baseUrl = "http://127.0.0.1:" + address.port + "/releases";
  const instances: DesktopUpdater[] = [];
  const make = (options = {}) => {
    const updater = new DesktopUpdater({ currentVersion: "1.9.0", platform: "darwin-arm64", directory, baseUrl, ...options });
    instances.push(updater);
    return updater;
  };
  t.after(async () => {
    await Promise.all(instances.map(instance => instance.dispose()));
    server.closeAllConnections();
    server.close();
    await rm(directory, { recursive: true, force: true });
  });
  const files = async () => (await readdir(directory, { recursive: true })).filter(name => /\.(part|dmg)$/.test(name));
  return { updater: make(), remote, requests, directory, make, files, server, baseUrl };
}

test("latest selects stable versions by SemVer and the native DMG, ignoring same, older and preview releases", async t => {
  const { updater, remote, requests, make, baseUrl } = await fixture(t);
  const state = await updater.checkForUpdates();
  assert.equal(state.status, "available");
  assert.equal(state.currentVersion, "1.9.0");
  assert.ok(state.lastCheckedAt);
  assert.equal(state.update?.asset.filename, "Troupe-1.10.0-darwin-arm64.dmg");
  assert.equal(state.update?.downloadUrl, baseUrl + "/download/v1.10.0/Troupe-1.10.0-darwin-arm64.dmg");
  assert.equal(state.update?.releaseUrl, "https://github.com/CuddlerAI/troupe/releases/tag/v1.10.0");
  assert.deepEqual(requests, [latest]);
  const intel = await make({ platform: "darwin-x64" }).checkForUpdates();
  assert.equal(intel.update?.asset.filename, "Troupe-1.10.0-darwin-x64.dmg");
  for (const manifest of [release("1.9.0"), release("1.8.1"), release("2.0.0-rc.1", "rc"), release("3.0.0-beta.1"), release("2.0.0", "preview")]) {
    remote.manifest = manifest;
    const result = await updater.checkForUpdates({ manual: true });
    assert.equal(result.status, "upToDate");
    assert.equal(result.update, undefined);
  }
});

test("the default checks GitHub latest and follows only HTTPS release asset redirects", async t => {
  const { make } = await fixture(t);
  const service = make({ baseUrl: undefined });
  const requests: string[] = [];
  const base = "https://github.com/CuddlerAI/troupe/releases";
  const tag = "trp-nightly-0123456789ab";
  const manifest = { ...release("1.10.0", "nightly"), tag };
  t.mock.method(globalThis, "fetch", async (url: string, options: RequestInit) => {
    assert.equal(options.redirect, "manual");
    requests.push(url);
    if (url.includes("/latest/")) return Response.redirect("https://example.org/latest.json");
    if (url.endsWith("latest.json")) return Response.json(release());
    if (url.endsWith(".dmg")) return Response.redirect("http://localhost/installer.dmg");
    return Response.json(manifest);
  });
  const result = await service.checkForUpdates();
  assert.equal(result.update?.releaseUrl, base + "/tag/v1.10.0");
  assert.deepEqual(requests, [base + "/latest/download/release-manifest.json", "https://example.org/latest.json"]);
  assert.match((await service.downloadUpdate()).error!, /HTTPS/);
  assert.equal(requests.length, 3);
  assert.equal((await service.checkForUpdates({ targetTag: tag })).update?.tag, tag);
  assert.equal(requests.at(-1), base + "/download/" + tag + "/release-manifest.json");
  assert.equal((await service.downloadUpdate({ targetTag: "" })).status, "error");
  assert.equal(requests.length, 4);
});

test("targetTag uses the requested release even for older previews, pins the manifest and downloads without a prior check", async t => {
  const { remote, updater, requests } = await fixture(t);
  remote.manifest = release("1.8.0-rc.1", "rc");
  const targetTag = remote.manifest.tag;
  assert.equal((await updater.downloadUpdate({ targetTag })).status, "downloaded");
  assert.deepEqual(requests, ["/releases/download/v1.8.0-rc.1/release-manifest.json", "/releases/download/v1.8.0-rc.1/Troupe-1.8.0-rc.1-darwin-arm64.dmg"]);
  const other = await updater.checkForUpdates({ manual: true, targetTag: "v1.9.0" });
  assert.equal(other.status, "error");
  assert.equal(other.installerPath, undefined);
  for (const tag of ["../v1.0.0", "v1.0.0+build", "v1.0", "latest", ""]) {
    assert.equal((await updater.checkForUpdates({ manual: true, targetTag: tag })).status, "error");
  }
  assert.equal(requests.length, 3);
});

test("malformed manifests and unsafe names are rejected before any files are created", async t => {
  const { remote, updater, files } = await fixture(t);
  for (const change of [
    { filename: "../broken.dmg" }, { filename: "sub/a.dmg" }, { filename: "sub\\a.dmg" }, { filename: "a..b.dmg" },
    { filename: "update.app" }, { sha256: "bad" }, { size: 0 }, { size: 1.2 },
  ]) {
    remote.manifest = release();
    Object.assign(remote.manifest.desktop["darwin-arm64"], change);
    assert.equal((await updater.checkForUpdates({ manual: true })).status, "error");
  }
  for (const invalid of [release("1.10.0+meta"), release("v1.10.0"), release("01.10.0"), { ...release(), tag: "v1.9.1" },
    { ...release(), trp: {} }, { ...release(), publishedAt: "2026-02-31T17:00:00Z" }, { ...release(), contractVersion: "?" }, { ...release(), notes: " " }]) {
    remote.manifest = invalid;
    assert.equal((await updater.checkForUpdates({ manual: true })).status, "error");
  }
  assert.deepEqual(await files(), []);
});

test("only explicitly configured loopback HTTP is accepted, including on redirects", async t => {
  const { make, updater, remote, requests, baseUrl } = await fixture(t);
  for (const url of ["file:///a", "http://127.1", "http://example.org", "http://localhost.example.org", "https://name@example.org"]) {
    const state = await make({ baseUrl: url }).checkForUpdates({ manual: true });
    assert.match(state.error!, /HTTPS/i);
  }
  assert.equal(requests.length, 0);
  remote.serve = (_path, res) => { res.writeHead(302, { location: "http://example.org/data" }).end(); };
  assert.match((await updater.checkForUpdates({ manual: true })).error!, /HTTPS/i);
  remote.serve = (path, res) => {
    if (path === latest) res.writeHead(302, { location: baseUrl + "/real.json" }).end();
    else res.end(JSON.stringify(release()));
  };
  assert.equal((await updater.checkForUpdates()).status, "available");
  assert.equal(requests.at(-1), "/releases/real.json");
  assert.equal((await make({ currentVersion: "1.0.0+custom" }).checkForUpdates({ manual: true })).status, "error");
  assert.equal((await make({ platform: "linux-x64" }).checkForUpdates({ manual: true })).status, "error");
});

test("network errors and timeouts are silent in the background and actionable on manual checks", { timeout: 6000 }, async t => {
  const { remote, make, updater } = await fixture(t);
  for (const reply of [(_path: string, res: ServerResponse) => { res.writeHead(503).end(); }, () => {}]) {
    remote.serve = reply;
    const service = make({ checkTimeoutMs: 100 });
    const silent = await service.checkForUpdates();
    assert.equal(silent.status, "idle");
    assert.equal(silent.error, undefined);
    const manual = await service.checkForUpdates({ manual: true });
    assert.equal(manual.status, "error");
    assert.match(manual.error!, /503|timed out/i);
    assert.equal(manual.manualCheck, true);
  }
  remote.serve = (_path, res) => { res.destroy(); };
  assert.equal((await updater.checkForUpdates()).status, "idle");
  assert.match((await updater.checkForUpdates({ manual: true })).error!, /connect|network/i);
});

function pauseDownload(remote: Awaited<ReturnType<typeof fixture>>["remote"], updater: DesktopUpdater) {
  let finish: () => void;
  remote.serve = (_path, res) => {
    finish = () => res.end(dmg.subarray(4));
    res.write(dmg.subarray(0, 4));
  };
  const partial = new Promise<void>(resolve => {
    const stop = updater.subscribe(state => {
      if (state.progress?.receivedBytes === 4) {
        stop();
        resolve();
      }
    });
  });
  return { partial, finish: () => finish() };
}

test("streaming reports real bytes, coalesces downloads, commits only after verification and reuses a valid offline cache", { timeout: 7000 }, async t => {
  const { updater, files, requests, remote, server } = await fixture(t);
  await updater.checkForUpdates();
  const { partial, finish } = pauseDownload(remote, updater);
  const first = updater.downloadUpdate();
  const duplicate = updater.downloadUpdate();
  await partial;
  assert.equal(updater.getState().status, "downloading");
  assert.deepEqual(updater.getState().progress, { receivedBytes: 4, totalBytes: dmg.length, percent: Math.floor(400 / dmg.length) });
  const pending = await files();
  assert.equal(pending.length, 1);
  assert.match(pending[0], /\.part$/);
  finish();
  const ready = await first;
  assert.equal((await duplicate).status, "downloaded");
  assert.equal(ready.status, "downloaded");
  assert.deepEqual(await readFile(ready.installerPath!), dmg);
  assert.equal((await files()).length, 1);
  assert.equal(requests.length, 2);
  server.closeAllConnections();
  server.close();
  assert.equal((await updater.downloadUpdate()).installerPath, ready.installerPath);
  await writeFile(ready.installerPath!, Buffer.alloc(dmg.length));
  assert.equal((await updater.downloadUpdate()).status, "error");
});

test("implicit and explicit downloads of the same release share one operation", { timeout: 6000 }, async t => {
  const { updater, remote, requests } = await fixture(t);
  const { tag: targetTag } = remote.manifest;
  await updater.checkForUpdates();
  const first = updater.downloadUpdate();
  const second = updater.downloadUpdate({ targetTag });
  const [a, b] = await Promise.all([first, second]);
  assert.equal(a.status, "downloaded");
  assert.equal(a, b);
  assert.equal(await updater.checkForUpdates(), a);
  assert.equal(requests.length, 2);
});

test("silent and manual checks keep a verified download visible until a newer release arrives", { timeout: 6000 }, async t => {
  const { updater, remote, requests } = await fixture(t);
  const ready = await updater.downloadUpdate();
  assert.equal(ready.status, "downloaded");
  const events: DesktopUpdateState[] = [];
  updater.subscribe(state => events.push(state));
  for (const manual of [false, true]) {
    const state = await updater.checkForUpdates({ manual });
    assert.equal(state.status, "downloaded");
    assert.equal(state.installerPath, ready.installerPath);
    assert.deepEqual(state.update, ready.update);
    assert.ok(events.every(event => event.status === "downloaded" && event.update && event.installerPath === ready.installerPath));
  }
  assert.equal(requests.filter(path => path === latest).length, 3);
  for (const version of ["1.9.0", "1.9.5"]) {
    remote.manifest = release(version);
    assert.equal((await updater.checkForUpdates()).installerPath, ready.installerPath);
  }
  remote.manifest = release("2.0.0");
  const newer = await updater.checkForUpdates();
  assert.equal(newer.status, "available");
  assert.equal(newer.update.version, "2.0.0");
  assert.equal(newer.installerPath, undefined);
  assert.ok(events.every(event => event.update));
});

test("silent checks retain known releases on HTTP errors, timeouts and disconnects", { timeout: 8000 }, async t => {
  const { make, remote, requests } = await fixture(t);
  const serve = remote.serve;
  for (const status of ["available", "downloaded"]) {
    remote.serve = serve;
    const service = make({ checkTimeoutMs: 250 });
    const before = status === "available" ? await service.checkForUpdates() : await service.downloadUpdate();
    assert.equal(before.status, status);
    const events: DesktopUpdateState[] = [];
    service.subscribe(state => events.push(state));
    for (const fail of [(_path: string, res: ServerResponse) => { res.writeHead(503).end(); },
      () => {}, (_path: string, res: ServerResponse) => { res.destroy(); }]) {
      remote.serve = fail;
      const count = requests.length;
      assert.deepEqual(await service.checkForUpdates(), before);
      assert.equal(requests.length, count + 1);
      assert.deepEqual(events, []);
    }
  }
});

test("matching release checks revalidate the file, digest and size before retaining downloaded", { timeout: 6000 }, async t => {
  const { updater, remote } = await fixture(t);
  for (const change of ["file", "digest", "size"]) {
    remote.manifest = release();
    await updater.checkForUpdates({ manual: true });
    const ready = await updater.downloadUpdate();
    assert.equal(ready.status, "downloaded");
    const asset = remote.manifest.desktop["darwin-arm64"];
    if (change === "file") await writeFile(ready.installerPath, Buffer.alloc(dmg.length));
    if (change === "digest") asset.sha256 = "0".repeat(64);
    if (change === "size") asset.size++;
    const state = await updater.checkForUpdates();
    assert.equal(state.status, "available");
    assert.equal(state.installerPath, undefined);
    assert.deepEqual(state.update.asset, asset);
  }
});

for (const failure of ["digest", "truncated", "excess", "interrupted"]) {
  test(failure + " downloads never become installers and remove temporary data", { timeout: 6000 }, async t => {
    const { updater, remote, files } = await fixture(t);
    await updater.checkForUpdates();
    remote.serve = (_path, res) => {
      if (failure === "interrupted") {
        res.write(dmg.subarray(0, 4));
        setImmediate(() => res.destroy());
      } else res.end(failure === "digest" ? Buffer.alloc(dmg.length) : failure === "truncated" ? dmg.subarray(1) : Buffer.concat([dmg, dmg]));
    };
    const state = await updater.downloadUpdate();
    assert.equal(state.status, "error");
    assert.match(state.error!, failure === "digest" ? /SHA-256/ : failure === "interrupted" ? /network|interrupt|connect/i : /size/i);
    assert.equal(state.installerPath, undefined);
    assert.equal(state.progress, undefined);
    assert.equal(state.update?.tag, "v1.10.0");
    assert.deepEqual(await files(), []);
    remote.serve = (_path, res) => { res.end(dmg); };
    assert.equal((await updater.downloadUpdate()).status, "downloaded");
  });
}

for (const action of ["cancel", "check", "dispose"]) {
  test(action + " aborts a partial download and its late completion cannot publish a file or progress", { timeout: 7000 }, async t => {
    const { updater, remote, files } = await fixture(t);
    await updater.checkForUpdates();
    const { partial, finish } = pauseDownload(remote, updater);
    const download = updater.downloadUpdate();
    await partial;
    const events: DesktopUpdateState[] = [];
    updater.subscribe(state => events.push(state));
    remote.serve = (_path, res) => { res.end(JSON.stringify(release("2.0.0"))); };
    if (action === "check") await updater.checkForUpdates({ manual: true });
    else if (action === "dispose") await updater.dispose();
    else await updater.cancelDownload();
    assert.deepEqual(await files(), []);
    finish();
    await download;
    if (action === "dispose") {
      assert.equal(events.length, 0);
      assert.equal(updater.getState().status, "idle");
    }
    else {
      assert.equal(updater.getState().status, "available");
      assert.equal(updater.getState().update?.version, action === "check" ? "2.0.0" : "1.10.0");
      assert.equal(updater.getState().progress, undefined);
    }
    assert.ok(events.every(state => !state.installerPath && !state.progress));
  });
}

test("a targeted check supersedes a slow latest check and concurrent checks only read once", { timeout: 6000 }, async t => {
  const { updater, remote, requests } = await fixture(t);
  let releaseSlow!: () => void;
  const pending = new Promise<void>(resolve => {
    remote.serve = (path, res) => {
      if (path !== latest) return void res.end(JSON.stringify(release("3.0.0")));
      releaseSlow = () => res.end(JSON.stringify(release()));
      resolve();
    };
  });
  const first = updater.checkForUpdates();
  const duplicate = updater.checkForUpdates();
  await pending;
  const current = await updater.checkForUpdates({ targetTag: "v3.0.0" });
  releaseSlow();
  await Promise.all([first, duplicate]);
  assert.equal(requests.length, 2);
  assert.equal(current.update?.version, "3.0.0");
  assert.deepEqual(updater.getState(), current);
});

test("the download directory cannot be redirected by a symlink", async t => {
  const { updater, directory } = await fixture(t);
  await updater.checkForUpdates();
  const redirected = await mkdtemp(join(directory, "redirected-"));
  await symlink(redirected, join(directory, "updates"));
  assert.equal((await updater.downloadUpdate()).status, "error");
  assert.deepEqual(await readdir(redirected), []);
});

function ipcFixture(t: TestContext, updater: DesktopUpdater) {
  const handlers = new Map<string, UpdateHandler>();
  const view = Object.assign(new EventEmitter(), {
    ipc: {
      handle(name: string, listener: UpdateHandler) { handlers.set(name, listener); },
      removeHandler(name: string) { handlers.delete(name); },
    },
    send: t.mock.fn(), isDestroyed: () => false, mainFrame: {},
  });
  const opened: string[] = [];
  registerDesktopUpdater(view, updater, {
    async openExternal(url) { opened.push(url); },
    async openPath(file) { opened.push(file); return ""; },
    showItemInFolder(file) { opened.push(file); },
  });
  t.after(() => { view.emit("destroyed"); });
  const invoke = (name: string, input?: unknown) => handlers.get("updater:" + name)!({ senderFrame: view.mainFrame }, input);
  return { view, handlers, opened, invoke };
}

const sixHours = 6 * 60 * 60 * 1000;

test("window load starts one silent check, repeats after six hours and stops on destruction", { timeout: 6000 }, async t => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const { updater, requests } = await fixture(t);
  const checks = t.mock.method(updater, "checkForUpdates");
  const { view } = ipcFixture(t, updater);
  assert.equal(checks.mock.callCount(), 0);
  view.emit("did-finish-load");
  view.emit("did-finish-load");
  await checks.mock.calls[0].result;
  assert.equal(updater.getState().manualCheck, false);
  t.mock.timers.tick(sixHours - 1);
  assert.equal(checks.mock.callCount(), 1);
  t.mock.timers.tick(1);
  await checks.mock.calls[1].result;
  assert.deepEqual(requests, [latest, latest]);
  view.emit("destroyed");
  t.mock.timers.tick(sixHours);
  assert.equal(checks.mock.callCount(), 2);
});

test("the six-hour timer cannot interrupt openInstaller verification", { timeout: 6000 }, async t => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const { updater, requests } = await fixture(t);
  const { view, invoke, opened } = ipcFixture(t, updater);
  view.emit("did-finish-load");
  await updater.checkForUpdates();
  const ready = await updater.downloadUpdate();
  assert.equal(ready.status, "downloaded");
  const opening = invoke("openInstaller");
  t.mock.timers.tick(sixHours);
  await opening;
  assert.deepEqual(opened, [ready.installerPath]);
  assert.equal(updater.getState(), ready);
  assert.equal(requests.length, 2);
});

test("a silent check already in flight cannot replace an installer while it is being opened", { timeout: 6000 }, async t => {
  const { updater, remote } = await fixture(t);
  const ready = await updater.downloadUpdate();
  assert.equal(ready.status, "downloaded");
  let finish!: () => void;
  const pending = new Promise<void>(resolve => {
    remote.serve = (_path, res) => {
      finish = () => res.end(JSON.stringify(release("2.0.0")));
      resolve();
    };
  });
  const refresh = updater.checkForUpdates();
  await pending;
  await updater.useInstaller(async file => {
    assert.equal(file, ready.installerPath);
    finish();
    await refresh;
    assert.equal(updater.getState(), ready);
  });
});

test("background requests skip pending manual checks and partial downloads", { timeout: 6000 }, async t => {
  const { updater, remote, requests } = await fixture(t);
  const serve = remote.serve;
  let finishCheck!: () => void;
  const pending = new Promise<void>(resolve => {
    remote.serve = (_path, res) => {
      finishCheck = () => res.end(JSON.stringify(release()));
      remote.serve = serve;
      resolve();
    };
  });
  const checking = updater.checkForUpdates({ manual: true });
  await pending;
  const duringCheck = updater.getState();
  assert.equal(await updater.checkForUpdates(), duringCheck);
  finishCheck();
  assert.equal((await checking).manualCheck, true);
  const { partial, finish } = pauseDownload(remote, updater);
  const download = updater.downloadUpdate();
  await partial;
  remote.serve = serve;
  const duringDownload = updater.getState();
  assert.equal(await updater.checkForUpdates(), duringDownload);
  assert.equal(await updater.checkForUpdates({ targetTag: "v1.11.0-rc.1" }), duringDownload,
    "a compatible control upgrade must not interrupt an installer download");
  finish();
  assert.equal((await download).status, "downloaded");
  assert.equal(requests.length, 2);
});

test("silent latest checks leave explicit target tags pinned until a manual latest check", { timeout: 6000 }, async t => {
  const { updater, remote, requests } = await fixture(t);
  for (const via of ["check", "download"]) {
    remote.manifest = release("1.8.0-rc.1", "rc");
    const options = { targetTag: remote.manifest.tag };
    const pinned = via === "check" ? await updater.checkForUpdates(options) : await updater.downloadUpdate(options);
    assert.equal(pinned.status, via === "check" ? "available" : "downloaded");
    const count = requests.length;
    remote.manifest = release("2.0.0");
    assert.equal(await updater.checkForUpdates(), pinned);
    assert.equal(requests.length, count);
    assert.equal((await updater.checkForUpdates({ manual: true })).update?.version, "2.0.0");
    assert.equal(requests.at(-1), latest);
  }
});

test("desktop IPC rejects invalid installer and release options before calling the shell", async t => {
  const { updater } = await fixture(t);
  const { opened, invoke } = ipcFixture(t, updater);
  assert.equal((await updater.downloadUpdate()).status, "downloaded");
  for (const method of ["openInstaller", "revealInstaller", "openReleasePage"]) {
    for (const input of [null, "/arbitrary.dmg", [], { targetTag: 123 }]) {
      await assert.rejects(invoke(method, input), { message: "Invalid update options." }, method);
    }
  }
  assert.deepEqual(opened, []);
});

test("desktop IPC only accepts the main frame, rechecks the cached DMG and uses the recorded path and URL", async t => {
  const { updater } = await fixture(t);
  const { view, handlers, opened, invoke } = ipcFixture(t, updater);
  for (const handler of handlers.values()) await assert.rejects(handler({ senderFrame: {} }), /main frame/);
  await assert.rejects(invoke("downloadUpdate", { targetTag: 5 }), /options/);
  await assert.rejects(invoke("openInstaller"));
  await invoke("checkForUpdates", { manual: true });
  await invoke("downloadUpdate");
  const file = updater.getState().installerPath!;
  await invoke("openInstaller");
  await invoke("revealInstaller");
  await invoke("openReleasePage");
  assert.deepEqual(opened, [file, file, updater.getState().update!.releaseUrl]);
  await writeFile(file, Buffer.alloc(dmg.length));
  await assert.rejects(invoke("openInstaller"));
  await assert.rejects(invoke("revealInstaller"));
  assert.equal(opened.length, 3);
  view.emit("destroyed");
  assert.equal(handlers.size, 0);
});

test("a manual change of release invalidates an in-flight installer open even when the file is valid", async t => {
  const { updater, remote } = await fixture(t);
  const { opened, invoke } = ipcFixture(t, updater);
  await invoke("downloadUpdate");
  const opening = invoke("openInstaller");
  remote.manifest = release("2.0.0");
  const checking = invoke("checkForUpdates", { manual: true });
  await assert.rejects(opening, /changed/);
  await checking;
  assert.equal(updater.getState().status, "available");
  assert.deepEqual(opened, []);
});

test("targeted downloads supersede concurrent use of a previous installer", { timeout: 6000 }, async t => {
  const { updater, remote } = await fixture(t);
  const ready = await updater.downloadUpdate();
  assert.equal(ready.status, "downloaded");
  let finish!: () => void;
  const manifest = new Promise<void>(resolve => {
    remote.serve = (path, res) => {
      if (!path.endsWith(".json")) return void res.end(dmg);
      finish = () => res.end(JSON.stringify(release("2.0.0")));
      resolve();
    };
  });
  const targetTag = "v2.0.0";
  const download = updater.downloadUpdate({ targetTag });
  await manifest;
  await updater.useInstaller(async file => {
    assert.equal(file, ready.installerPath);
    finish();
    const next = await download;
    assert.equal(next.status, "downloaded");
    assert.equal(next.update.tag, targetTag);
    assert.notEqual(next.installerPath, file);
  });
});

test("required release actions refuse stale installers and allow the target page before a download", async t => {
  const { updater } = await fixture(t);
  const { opened, invoke } = ipcFixture(t, updater);
  const target = { targetTag: "v2.0.0" };
  await invoke("openReleasePage", target);
  await assert.rejects(invoke("openReleasePage", { targetTag: "../other" }), /tag/);
  await updater.downloadUpdate();
  await assert.rejects(invoke("openInstaller", target), /changed/);
  await assert.rejects(invoke("revealInstaller", target), /changed/);
  assert.deepEqual(opened, ["https://github.com/CuddlerAI/troupe/releases/tag/v2.0.0"]);
});
