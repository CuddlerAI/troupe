const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { existsSync, mkdirSync, mkdtempSync, rmSync, statSync, utimesSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const script = path.resolve(__dirname, "../../scripts/check-renderer-boundary.mjs");
const cacheFile = "node_modules/.cache/troupe/renderer-boundary.sha256";
const fixMoved = "move shared types into a shared module";
const fixPreload = "use the preload API";

function cleanEnv(extra = {}) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_") && name !== "CONTRACT_BASE"),
  );
  return { ...env, ...extra };
}

const baseFiles = {
  "client/src/desktop-import.ts": [
    'import { readFile } from "node:fs/promises";',
    'export type PickKind = "files" | "directory";',
    "export async function readDesktop(p: string) { return readFile(p, \"utf8\"); }",
    "",
  ].join("\n"),
  "client/src/hc-link.ts": [
    "export interface StreamEvents { paint(): void }",
    "export function connectHc() { return 1; }",
    "",
  ].join("\n"),
  "client/src/pane-streams.ts": [
    'import { connectHc } from "./hc-link";',
    "export interface PaneAttach { paneId: string }",
    "export function openStreams() { return connectHc(); }",
    "",
  ].join("\n"),
  "client/src/main-helper.ts": [
    "export interface MainOnlyType { secret: string }",
    "export function runMainHelper() { return \"Main helper\"; }",
    "",
  ].join("\n"),
  "client/src/shared-util.ts": [
    "export type SharedKind = \"ok\";",
    "export function sharedLabel(kind: SharedKind) { return kind; }",
    "",
  ].join("\n"),
  "client/src/shared-types.ts": [
    "export interface SharedContract { version: number }",
    "",
  ].join("\n"),
  "client/src/main.ts": [
    'import { app } from "electron";',
    'import { join } from "node:path";',
    'import { readDesktop, type PickKind } from "./desktop-import";',
    'import { openStreams } from "./pane-streams";',
    'import { runMainHelper } from "./main-helper";',
    'import { sharedLabel } from "./shared-util";',
    'import type { SharedContract } from "./shared-types";',
    "export async function boot(kind: PickKind, contract: SharedContract) {",
    "  return [app.name, join(\"a\", \"b\"), await readDesktop(kind), openStreams(), runMainHelper(), sharedLabel(\"ok\"), contract.version];",
    "}",
    "",
  ].join("\n"),
  "client/src/preload-helper.ts": [
    'import { ipcRenderer } from "electron";',
    'import { MainOnlyType } from "./main-helper";',
    "export function invokeHelper(): Promise<MainOnlyType> { return ipcRenderer.invoke(\"helper\"); }",
    "",
  ].join("\n"),
  "client/src/preload.ts": [
    'import { contextBridge } from "electron";',
    'import { invokeHelper } from "./preload-helper";',
    'import type { PickKind } from "./desktop-import";',
    'import type { StreamEvents } from "./hc-link";',
    "contextBridge.exposeInMainWorld(\"troupe\", {",
    "  pick: (_kind: PickKind) => invokeHelper(),",
    "  listen: (_events: StreamEvents) => undefined,",
    "});",
    "",
  ].join("\n"),
  "client/src/import-wizard.tsx": [
    'import type { PickKind } from "./desktop-import";',
    "export function ImportWizard(props: { kind: PickKind }) {",
    "  return <div>{`Import: ${props.kind}`}</div>;",
    "}",
    "",
  ].join("\n"),
  "client/src/pane-api.ts": [
    'import type { StreamEvents } from "./hc-link";',
    'import type { PaneAttach } from "./pane-streams";',
    "export function attachPane(req: PaneAttach, events: StreamEvents) { return [req.paneId, events]; }",
    "",
  ].join("\n"),
  "client/src/terminal-pool.ts": [
    'import type { StreamEvents } from "./hc-link";',
    "export function createPool(events: StreamEvents) { return events; }",
    "",
  ].join("\n"),
  "client/src/panel.tsx": [
    'import { sharedLabel } from "./shared-util";',
    'import type { SharedContract } from "./shared-types";',
    "export function Panel(props: { contract: SharedContract }) {",
    "  return <span>{`${sharedLabel(\"ok\")}:${props.contract.version}`}</span>;",
    "}",
    "",
  ].join("\n"),
  "client/src/renderer.tsx": [
    'import { ImportWizard } from "./import-wizard";',
    'import { attachPane } from "./pane-api";',
    'import { createPool } from "./terminal-pool";',
    'import { Panel } from "./panel";',
    "export function renderApp() {",
    "  return [ImportWizard, attachPane, createPool, <Panel contract={{ version: 1 }} />];",
    "}",
    "",
  ].join("\n"),
};

