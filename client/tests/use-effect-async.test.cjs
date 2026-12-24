const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { dirname, join, resolve } = require("node:path");
const test = require("node:test");
const { pathToFileURL } = require("node:url");

const checker = resolve(__dirname, "../../scripts/check-use-effect-async.mjs");
const view = "client/src/view.tsx";
const baseRef = "refs/remotes/origin/main";
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_") && name !== "CONTRACT_BASE"));
env.GIT_CONFIG_GLOBAL = "/dev/null";
env.GIT_CONFIG_NOSYSTEM = "1";

function repository(t, files = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "troupe-effect-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", ["-c", "user.name=test", "-c", "user.email=test@example.invalid", ...args],
    { cwd, env, encoding: "utf8" }).trim();
  function write(file, source) {
    mkdirSync(join(cwd, dirname(file)), { recursive: true });
    writeFileSync(join(cwd, file), source);
  }
  function run(status, base) {
    const result = spawnSync(process.execPath, [checker], {
      cwd, env: { ...env, CONTRACT_BASE: base }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(result.error);
    assert.equal(result.status, status, result.stderr);
    return result.stderr.trim();
  }
  function check(file, expected) {
    const output = run(expected.length ? 1 : 0);
    const messages = output ? output.split("\n") : [];
    const locations = expected.map(([line, id, path = file]) => `${path}:${line} [use-effect-async/${id}]`);
    assert.deepEqual(messages.map(message => message.split("] ")[0] + "]").sort(), locations.sort());
    for (const message of messages) {
      assert.match(message, /\] Avoid new async effects or abort controllers in useEffect. Manage requests and cancellation in a Zustand store, event callbacks or useSyncExternalStore\.$/);
    }
  }
  git("init", "-q", "-b", "feature");
  for (const [file, source] of Object.entries(files)) write(file, source);
  git("add", ".");
  git("commit", "-qm", "base", "--allow-empty");
  git("update-ref", baseRef, "HEAD");
  return { cwd, git, write, run, check };
}

test("rejects controller creation and cleanup inside the same existing effect", t => {
  const original = `useEffect(() => {
  setSelectedId(selected.id);
}, [selected]);`;
  const { write, check } = repository(t, { [view]: original });
  write(view, original.replace("}, [selected]", `  const controller = new AbortController();
  return () => controller.abort();
}, [selected]`));
  check(view, [[3, "abort-controller"], [4, "abort-controller"]]);
});

test("an untracked TSX file reports every kind of effect including nested callbacks and cleanup", t => {
  const { write, check } = repository(t);
  write(view, `import { useEffect as fx } from "react";
fx(() => {
  async function refresh() {
    await window.fetch(url, { signal: AbortSignal.timeout(10) });
    return import("./panel");
  }
  const task = { async run() { void (refresh()); } };
  queueMicrotask(async () => {
    new Promise(resolve => resolve(<Panel />))
      ?.then(task.run)
      .catch?.(report)
      .finally(clear);
  });
  return () => uploadAbortRef.current?.abort();
}, []);`);
  check(view, [
    [3, "async-await"], [4, "async-await"], [4, "network-or-import"], [4, "abort-controller"],
    [5, "network-or-import"], [7, "async-await"], [7, "void-call"], [8, "async-timer"], [8, "async-await"],
    [9, "promise-chain"], [10, "promise-chain"], [11, "promise-chain"], [12, "promise-chain"], [14, "abort-controller"],
  ]);
});

