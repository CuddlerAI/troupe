import assert from "node:assert/strict";
import childProcess, { type SpawnOptions } from "node:child_process";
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

const releaseRepo = "Example_1/desktop.test-2";
const github = "https://github.com/" + releaseRepo + "/releases";
const preview = release("1.10.0-preview.20261226030347.2", "preview");

test("the configured release repository serves the target page, manifest and installer", async t => {
  const { make } = await fixture(t);
  const updater = make({ baseUrl: undefined, releaseRepo });
  const requests: string[] = [];
  t.mock.method(globalThis, "fetch", async (url: string) => {
    requests.push(url);
    return url.endsWith(".dmg") ? new Response(dmg) : Response.json(preview);
  });
  const targetTag = preview.tag;
  const page = github + "/tag/" + targetTag;
  assert.equal(updater.releasePage(targetTag), page);
  const result = await updater.downloadUpdate({ targetTag });
  assert.equal(result.status, "downloaded");
  assert.equal(updater.releasePage(), page);
  const prefix = github + "/download/" + targetTag + "/";
  assert.deepEqual(requests, [prefix + "release-manifest.json", prefix + preview.desktop["darwin-arm64"].filename]);
  for (const repo of ["./b", "a/.", "/b", "a/", "a/b/c", "a..b/c", "a/b?name", "a/b\n", "a/é"]) {
    const invalid = make({ baseUrl: undefined, releaseRepo: repo });
    assert.throws(() => invalid.releasePage(targetTag), /repository/i);
    assert.match((await invalid.checkForUpdates({ manual: true })).error!, /repository/i);
  }
  assert.equal(requests.length, 2);
});

function mockGh(t: TestContext, directory: string, ...scripts: (string | undefined)[]) {
  const calls: { file: string; args: string[]; child: childProcess.ChildProcess }[] = [];
  const spawn = childProcess.spawn;
  t.mock.method(childProcess, "spawn", (file: string, args: string[], options: SpawnOptions) => {
    assert.equal(options.env?.GH_PROMPT_DISABLED, "1");
    assert.deepEqual(options.stdio, ["ignore", "pipe", "pipe"]);
    const script = scripts.shift();
    const child = script === undefined ? spawn(join(directory, "missing-gh"), [], options)
      : spawn(process.execPath, ["-e", script], options);
    calls.push({ file, args, child });
    return child;
  });
  return calls;
}

function stdout(value: string) {
  return 'process.stdout.write(' + JSON.stringify(value) + ');';
}

function ghError(message: string) {
  return 'process.stderr.write(' + JSON.stringify(message) + '); process.exitCode = 1;';
}

function githubStatus(t: TestContext, status: number) {
  const requests: string[] = [];
  t.mock.method(globalThis, "fetch", async (url: string) => {
    requests.push(url);
    return new Response(null, { status });
  });
  return requests;
}

test("GitHub 404 streams the manifest and DMG through gh and reuses the authenticated source", async t => {
  const { make, directory } = await fixture(t);
  const updater = make({ releaseRepo, baseUrl: undefined });
  const requests = githubStatus(t, 404);
  const calls = mockGh(t, directory, stdout(JSON.stringify(preview)), stdout(dmg.toString()));
  const targetTag = preview.tag;
  const found = await updater.checkForUpdates({ manual: true, targetTag });
  assert.equal(found.status, "available", found.error);
  const ready = await updater.downloadUpdate();
  assert.equal(ready.status, "downloaded", ready.error);
  assert.deepEqual(await readFile(ready.installerPath), dmg);
  assert.deepEqual(requests, [github + "/download/" + targetTag + "/release-manifest.json"]);
  assert.deepEqual(calls.map(call => call.args), ["release-manifest.json", preview.desktop["darwin-arm64"].filename].map(file =>
    ["release", "download", targetTag, "--repo", releaseRepo, "--pattern", file, "--output", "-"]));
});