const baseDebt = {
  "client/src/import-wizard.tsx": ["client/src/desktop-import.ts"],
  "client/src/pane-api.ts": ["client/src/hc-link.ts", "client/src/pane-streams.ts"],
  "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
};

function setupRepo(t, flags = []) {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-renderer-boundary-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = cleanEnv();
  const git = (...args) =>
    execFileSync(
      "git",
      ["-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", ...args],
      { cwd, env },
    );
  const write = (file, text) => {
    mkdirSync(path.dirname(path.join(cwd, file)), { recursive: true });
    writeFileSync(path.join(cwd, file), text);
  };
  const debt = map => write("scripts/renderer-boundary-debt.json", JSON.stringify(map, null, 2) + "\n");
  const check = (expected, snippets = [], extraEnv = {}, absentSnippets = []) => {
    const result = spawnSync(process.execPath, [script, ...flags], {
      cwd,
      env: cleanEnv(extraEnv),
      encoding: "utf8",
    });
    assert.equal(result.status, expected, result.stderr);
    for (const snippet of snippets) {
      assert.ok(result.stderr.includes(snippet), `missing ${snippet} in:\n${result.stderr}`);
    }
    for (const absent of absentSnippets) {
      assert.ok(!result.stderr.includes(absent), `unexpected ${absent} in:\n${result.stderr}`);
    }
    return result;
  };

  git("init", "-q", "-b", "feature");
  for (const [file, text] of Object.entries(baseFiles)) {
    write(file, text);
    git("add", file);
  }
  debt(baseDebt);
  git("add", "scripts/renderer-boundary-debt.json");
  git("commit", "-qm", "base");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  return { cwd, git, write, debt, check };
}

test("baseline with recorded debt and preload type imports passes", t => {
  const { cwd, check } = setupRepo(t);
  check(0);
  assert.equal(existsSync(path.join(cwd, cacheFile)), false);
});

test("cached renderer check reuses a success and rechecks changed source, debt and base", t => {
  const { cwd, git, write, debt, check } = setupRepo(t, ["--cache"]);
  const wizard = "client/src/import-wizard.tsx";
  write(wizard, "export function ImportWizard() { return <div />; }\n");
  const paidDebt = { ...baseDebt };
  delete paidDebt[wizard];
  debt(paidDebt);
  git("add", wizard, "scripts/renderer-boundary-debt.json");
  git("commit", "-qm", "pay down wizard debt");
  write(wizard, baseFiles[wizard]);
  debt(baseDebt);

  const panel = "client/src/panel.tsx";
  const changedPanel = baseFiles[panel] + "\n";
  write(panel, changedPanel);
  check(0);
  const cache = path.join(cwd, cacheFile);
  utimesSync(cache, 1, 1);
  check(0);
  assert.equal(statSync(cache).mtimeMs, 1000);

  write(panel, 'import "node:fs";\n' + changedPanel);
  check(1, [panel, '"node:fs"']);
  write(panel, changedPanel);
  debt(paidDebt);
  check(1, [wizard, "client/src/desktop-import.ts", fixMoved]);
  debt(baseDebt);
  check(1, [wizard, "outside the base debt limit"], { CONTRACT_BASE: "HEAD" });
});