test("TS generics, React default and namespace imports, optional calls and global APIs", t => {
  const { git, write, check } = repository(t);
  const file = "client/src/sub dir/worker.ts";
  write(file, `import R from "react";
import * as React from "react";
const identity = <T>(value: T) => value;
R.useEffect(() => {
  new window.AbortController();
  new globalThis.AbortController();
  AbortSignal.any([signal]);
  AbortSignal.abort();
  Promise.all(tasks);
  window.setTimeout(load, 10);
  globalThis.setInterval(load, 20);
});
React.useEffect?.(async () => {
  void (client.call("load"));
  void globalThis.fetch("/api");
  return () => controller?.abort?.();
});`);
  git("add", file);
  check(file, [
    [5, "abort-controller"], [6, "abort-controller"], [7, "abort-controller"], [8, "abort-controller"],
    [9, "promise-chain"], [10, "async-timer"], [11, "async-timer"], [13, "async-await"],
    [14, "void-call"], [15, "void-call"], [15, "network-or-import"], [16, "abort-controller"],
  ]);
});

test("deleting an old chain cannot offset a new chain or controller in another hunk", t => {
  const original = `React.useEffect(() => {
  old.then(done);
  render();
  measure();
}, []);`;
  const { write, check } = repository(t, { [view]: original });
  write(view, original.replace("  old.then(done);\n", "").replace("measure();", "next.then(done);\n  new AbortController();"));
  check(view, [[3, "promise-chain"], [4, "abort-controller"]]);
});

test("a hunk counts each category and each occurrence separately", t => {
  const { write, check } = repository(t, { [view]: "useEffect(() => { load.then(show); setTimeout(refresh); });" });
  write(view, "useEffect(() => { load.then(show).finally(reset); void reload(); });");
  check(view, [[1, "promise-chain"], [1, "promise-chain"], [1, "void-call"]]);
});

test("expanding an existing effect over an unchanged callback body cannot hide a new async call", t => {
  const original = `useEffect(() => {
  show();
}, []);
onClick(() => {
  void load();
});`;
  const { write, check } = repository(t, { [view]: original });
  write(view, original.replace("}, []);\nonClick(() => {\n", ""));
  check(view, [[3, "void-call"]]);
});

test("git mv carries existing effects but compares edits against the old path", t => {
  const original = `import React from "react";
React.useEffect(() => {
  const task = load();
  task.then(show);
  return () => clearSelection();
}, [selection]);\n`;
  const renamed = "client/src/new name.tsx";
  const { git, write, check } = repository(t, { [view]: original });
  git("mv", view, renamed);
  check(renamed, []);
  write(renamed, original.replace("  return", "  setTimeout(reload, 10);\n  return"));
  check(renamed, [[5, "async-timer"]]);
  git("commit", "-qam", "move and edit");
  check(renamed, [[5, "async-timer"]]);
});

const panel = "client/src/panel.tsx";
const legacy = "client/src/legacy-panel.tsx";
const panelSource = (name, body) => [
  `useEffect(() => ${body});`,
  ...Array.from({ length: 32 }, (_, i) => `export const ${name}Section${i} = "${name} section ${i}";`),
  "",
].join("\n");
const originalPanel = panelSource("legacy", "oldTask.then(render)");

test("a synchronous replacement leaves the moved panel's existing chain alone", t => {
  const { git, write, check } = repository(t, { [panel]: originalPanel });
  git("mv", panel, legacy);
  write(panel, panelSource("fresh", "render()"));
  git("add", panel);
  check(panel, []);
});

test("an asynchronous replacement cannot inherit a chain already moved to the legacy panel", t => {
  const { git, write, check } = repository(t, { [panel]: originalPanel });
  git("mv", panel, legacy);
  write(panel, panelSource("fresh", "newTask.then(render)"));
  git("add", panel);
  check(panel, [[1, "promise-chain"]]);
});

test("a replacement and a later-sorting edited copy each report only their new effects", t => {
  const moved = "client/src/z-panel.tsx";
  const { git, write, check } = repository(t, { [panel]: originalPanel });
  git("mv", panel, moved);
  write(panel, panelSource("fresh", "newTask.then(render)"));
  write(moved, "useEffect(() => setTimeout(refresh));\n" + originalPanel);
  git("add", panel, moved);
  git("commit", "-qm", "replace and edit both panels");
  check(panel, [[1, "promise-chain"], [1, "async-timer", moved]]);
});