test("GitHub 401 tries gh on PATH, absolute HOME and system paths only on ENOENT", async t => {
  const { make, directory } = await fixture(t);
  const home = process.env.HOME;
  t.after(() => {
    if (home === undefined) delete process.env.HOME;
    else process.env.HOME = home;
  });
  const updater = make({ releaseRepo, baseUrl: undefined });
  githubStatus(t, 401);
  const paths = process.platform === "darwin" ? ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] : ["/usr/local/bin/gh", "/usr/bin/gh"];
  const calls = mockGh(t, directory, undefined, undefined, undefined, stdout(JSON.stringify(release())));
  process.env.HOME = directory;
  const state = await updater.checkForUpdates({ manual: true });
  assert.equal(state.status, "available", state.error);
  assert.deepEqual(calls.map(call => call.file), ["gh", join(directory, ".local/bin/gh"), ...paths]);
  assert.deepEqual(calls[0].args, ["release", "download", "--repo", releaseRepo, "--pattern", "release-manifest.json", "--output", "-"]);
  process.env.HOME = "relative";
  const missing = await updater.checkForUpdates({ manual: true });
  assert.match(missing.error!, /install GitHub CLI/i);
  assert.deepEqual(calls.slice(4).map(call => call.file), ["gh", ...paths]);
});

for (const [reason, message, expected] of [
  ["login", "To get started with GitHub CLI, please run: gh auth login", /gh auth login/],
  ["permission", "HTTP 403: Resource not accessible by integration", /permission|access/i],
  ["release", "release not found", /release .*not found/i],
  ["asset", "no assets match the file pattern", /asset .*not found/i],
  ["network", "network error", /network/i],
] as const) {
  test("GitHub 403 stops at the first installed gh and explains " + reason + " errors", async t => {
    const { make, directory } = await fixture(t);
    const updater = make({ releaseRepo, baseUrl: undefined });
    githubStatus(t, 403);
    const calls = mockGh(t, directory, ghError(message + "\nprivate diagnostics"), stdout(JSON.stringify(release())));
    const result = await updater.checkForUpdates({ manual: true, targetTag: reason === "asset" ? "v1.10.0" : preview.tag });
    assert.equal(result.status, "error");
    assert.match(result.error, expected);
    assert.doesNotMatch(result.error, /private diagnostics/);
    assert.equal(calls.length, 1);
  });
}

const holdOpen = "setTimeout(() => {}, 5000);";

test("cancelling a streaming gh fallback after a public manifest kills gh and removes the partial DMG", { timeout: 7000 }, async t => {
  const { make, directory, files } = await fixture(t);
  const updater = make({ baseUrl: undefined });
  const calls = mockGh(t, directory, stdout("Trou") + holdOpen);
  t.mock.method(globalThis, "fetch", async (url: string) =>
    url.endsWith(".json") ? Response.json(release()) : new Response(null, { status: 403 }));
  const partial = new Promise<void>(resolve => {
    updater.subscribe(state => { if (state.progress?.receivedBytes === 4) resolve(); });
  });
  const download = updater.downloadUpdate();
  await Promise.race([partial, download]);
  assert.deepEqual(updater.getState().progress, { receivedBytes: 4, totalBytes: dmg.length, percent: Math.floor(400 / dmg.length) });
  assert.match((await files())[0], /\.part$/);
  const events: DesktopUpdateState[] = [];
  updater.subscribe(state => events.push(state));
  await updater.cancelDownload();
  assert.equal((await download).status, "available");
  assert.ok(calls[0].child.signalCode);
  assert.equal(calls[0].args[4], "CuddlerAI/troupe");
  assert.ok(events.every(state => !state.progress && !state.installerPath));
  assert.deepEqual(await files(), []);
});