test("new renderer type imports of main-only files fail with both filenames and both fixes", t => {
  const { write, debt, check } = setupRepo(t);

  write(
    "client/src/panel.tsx",
    [
      'import type { MainOnlyType } from "./main-helper";',
      "export function Panel(props: { data?: MainOnlyType }) { return <span>{props.data?.secret}</span>; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  debt({ ...baseDebt, "client/src/panel.tsx": ["client/src/main-helper.ts"] });
  check(1, ["client/src/panel.tsx:1", "client/src/main-helper.ts", "outside the base debt limit", fixMoved, fixPreload]);
  debt(baseDebt);

  write(
    "client/src/panel.tsx",
    [
      'import { MainOnlyType } from "./main-helper";',
      "export type Leaked = MainOnlyType;",
      "export function Panel() { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  write(
    "client/src/panel.tsx",
    [
      'export type { PickKind } from "./desktop-import";',
      "export function Panel() { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/desktop-import.ts", fixMoved, fixPreload]);

  write(
    "client/src/panel.tsx",
    [
      'export type Inline = import("./main-helper").MainOnlyType;',
      "export function Panel() { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  write(
    "client/src/panel.tsx",
    [
      'import type { MainOnlyType } from "./main-helper.js";',
      "export function Panel(_props: { data?: MainOnlyType }) { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  write("client/src/main-dir/index.ts", "export interface DirOnly { ok: boolean }\nexport const dirVal = 1;\n");
  write(
    "client/src/main.ts",
    baseFiles["client/src/main.ts"] + 'import { dirVal } from "./main-dir";\nexport const dirOut = dirVal;\n',
  );
  write(
    "client/src/panel.tsx",
    [
      'import type { DirOnly } from "./main-dir";',
      "export function Panel(_props: { d?: DirOnly }) { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/panel.tsx:1", "client/src/main-dir/index.ts", fixMoved, fixPreload]);
});

test("renderer runtime imports of main-only files fail without dropping protection or misreporting debt elimination", t => {
  const { write, debt, check } = setupRepo(t);

  write(
    "client/src/panel.tsx",
    [
      'import { runMainHelper } from "./main-helper";',
      "export function Panel() { return <span>{runMainHelper()}</span>; }",
      "",
    ].join("\n"),
  );
  check(
    1,
    ["client/src/panel.tsx:1", "runtime import of main-only file client/src/main-helper.ts", fixMoved, fixPreload],
    {},
    ["debt cleared"],
  );

  write(
    "client/src/panel.tsx",
    [
      'import { readDesktop } from "./desktop-import";',
      "export function Panel() { void readDesktop(\"a\"); return <span />; }",
      "",
    ].join("\n"),
  );
  check(
    1,
    ["client/src/panel.tsx:1", "runtime import of main-only file client/src/desktop-import.ts", fixMoved, fixPreload],
    {},
    ["debt cleared"],
  );
  write("client/src/panel.tsx", baseFiles["client/src/panel.tsx"]);

  write(
    "client/src/pane-api.ts",
    [
      'import type { StreamEvents } from "./hc-link";',
      'import { openStreams, type PaneAttach } from "./pane-streams";',
      "export function attachPane(req: PaneAttach, events: StreamEvents) { return [req.paneId, events, openStreams()]; }",
      "",
    ].join("\n"),
  );
  check(
    1,
    [
      "client/src/pane-api.ts:2",
      "runtime import of main-only file client/src/pane-streams.ts",
      "debt covers existing type imports only",
      fixMoved,
      fixPreload,
    ],
    {},
    ["debt cleared"],
  );
  debt({ "client/src/import-wizard.tsx": ["client/src/desktop-import.ts"] });
  check(1, [
    "client/src/pane-api.ts:2",
    "client/src/pane-streams.ts",
    "client/src/pane-api.ts:1",
    "client/src/hc-link.ts",
    "client/src/terminal-pool.ts:1",
  ]);
  debt(baseDebt);
  write("client/src/pane-api.ts", baseFiles["client/src/pane-api.ts"]);

  write(
    "client/src/import-wizard.tsx",
    [
      'import { readDesktop, type PickKind } from "./desktop-import";',
      "export function ImportWizard(props: { kind: PickKind }) {",
      "  void readDesktop(props.kind);",
      "  return <div>{props.kind}</div>;",
      "}",
      "",
    ].join("\n"),
  );
  check(
    1,
    [
      "client/src/import-wizard.tsx:1",
      "runtime import of main-only file client/src/desktop-import.ts",
      "debt covers existing type imports only",
      fixMoved,
      fixPreload,
    ],
    {},
    ["debt cleared"],
  );
  write("client/src/import-wizard.tsx", baseFiles["client/src/import-wizard.tsx"]);

  write("client/src/new-shared.ts", "export function sharedTag() { return \"ok\"; }\n");
  write("client/src/main.ts", baseFiles["client/src/main.ts"] + 'import { sharedTag } from "./new-shared";\nexport const mTag = sharedTag();\n');
  write("client/src/panel.tsx", baseFiles["client/src/panel.tsx"] + 'import { sharedTag } from "./new-shared";\nexport const rTag = sharedTag();\n');
  check(0);
});

test("transitive imports via local type-only files fail for main-only, electron, and node builtins", t => {
  const { write, debt, check } = setupRepo(t);

  write(
    "client/src/shared-types.ts",
    [
      'import type { MainOnlyType } from "./main-helper";',
      "export interface SharedContract { version: number; leaked?: MainOnlyType }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/shared-types.ts:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  write(
    "client/src/shared-types.ts",
    [
      'import type { BrowserWindow } from "electron";',
      'import type { Stats } from "node:fs";',
      "export interface SharedContract { version: number; win?: BrowserWindow; stats?: Stats }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/shared-types.ts:1", '"electron"', "client/src/shared-types.ts:2", '"node:fs"', fixMoved, fixPreload]);
  write("client/src/shared-types.ts", baseFiles["client/src/shared-types.ts"]);

  write(
    "client/src/type-barrel.ts",
    'export { MainOnlyType } from "./main-helper";\n',
  );
  write(
    "client/src/panel.tsx",
    [
      'import type { MainOnlyType } from "./type-barrel";',
      "export function Panel(_props: { data?: MainOnlyType }) { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/type-barrel.ts:1", "client/src/main-helper.ts", fixMoved, fixPreload]);

  write("client/src/t2.ts", 'export type { PickKind } from "./desktop-import";\n');
  write("client/src/t1.ts", 'export type { PickKind } from "./t2";\n');
  write(
    "client/src/panel.tsx",
    [
      'import type { PickKind } from "./t1";',
      "export function Panel(_props: { kind?: PickKind }) { return <span />; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/t2.ts:1", "client/src/desktop-import.ts", fixMoved, fixPreload]);

  write("client/src/panel.tsx", baseFiles["client/src/panel.tsx"]);
  write(
    "client/src/type-barrel.ts",
    [
      'export type { PickKind } from "./desktop-import";',
      'export type { StreamEvents } from "./hc-link";',
      'export type { PaneAttach } from "./pane-streams";',
      'export type { BrowserWindow } from "electron";',
      'export type { Stats } from "node:fs";',
      "",
    ].join("\n"),
  );
  write(
    "client/src/import-wizard.tsx",
    [
      'import type { PickKind } from "./type-barrel";',
      "export function ImportWizard(props: { kind: PickKind }) { return <div>{props.kind}</div>; }",
      "",
    ].join("\n"),
  );
  write(
    "client/src/pane-api.ts",
    [
      'import type { PaneAttach, StreamEvents } from "./type-barrel";',
      "export function attachPane(req: PaneAttach, events: StreamEvents) { return [req.paneId, events]; }",
      "",
    ].join("\n"),
  );
  write(
    "client/src/terminal-pool.ts",
    [
      'import type { StreamEvents } from "./type-barrel";',
      "export function createPool(events: StreamEvents) { return events; }",
      "",
    ].join("\n"),
  );
  debt({});
  check(1, [
    "client/src/type-barrel.ts:1",
    "client/src/desktop-import.ts",
    "client/src/type-barrel.ts:2",
    "client/src/hc-link.ts",
    "client/src/type-barrel.ts:3",
    "client/src/pane-streams.ts",
    "client/src/type-barrel.ts:4",
    '"electron"',
    "client/src/type-barrel.ts:5",
    '"node:fs"',
    fixMoved,
    fixPreload,
  ]);
});

test("renderer imports of electron, node builtins, triple-slash directives, and dynamic loaders fail", t => {
  const { write, debt, check } = setupRepo(t);

  const badCases = [
    ['import { ipcRenderer } from "electron";\nexport function Panel() { return <span>{String(ipcRenderer)}</span>; }\n', '"electron"'],
    ['import type { BrowserWindow } from "electron";\nexport function Panel(_w?: BrowserWindow) { return <span />; }\n', '"electron"'],
    ['import type { WebContents } from "electron/main";\nexport function Panel(_w?: WebContents) { return <span />; }\n', '"electron/main"'],
    ['import { readFile } from "node:fs/promises";\nexport function Panel() { return <span>{String(readFile)}</span>; }\n', '"node:fs/promises"'],
    ['import { join } from "path";\nexport function Panel() { return <span>{join("a", "b")}</span>; }\n', '"path"'],
    ['import type { Stats } from "fs";\nexport function Panel(_s?: Stats) { return <span />; }\n', '"fs"'],
    ['export function Panel() { const os = require("os"); return <span>{String(os)}</span>; }\n', '"os"'],
    ['export async function Panel() { return import("node:child_process"); }\n', '"node:child_process"'],
    ['export function Panel() { const fs = globalThis.require("fs"); return <span>{String(fs)}</span>; }\n', '"fs"'],
    ['export function Panel() { const el = window.require("electron"); return <span>{String(el)}</span>; }\n', '"electron"'],
    ['export function Panel() { const m = module.require("path"); return <span>{String(m)}</span>; }\n', '"path"'],
    ['export function Panel() { const m = globalThis["require"]("os"); return <span>{String(m)}</span>; }\n', '"os"'],
    ['export function Panel() { const m = process.getBuiltinModule("node:fs"); return <span>{String(m)}</span>; }\n', '"node:fs"'],
    ['export function Panel() { const m = globalThis.process.getBuiltinModule("path"); return <span>{String(m)}</span>; }\n', '"path"'],
    ['/// <reference types="node" />\nexport function Panel() { return <span />; }\n', '"node"'],
    ['/// <reference types="electron" />\nexport function Panel() { return <span />; }\n', '"electron"'],
    ['/// <reference path="./desktop-import.ts" />\nexport function Panel() { return <span />; }\n', "client/src/desktop-import.ts"],
  ];

  for (const [source, expectedSpec] of badCases) {
    write("client/src/panel.tsx", source);
    check(1, ["client/src/panel.tsx", expectedSpec, fixMoved, fixPreload]);
  }

  write("client/src/panel.tsx", baseFiles["client/src/panel.tsx"]);
  debt({ ...baseDebt, "client/src/panel.tsx": ["electron"] });
  check(1, ["cannot record electron or Node built-ins", "electron"]);
  debt({ ...baseDebt, "client/src/panel.tsx": ["fs"] });
  check(1, ["cannot record electron or Node built-ins", "fs"]);
});

test("eliminating recorded debt requires lowering the debt file", t => {
  const { write, debt, check } = setupRepo(t);

  write(
    "client/src/pane-api.ts",
    [
      'import type { StreamEvents } from "./hc-link";',
      "export function attachPane(paneId: string, events: StreamEvents) { return [paneId, events]; }",
      "",
    ].join("\n"),
  );
  check(1, ["client/src/pane-api.ts -> client/src/pane-streams.ts", "reduce debt", "scripts/renderer-boundary-debt.json"]);

  debt({
    ...baseDebt,
    "client/src/pane-api.ts": ["client/src/hc-link.ts"],
  });
  check(0);

  write(
    "client/src/import-wizard.tsx",
    [
      "export function ImportWizard(props: { kind: string }) { return <div>{props.kind}</div>; }",
      "",
    ].join("\n"),
  );
  debt({
    ...baseDebt,
    "client/src/import-wizard.tsx": [],
    "client/src/pane-api.ts": ["client/src/hc-link.ts"],
  });
  check(1, ["must be a nonempty array", "remove the entire key"]);

  debt({
    "client/src/pane-api.ts": ["client/src/hc-link.ts"],
    "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
  });
  check(0);
});

test("renames with git mv pass when debt updates and copies fail", t => {
  const { cwd, git, write, debt, check } = setupRepo(t);

  git("mv", "client/src/import-wizard.tsx", "client/src/wizard-renamed.tsx");
  write(
    "client/src/renderer.tsx",
    baseFiles["client/src/renderer.tsx"].replace("./import-wizard", "./wizard-renamed"),
  );
  check(1, ["client/src/wizard-renamed.tsx:1", "client/src/import-wizard.tsx -> client/src/desktop-import.ts"]);

  debt({
    "client/src/wizard-renamed.tsx": ["client/src/desktop-import.ts"],
    "client/src/pane-api.ts": ["client/src/hc-link.ts", "client/src/pane-streams.ts"],
    "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
  });
  check(0);

  git("mv", "client/src/pane-streams.ts", "client/src/pane-stream-hub.ts");
  write("client/src/main.ts", baseFiles["client/src/main.ts"].replace("./pane-streams", "./pane-stream-hub"));
  write("client/src/pane-api.ts", baseFiles["client/src/pane-api.ts"].replace("./pane-streams", "./pane-stream-hub"));
  debt({
    "client/src/wizard-renamed.tsx": ["client/src/desktop-import.ts"],
    "client/src/pane-api.ts": ["client/src/hc-link.ts", "client/src/pane-stream-hub.ts"],
    "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
  });
  check(0);

  write("client/src/wizard-copy.tsx", baseFiles["client/src/import-wizard.tsx"]);
  write(
    "client/src/renderer.tsx",
    [
      'import { ImportWizard } from "./wizard-renamed";',
      'import { ImportWizard as WizardCopy } from "./wizard-copy";',
      'import { attachPane } from "./pane-api";',
      'import { createPool } from "./terminal-pool";',
      'import { Panel } from "./panel";',
      "export function renderApp() {",
      "  return [ImportWizard, WizardCopy, attachPane, createPool, <Panel contract={{ version: 1 }} />];",
      "}",
      "",
    ].join("\n"),
  );
  debt({
    "client/src/wizard-renamed.tsx": ["client/src/desktop-import.ts"],
    "client/src/wizard-copy.tsx": ["client/src/desktop-import.ts"],
    "client/src/pane-api.ts": ["client/src/hc-link.ts", "client/src/pane-stream-hub.ts"],
    "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
  });
  check(1, ["client/src/wizard-copy.tsx:1", "outside the base debt limit"]);
  rmSync(path.join(cwd, "client/src/wizard-copy.tsx"));
});

test("branches behind integration pass without rebase and CONTRACT_BASE overrides base ref", t => {
  const { git, write, debt, check } = setupRepo(t);

  git("checkout", "-q", "-b", "integration-head", "origin/main");
  write(
    "client/src/import-wizard.tsx",
    "export function ImportWizard(props: { kind: string }) { return <div>{props.kind}</div>; }\n",
  );
  debt({
    "client/src/pane-api.ts": ["client/src/hc-link.ts", "client/src/pane-streams.ts"],
    "client/src/terminal-pool.ts": ["client/src/hc-link.ts"],
  });
  git("add", "client/src/import-wizard.tsx", "scripts/renderer-boundary-debt.json");
  git("commit", "-qm", "integration paid down debt");
  git("update-ref", "refs/remotes/origin/main", "HEAD");

  git("checkout", "-q", "feature");
  check(0);

  git("branch", "custom-base", "HEAD");
  check(0, [], { CONTRACT_BASE: "custom-base" });
  check(
    1,
    ["Cannot find base branch origin/gone", "git fetch origin", "CONTRACT_BASE"],
    { CONTRACT_BASE: "origin/gone" },
  );
});

test("a single commit without remotes still rejects a renderer import of Node", t => {
  const { git, write, check } = setupRepo(t);
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0);
  write("client/src/panel.tsx", 'import fs from "node:fs";');
  check(1, ["client/src/panel.tsx", "node:fs"]);
});