test("a short replacement still reports the reused path, not the unchanged copy", t => {
  const { git, write, check } = repository(t, { [panel]: "useEffect(() => oldTask.then(render));\n" });
  git("mv", panel, legacy);
  write(panel, "useEffect(() => newTask.then(render));\n");
  git("add", panel);
  check(panel, [[1, "promise-chain"]]);
});

test("two destinations cannot both inherit a single panel's existing effect", t => {
  const { git, write, check } = repository(t, { [panel]: originalPanel });
  git("mv", panel, legacy);
  write(view, originalPanel);
  git("add", view);
  const added = git("diff", "-B", "-M", "--name-only", "--diff-filter=A", "HEAD");
  assert.ok(added === view || added === legacy);
  check(added, [[1, "promise-chain"]]);
});

test("an in-place rewrite without a copy keeps its own same-category allowance", t => {
  const { write, check } = repository(t, { [panel]: originalPanel });
  write(panel, panelSource("fresh", "newTask.then(render)"));
  check(panel, []);
});

const panelItems = [
  "export const PanelItems = () => <ul>",
  ...Array.from({ length: 32 }, (_, i) => `  <li key="${i}">Item ${i}</li>`),
  "</ul>;",
  "",
].join("\n");
const panelBody = `export function Panel() {
  useEffect(() => {
    oldTask.then(render);
  }, []);
  return <PanelItems />;
}
`;

test("extracting synchronous items preserves the original effect and rejects a new controller", t => {
  const items = "client/src/panel-items.tsx";
  const { git, write, check } = repository(t, { [panel]: panelBody + panelItems });
  const split = 'import { PanelItems } from "./panel-items";\n' + panelBody;
  write(items, panelItems);
  write(panel, split);
  git("add", items);
  assert.equal(git("diff", "-B", "-M", "--name-only", "--diff-filter=C", "HEAD"), items);
  check(panel, []);
  write(panel, split.replace("    oldTask", "    new AbortController();\n    oldTask"));
  check(panel, [[4, "abort-controller"]]);
});

test("a synchronous sibling detected by copy fallback leaves the original effect alone", t => {
  const sibling = "client/src/panel-v2.tsx";
  const { git, write, check } = repository(t, { [panel]: panelBody + panelItems });
  write(panel, panelBody + panelItems.replace("Item 0", "Item Zero"));
  write(sibling, panelItems.replace("PanelItems", "PanelV2"));
  git("add", sibling);
  assert.equal(git("diff", "-B", "-M", "--name-only", "--diff-filter=A", "HEAD"), sibling);
  assert.equal(git("diff", "-C", "--name-only", "--diff-filter=C", "HEAD"), sibling);
  check(panel, []);
});

test("renaming a non-TypeScript file into scope scans it and skips symbolic links", t => {
  const source = "client/src/panel.js";
  const { cwd, git, check } = repository(t, { [source]: "useEffect(() => fetch(url));" });
  git("mv", source, panel);
  symlinkSync("panel.tsx", join(cwd, legacy));
  check(panel, [[1, "network-or-import"]]);
});

test("moving old lines, renaming an existing async call and editing synchronous state are allowed", t => {
  const original = `useEffect(async () => {
  await fetch(url);
  data.then(show);
  setId(selected);
}, [selected]);`;
  const { write, check } = repository(t, { [view]: original });
  write(view, "const label = 'before';\n" + original.replace("data.then", "items.then").replace("setId(selected)", "setId(selected.id)"));
  check(view, []);
});