for (const [reason, script, error] of [
  ["nonzero exit after all bytes", stdout(dmg.toString()) + ghError("transfer failed"), /GitHub CLI/],
  ["truncation", stdout("Trou"), /size/i],
  ["digest mismatch", stdout("x".repeat(dmg.length)), /SHA-256/],
  ["oversized installer", stdout(dmg.toString() + "x") + holdOpen, /size/i],
] as const) {
  test("gh rejects " + reason + " and leaves no installer or partial file", { timeout: 7000 }, async t => {
    const { make, directory, files } = await fixture(t);
    githubStatus(t, 404);
    const calls = mockGh(t, directory, stdout(JSON.stringify(preview)), script);
    const result = await make({ releaseRepo, baseUrl: undefined }).downloadUpdate({ targetTag: preview.tag });
    assert.equal(result.status, "error");
    assert.match(result.error, error);
    if (reason === "oversized installer") assert.ok(calls[1].child.signalCode);
    assert.deepEqual(await files(), []);
  });
}

test("oversized and timed out gh manifest reads stop the child without another attempt", { timeout: 7000 }, async t => {
  const { make, directory } = await fixture(t);
  githubStatus(t, 404);
  const calls = mockGh(t, directory, "process.stdout.write(Buffer.alloc(1048577));" + holdOpen, holdOpen);
  for (const [checkTimeoutMs, expected] of [[4000, /too large/], [200, /timed out/]] as const) {
    const updater = make({ releaseRepo, baseUrl: undefined, checkTimeoutMs });
    assert.match((await updater.checkForUpdates({ manual: true })).error!, expected);
    assert.ok(calls.at(-1)!.child.signalCode);
  }
  assert.equal(calls.length, 2);
});

const publicReleases = "https://github.com/CuddlerAI/troupe/releases";

for (const targetTag of [undefined, "v1.10.0"]) {
  test("a preview falls back to public stable " + (targetTag ?? "latest") + " only when the release is missing", async t => {
    const { make, directory } = await fixture(t);
    const updater = make({ releaseRepo, currentVersion: preview.version, baseUrl: undefined });
    const requests: string[] = [];
    const calls = mockGh(t, directory, ghError("release not found"), ghError("release not found"));
    let version = "1.9.0";
    t.mock.method(globalThis, "fetch", async (url: string) => {
      requests.push(url);
      if (url.startsWith(github)) return new Response(null, { status: 404 });
      return url.endsWith(".dmg") ? new Response(dmg) : Response.json(release(version));
    });
    if (!targetTag) assert.equal((await updater.checkForUpdates({ manual: true })).status, "upToDate");
    version = "1.10.0";
    const available = await updater.checkForUpdates({ manual: true, targetTag });
    assert.equal(available.status, "available", available.error);
    const path = targetTag ? "/download/" + targetTag + "/release-manifest.json" : "/latest/download/release-manifest.json";
    assert.deepEqual(requests.slice(-2), [github + path, publicReleases + path]);
    assert.equal(updater.releasePage("v1.10.0"), publicReleases + "/tag/v1.10.0");
    assert.equal((await updater.downloadUpdate({ targetTag })).status, "downloaded");
    assert.equal(requests.at(-1), publicReleases + "/download/v1.10.0/Troupe-1.10.0-darwin-arm64.dmg");
    assert.equal(calls.length, targetTag ? 1 : 2);
  });
}

test("custom sources never use gh or another repository even for GitHub URLs, 404s and preview tags", async t => {
  const { make, directory } = await fixture(t);
  const calls = mockGh(t, directory);
  const requests = githubStatus(t, 404);
  const updater = make({ releaseRepo, baseUrl: github, currentVersion: preview.version });
  for (const targetTag of [preview.tag, "v1.10.0", undefined]) {
    assert.match((await updater.checkForUpdates({ manual: true, targetTag })).error!, /HTTP 404/);
  }
  assert.equal(calls.length, 0);
  assert.equal(requests.length, 3);
  assert.ok(requests.every(url => url.startsWith(github)));
});

