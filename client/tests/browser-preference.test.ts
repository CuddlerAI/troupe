import assert from "node:assert/strict";
import test from "node:test";
import {
  defaultBrowserPreference, parseBrowserPreference, routeBrowserLink, validBrowserPreference,
  type BrowserPreferenceApi, type BrowserScan, type LinkAction,
} from "../src/browser-preference-api";
import { createBrowserPreference } from "../src/browser-preference";

const desktopApi: BrowserPreferenceApi = {
  read: () => defaultBrowserPreference,
  save: () => true,
  rescan: async () => ({ installed: [], available: true }),
  checkPath: () => false,
  pickCustomApp: async () => null,
  openExternal: async () => ({ ok: true, usedFallback: false }),
  onOpenFailure: () => () => {},
};

const custom = { mode: "built-in", externalBrowser: { kind: "custom", path: "/opt/Test App", name: "Test" } } as const;

test("browser preference parsing rejects malformed records, stray fields, invalid paths and unknown IDs", () => {
  const invalid = [
    null, {}, [], { ...custom, mode: "builtIn" }, { ...custom, unknown: 1 },
    ...["", "/", ".", "chrome", " /bin/firefox", "/opt/x\n", "/bin/\u0000", "/bin/\u0080", "/a/../bin", "//host"].map(path =>
      ({ ...custom, externalBrowser: { kind: "custom", path } })),
    ...["", " \t", "test\rapp", 42].map(name => ({ ...custom, externalBrowser: { ...custom.externalBrowser, name } })),
    ...["", "missing", "toString", "chrome\n", 3].map(id => ({ ...custom, externalBrowser: { kind: "detected", id } })),
    { ...custom, externalBrowser: { kind: "system", path: "/opt/app" } },
    { ...custom, externalBrowser: { kind: "detected", id: "chrome", path: "/opt/app" } },
  ];
  for (const value of invalid) {
    assert.equal(validBrowserPreference(value), null);
    assert.deepEqual(parseBrowserPreference(JSON.stringify(value)), defaultBrowserPreference);
  }
  assert.deepEqual(parseBrowserPreference("{"), defaultBrowserPreference);
  assert.deepEqual(parseBrowserPreference(JSON.stringify(custom)), custom);
});

test("Markdown routing honors mode, Alt, explicit actions and Session availability while isolating mail and unsafe schemes", () => {
  const actions: LinkAction[] = ["click", "alternate", "split", "external"];
  for (const mode of ["external", "built-in"] as const) {
    for (const input of ["http://localhost:8020", "https://docs.example.org"]) {
      assert.deepEqual(actions.map(action => routeBrowserLink(input, mode, true, action)?.kind),
        mode === "external" ? ["external", "split", "split", "external"] : ["split", "external", "split", "external"]);
      for (const action of actions) {
        assert.deepEqual(routeBrowserLink(input, mode, false, action), { kind: "external", url: input + "/" });
        assert.equal(routeBrowserLink("https://user@example.org/", mode, true, action)?.kind, "external");
        assert.equal(routeBrowserLink("MAILTO:user@example.org", mode, true, action)?.kind, "system");
        for (const unsafe of ["file:///etc/hosts", "javascript:foo()", "data:,test", "https://a b", "https://host\\x", null]) {
          assert.equal(routeBrowserLink(unsafe, mode, true, action), null);
        }
      }
    }
  }
});

test("browser storage persists across workspaces, rejects failed writes and never mirrors native settings", () => {
  const data = new Map<string, string>();
  const storage = { setItem(key: string, raw: string) { data.set(key, raw); }, getItem: (key: string) => data.get(key) ?? null };
  const notify = () => assert.fail("No error expected");
  const web = createBrowserPreference(storage);
  assert.equal(web.update(custom, notify), true);
  assert.deepEqual([...data.keys()], ["troupe.browserPreference.v1"]);
  const restored = createBrowserPreference(storage);
  assert.deepEqual(restored.getState().externalBrowser, custom.externalBrowser);
  assert.ok(restored.update({ mode: "external" }, notify));
  const desktop = createBrowserPreference(storage, {
    ...desktopApi,
    save: () => false,
  });
  let failures = 0;
  const before = desktop.getState();
  assert.equal(desktop.update(custom, () => { failures++; }), false);
  assert.equal(failures, 1);
  assert.equal(desktop.getState(), before);
  assert.equal(before.externalBrowser.kind, "system");
  assert.equal(createBrowserPreference(storage).getState().mode, "external");
});

test("stale scans cannot overwrite a new selection or a later rescan", async () => {
  const scans: ((scan: BrowserScan) => void)[] = [];
  const store = createBrowserPreference({ getItem: () => null, setItem() {} }, {
    ...desktopApi,
    rescan: () => new Promise<BrowserScan>(resolve => scans.push(resolve)),
  });
  const first = store.rescan();
  store.update(custom, () => assert.fail());
  const last = store.rescan();
  scans[2]({ installed: [], available: false, systemName: "Safari" });
  await last;
  for (const stale of scans.slice(0, 2)) stale({ installed: [], available: true, systemName: "Old" });
  await first;
  assert.equal(store.getState().available, false);
  assert.equal(store.getState().systemName, "Safari");
  assert.deepEqual(store.getState().externalBrowser, custom.externalBrowser);
  assert.equal(store.getState().scanning, false);
});
