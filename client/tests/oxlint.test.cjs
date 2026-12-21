const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

test("the client lint script checks React hooks, explicit any and imported Promise results", t => {
  const client = path.resolve(__dirname, "..");
  const cwd = mkdtempSync(path.join(client, "../troupe-oxlint-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  for (const file of ["package.json", "tsconfig.json", ".oxlintrc.json"]) {
    copyFileSync(path.join(client, file), path.join(cwd, file));
  }
  mkdirSync(path.join(cwd, "src"));
  writeFileSync(path.join(cwd, "src/service.ts"), "export const refresh = () => Promise.resolve(1);");
  const view = path.join(cwd, "src/Pane.tsx");
  const imports = 'import { useEffect, useState } from "react";\nimport { refresh } from "./service";\n';
  writeFileSync(view, imports + `export function Pane({ value }: { value: any }) {
    if (value) useState(0);
    useEffect(() => { console.log(value); }, []);
    refresh();
    return null;
  }`);

  const lint = () => spawnSync("npm", ["run", "--silent", "lint", "--", "--format=unix"], { cwd, encoding: "utf8" });
  const broken = lint();
  const diagnostics = broken.stdout + broken.stderr;
  assert.equal(broken.status, 1, diagnostics);
  for (const rule of ["no-explicit-any", "rules-of-hooks", "exhaustive-deps", "no-floating-promises"]) {
    assert.ok(diagnostics.includes(rule), `missing ${rule} in:\n${diagnostics}`);
  }

  writeFileSync(view, imports + `export function Pane({ value }: { value: string }) {
    const [count] = useState(0);
    useEffect(() => { console.log(value, count); }, [value, count]);
    return <button onClick={async () => { await refresh(); }}>Refresh</button>;
  }`);
  const fixed = lint();
  assert.equal(fixed.status, 0, fixed.stdout + fixed.stderr);
});