test("network errors, unsafe redirects, timeouts and bad manifests do not trigger gh or change sources", async t => {
  const { make, directory } = await fixture(t);
  const calls = mockGh(t, directory);
  const updater = make({ releaseRepo, baseUrl: undefined, currentVersion: preview.version, checkTimeoutMs: 200 });
  const responses = [
    () => new Response(null, { status: 500 }),
    () => Response.redirect("http://example.org/manifest"),
    () => { throw Error("disconnected"); },
    () => Response.json({ ...preview, desktop: {} }),
    (signal: AbortSignal) => new Promise(resolve => signal.addEventListener("abort", () => resolve(new Response(null, { status: 404 })))),
  ];
  const requests = t.mock.method(globalThis, "fetch", async (_url: string, options: RequestInit) => responses.shift()!(options.signal!));
  for (const error of [/500/, /HTTPS/, /network/, /Invalid release manifest/, /timed out/]) {
    assert.match((await updater.checkForUpdates({ manual: true, targetTag: preview.tag })).error!, error);
  }
  assert.equal(requests.mock.callCount(), 5);
  assert.equal(calls.length, 0);
});

function fastRelease(manifest = preview) {
  const asset = manifest.desktop["darwin-arm64"];
  const sums = digest + "  trp-aarch64-apple-darwin\n" + digest.toUpperCase() + "  " + asset.filename + "\n";
  const view = {
    tagName: manifest.tag, body: "  Fast preview.\n", publishedAt: manifest.publishedAt, isDraft: false,
    assets: [{ name: asset.filename, size: dmg.length, digest: "sha256:" + digest }, { name: "SHA256SUMS", size: sums.length }],
  };
  return { asset, sums, view };
}

const missingAsset = ghError("no assets match the file pattern");

test("fast previews use the exact published DMG, SHA256SUMS and release metadata when the manifest is absent", async t => {
  const { make, directory } = await fixture(t);
  const updater = make({ releaseRepo, baseUrl: undefined });
  const requests = githubStatus(t, 404);
  const { view, sums, asset } = fastRelease();
  const calls = mockGh(t, directory, missingAsset, stdout(JSON.stringify(view)), stdout(sums), stdout(dmg.toString()));
  const tag = preview.tag;
  const result = await updater.downloadUpdate({ targetTag: tag });
  assert.equal(result.status, "downloaded", result.error);
  assert.deepEqual(result.update, {
    tag, version: preview.version, channel: "preview", publishedAt: preview.publishedAt, notes: "Fast preview.", asset,
    downloadUrl: github + "/download/" + tag + "/" + asset.filename, releaseUrl: github + "/tag/" + tag,
  });
  assert.deepEqual(await readFile(result.installerPath), dmg);
  assert.deepEqual(requests, [github + "/download/" + tag + "/release-manifest.json"]);
  assert.deepEqual(calls[1].args, ["release", "view", tag, "--repo", releaseRepo, "--json", "tagName,body,publishedAt,isDraft,assets"]);
  assert.deepEqual(calls[2].args, ["release", "download", tag, "--repo", releaseRepo, "--pattern", "SHA256SUMS", "--output", "-"]);
  assert.equal(calls[3].args[6], asset.filename);
});

for (const [prefix, channel] of [["rc", "rc"], ["stable", "preview"], ["dev", "preview"], ["123", "preview"]]) {
  test("fast preview channel and empty notes follow the tag for " + prefix, async t => {
    const { make, directory } = await fixture(t);
    const { view, sums } = fastRelease(release("1.10.0-" + prefix + ".1"));
    githubStatus(t, 404);
    delete view.assets[0].digest;
    view.body = " \n";
    mockGh(t, directory, missingAsset, stdout(JSON.stringify(view)), stdout(sums));
    const result = await make({ baseUrl: undefined, releaseRepo }).checkForUpdates({ targetTag: view.tagName, manual: true });
    assert.equal(result.status, "available", result.error);
    assert.equal(result.update.channel, channel);
    assert.equal(result.update.notes, view.tagName);
  });
}