test("strings, comments, dependency lists, unrelated APIs and helpers outside an effect are ignored", t => {
  const { write, check } = repository(t);
  write(view, `import * as R from "react";
async function load() { await fetch("/api"); }
const onClick = () => { new AbortController(); setTimeout(load); };
R.useEffect(() => {
  // void load(); fetch(); new AbortController();
  const text = "async () => setInterval(load.then(handler))";
  show(text);
  void ready;
  api.fetch();
}, [Promise.resolve(1)]);
other.useEffect(() => fetch(url));`);
  write("client/tests/outside.tsx", "useEffect(() => fetch(url));");
  write("client/src/outside.js", "useEffect(() => fetch(url));");
  check(view, []);
});

test("only React bindings count, not shadowed aliases or non-React imports", t => {
  const { write, check } = repository(t);
  write(view, `import * as R from "react";
import { useEffect as fx } from "react";
import { useEffect } from "unrelated";
function helper(fx, R) {
  fx(() => fetch(url));
  R.useEffect(() => fetch(url));
}
useEffect(() => fetch(url));
R?.useEffect?.(() => void load());`);
  check(view, [[9, "void-call"]]);
});

test("type and interface declarations before React value imports cannot hide effects", t => {
  const { write, check } = repository(t);
  write(view, `type useEffect = number;
interface fx {}
type React = string;
interface R {}
import { useEffect, useEffect as fx } from "react";
import * as React from "react";
import R from "react";
useEffect(() => fetch(url));
fx(() => void reload());
React.useEffect(() => new AbortController());
R.useEffect(() => setInterval(refresh));`);
  check(view, [[8, "network-or-import"], [9, "void-call"], [10, "abort-controller"], [11, "async-timer"]]);
});

test("type-only imports neither shadow global values nor create React value aliases", t => {
  const { write, check } = repository(t);
  write(view, `import type { fetch } from "./types";
import { type AbortController } from "./types";
import type { useEffect as fx } from "react";
import type * as R from "react";
fx(() => fetch(url));
R.useEffect(() => setTimeout(refresh));
useEffect(() => {
  fetch(url);
  new AbortController();
});`);
  check(view, [[8, "network-or-import"], [9, "abort-controller"]]);
});

test("void follows conditional and logical results without inspecting deferred function bodies", t => {
  const { write, check } = repository(t);
  write(view, `useEffect(() => {
  void (cond && refresh());
  void (ok ? a() : b());
  void (ready || (cached ?? (load() as Promise<void>)));
  void (() => refresh());
  void (ready ? a : b);
  void (check() ? 1 : 0);
});`);
  check(view, [[2, "void-call"], [3, "void-call"], [4, "void-call"]]);
});

test("for await, static bracket access and self globals are checked", t => {
  const { write, check } = repository(t);
  write(view, `import * as R from "react";
R["useEffect"](async () => {
  for await (const chunk of stream) render(chunk);
  window["fetch"](url);
  self.setTimeout(refresh);
  self.fetch(url);
});`);
  check(view, [[2, "async-await"], [3, "async-await"], [4, "network-or-import"], [5, "async-timer"], [6, "network-or-import"]]);
});