const fast = fastRelease();
const image = fast.view.assets[0];
for (const [name, change, expected] of [
  ["draft", { isDraft: true }, /draft/],
  ["tag mismatch", { tagName: "v1.10.0-preview.1" }, /tag/],
  ["invalid date", { publishedAt: "2026-02-30T18:00:00Z" }, /publication date/],
  ["non-UTC date", { publishedAt: "2026-02-28T18:00:00+01:00" }, /publication date/],
  ["unreadable manifest", { assets: [image, { name: "release-manifest.json" }] }, /manifest/],
  ["duplicate asset", { assets: [image, image] }, /conflicting/],
  ["conflicting asset", { assets: [image, { ...image, name: "Troupe-1.0.0-darwin-arm64.dmg" }] }, /conflicting/],
  ["invalid size", { assets: [{ ...image, size: 0 }] }, /installer/],
  ["unsafe size", { assets: [{ ...image, size: Number.MAX_SAFE_INTEGER + 1 }] }, /installer/],
  ["digest mismatch", { assets: [{ ...image, digest: "sha256:" + "0".repeat(64) }] }, /digest/],
  ["invalid digest", { assets: [{ ...image, digest: "sha1:" + digest }] }, /digest/],
] as const) {
  test("fast preview rejects " + name + " before requesting the installer", async t => {
    const { make, directory, files } = await fixture(t);
    githubStatus(t, 404);
    const calls = mockGh(t, directory, missingAsset, stdout(JSON.stringify({ ...fast.view, ...change })), stdout(fast.sums));
    const result = await make({ releaseRepo, baseUrl: undefined }).downloadUpdate({ targetTag: preview.tag });
    assert.match(result.error!, expected);
    assert.equal(calls[1].args[1], "view");
    assert.deepEqual(await files(), []);
    assert.ok(calls.every(call => !call.args.some(arg => arg.endsWith(".dmg"))));
  });
}

test("an arm64-only preview explains that the Intel installer is unavailable", async t => {
  const { make, directory } = await fixture(t);
  githubStatus(t, 404);
  mockGh(t, directory, missingAsset, stdout(JSON.stringify(fast.view)), stdout(fast.sums));
  const result = await make({ releaseRepo, baseUrl: undefined, platform: "darwin-x64" }).downloadUpdate({ targetTag: preview.tag });
  assert.match(result.error!, /does not include an installer for darwin-x64/);
});

for (const [name, sums] of [
  ["missing platform", digest + "  trp-aarch64-apple-darwin\n"],
  ["duplicate installer", fast.sums + digest + "  " + image.name],
  ["duplicate binary", fast.sums + digest + "  trp-aarch64-apple-darwin"],
  ["wrong version", fast.sums.replace(preview.version, "1.9.9")],
  ["conflicting DMG", fast.sums + digest + "  Troupe-1.0.0-darwin-arm64.dmg"],
  ["invalid digest", fast.sums.replace(digest, "x".repeat(64))],
  ["path", fast.sums + digest + "  ../invalid"],
  ["malformed row", fast.sums + "invalid"],
  ["blank row", fast.sums + "\n"],
]) {
  test("fast preview rejects SHA256SUMS with " + name, async t => {
    const { make, directory } = await fixture(t);
    githubStatus(t, 404);
    mockGh(t, directory, missingAsset, stdout(JSON.stringify(fast.view)), stdout(sums));
    const result = await make({ releaseRepo, baseUrl: undefined }).checkForUpdates({ manual: true, targetTag: preview.tag });
    assert.match(result.error!, /SHA256SUMS/);
  });
}

test("stable, latest and legacy releases require the full manifest and never fall back on a missing asset", async t => {
  const { make, directory } = await fixture(t);
  const requests = githubStatus(t, 404);
  const calls = mockGh(t, directory, missingAsset, missingAsset, missingAsset, stdout(JSON.stringify({ ...preview, trp: {} })));
  const updater = make({ releaseRepo, baseUrl: undefined, currentVersion: preview.version });
  for (const targetTag of [undefined, "v1.10.0", "trp-nightly-0123456789ab"]) {
    const result = await updater.checkForUpdates({ manual: true, targetTag });
    assert.match(result.error!, /asset .*not found/);
  }
  const invalid = await updater.checkForUpdates({ manual: true, targetTag: preview.tag });
  assert.match(invalid.error!, /Invalid release manifest/);
  assert.equal(requests.length, 4);
  assert.equal(calls.length, 4);
  assert.ok(calls.every(call => call.args.includes("release-manifest.json")));
});