test("importing the checker does not run Git checks", t => {
  const { cwd } = repository(t);
  const result = spawnSync(process.execPath, ["--input-type=module", "-e", `import "${pathToFileURL(checker).href}"`], {
    cwd, env: { ...env, CONTRACT_BASE: "missing" }, encoding: "utf8", timeout: 15000,
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, "");
});

test("the comparison uses the merge base even if the integration branch has advanced", t => {
  const original = "useEffect(() => show());";
  const { git, write, check } = repository(t, { [view]: original });
  git("switch", "-q", "-c", "integration");
  write(view, "useEffect(() => fetch(url));");
  git("commit", "-qam", "advanced baseline");
  git("update-ref", baseRef, "HEAD");
  git("switch", "-q", "feature");
  write(view, "useEffect(() => fetch(url));");
  check(view, [[1, "network-or-import"]]);
});

test("CONTRACT_BASE works and reports missing branches and unrelated histories", t => {
  const { git, run } = repository(t);
  git("update-ref", "-d", baseRef);
  assert.equal(run(0, "feature"), "");
  assert.equal(run(0), "");
  assert.match(run(1, "missing"), /Cannot find base branch missing.*CONTRACT_BASE/);
  git("branch", "unrelated", git("commit-tree", "HEAD^{tree}", "-m", "other root"));
  assert.match(run(1, "unrelated"), /unrelated.*common history.*CONTRACT_BASE/);
});

test("useLayoutEffect rejects asynchronous work including named and namespace aliases", t => {
  const { write, run } = repository(t);
  write(view, `import { useLayoutEffect as layout } from "react";
import * as R from "react";
layout(() => { void client.call("load"); });
R.useLayoutEffect(() => fetch("/api"));
useLayoutEffect(() => setTimeout(refresh));
other.useLayoutEffect(() => fetch("/ignored"));`);
  const errors = run(1);
  assert.match(errors, /view.tsx:3 .*void-call/);
  assert.match(errors, /view.tsx:4 .*network-or-import/);
  assert.match(errors, /view.tsx:5 .*async-timer/);
  assert.doesNotMatch(errors, /view.tsx:6/);
  assert.match(errors, /Do not use useLayoutEffect in place of useEffect for asynchronous requests or non-DOM effects. Use useSyncExternalStore to subscribe to external stores or use event callbacks/);
});

test("a single commit without remotes still rejects new network effects", t => {
  const { git, write, check } = repository(t);
  git("update-ref", "-d", baseRef);
  check(view, []);
  write(view, "useEffect(() => fetch(url));");
  check(view, [[1, "network-or-import"]]);
});

test("the configured remote wins over main and only an explicit base can override it", t => {
  const { git, write, check, run } = repository(t, { [view]: "useEffect(() => show());" });
  write("scripts/oss-exclude.json", JSON.stringify({ baseRef: "origin/next", files: [], prefixes: [] }));
  git("update-ref", "refs/remotes/origin/next", "HEAD");
  write(view, "useEffect(() => fetch(url));");
  git("commit", "-qam", "introduce a network effect");
  check(view, [[1, "network-or-import"]]);
  git("update-ref", baseRef, "HEAD");
  check(view, [[1, "network-or-import"]]);
  assert.equal(run(0, "origin/main"), "");
  git("update-ref", "-d", "refs/remotes/origin/next");
  check(view, []);
});

test("useSyncExternalStore rejects constant getSnapshot and timer scheduling in subscribe while allowing real stores", t => {
  const { write, run } = repository(t);
  write(view, `import { useCallback, useSyncExternalStore } from "react";
import * as R from "react";
const constSnap = () => null;
const sub = useCallback(() => {
  queueMicrotask(() => run());
  return () => {};
}, []);
useSyncExternalStore(sub, () => 0, () => 0);
R.useSyncExternalStore(store.subscribe, constSnap);
useSyncExternalStore(() => { setTimeout(run, 0); return () => {}; }, () => store.getState());
useSyncExternalStore(store.subscribe, () => store.getState(), () => 0);
useSyncExternalStore(pool?.subscribe ?? (() => () => {}), pool?.version ?? (() => 0), () => 0);`);
  const errors = run(1);
  assert.match(errors, /view\.tsx:5 \[use-effect-async\/subscribe-async-timer\]/);
  assert.match(errors, /view\.tsx:8 \[use-effect-async\/constant-snapshot\]/);
  assert.match(errors, /view\.tsx:9 \[use-effect-async\/constant-snapshot\]/);
  assert.match(errors, /view\.tsx:10 \[use-effect-async\/subscribe-async-timer\]/);
  assert.doesNotMatch(errors, /view\.tsx:11/);
  assert.doesNotMatch(errors, /view\.tsx:12/);
  assert.match(errors, /Do not disguise async effects with useSyncExternalStore/);
});