test("a verified cached installer keeps the release page from the latest successful lookup", async t => {
  const { make, directory } = await fixture(t);
  const updater = make({ releaseRepo, baseUrl: undefined, currentVersion: preview.version });
  const options = { targetTag: "v1.10.0", manual: true };
  let missing = false;
  mockGh(t, directory, ghError("release not found"));
  t.mock.method(globalThis, "fetch", async (url: string) => {
    if (missing && url.startsWith(github)) return new Response(null, { status: 404 });
    return url.endsWith(".dmg") ? new Response(dmg) : Response.json(release());
  });
  const ready = await updater.downloadUpdate(options);
  assert.equal(ready.status, "downloaded");
  assert.equal(updater.releasePage(), github + "/tag/v1.10.0");
  missing = true;
  const cached = await updater.checkForUpdates(options);
  assert.equal(cached.installerPath, ready.installerPath);
  assert.equal(updater.releasePage(options.targetTag), publicReleases + "/tag/v1.10.0");
});

test("unsafe tags and glob or option filenames cannot become gh arguments", async t => {
  const { make, directory } = await fixture(t);
  const requests = githubStatus(t, 404);
  const updater = make({ releaseRepo, baseUrl: undefined });
  const names = ["Troupe-*.dmg", "Troupe-[xy].dmg", "--help.dmg", "../Troupe.dmg"];
  const calls = mockGh(t, directory, ...names.map(filename => {
    const manifest = release(preview.version, "preview");
    manifest.desktop["darwin-arm64"].filename = filename;
    return stdout(JSON.stringify(manifest));
  }));
  for (const targetTag of ["--help", "v1.2.3-*", "v1.2.3-preview.?", "v1.0.0\n"]) {
    assert.match((await updater.downloadUpdate({ targetTag })).error!, /Invalid release tag/);
  }
  assert.equal(requests.length, 0);
  for (const _name of names) assert.match((await updater.downloadUpdate({ targetTag: preview.tag })).error!, /Invalid release manifest/);
  assert.equal(calls.length, names.length);
  assert.ok(calls.every(call => call.args.includes("release-manifest.json")));
});

test("gh cannot retry an executable permission failure or turn denied access into a public update", async t => {
  const { make, directory } = await fixture(t);
  const updater = make({ releaseRepo, baseUrl: undefined, currentVersion: preview.version });
  const requests = githubStatus(t, 404);
  const spawn = childProcess.spawn;
  const denied = t.mock.method(childProcess, "spawn", (_file: string, args: string[], options: SpawnOptions) => spawn(directory, args, options));
  assert.match((await updater.checkForUpdates({ manual: true })).error!, /executable permissions/);
  assert.equal(denied.mock.callCount(), 1);
  denied.mock.restore();
  const calls = mockGh(t, directory, ghError("HTTP 404: Not Found"), ghError("HTTP 403: Resource not accessible by integration"));
  for (const targetTag of [undefined, "v1.10.0"]) {
    assert.match((await updater.checkForUpdates({ manual: true, targetTag })).error!, /gh auth login/);
  }
  assert.equal(calls.length, 2);
  assert.equal(requests.length, 3);
  assert.ok(requests.every(url => url.startsWith(github)));
});

test("a configured HTTPS mirror keeps its own installer failures and release page", async t => {
  const { make, directory, files } = await fixture(t);
  const baseUrl = "https://example.org/releases";
  const updater = make({ releaseRepo, baseUrl });
  const calls = mockGh(t, directory);
  t.mock.method(globalThis, "fetch", async (url: string) =>
    url.endsWith(".json") ? Response.json(preview) : new Response(null, { status: 401 }));
  const result = await updater.downloadUpdate({ targetTag: preview.tag });
  assert.match(result.error!, /HTTP 401/);
  assert.equal(updater.releasePage(preview.tag), baseUrl + "/tag/" + preview.tag);
  assert.deepEqual(await files(), []);
  assert.equal(calls.length, 0);
});
