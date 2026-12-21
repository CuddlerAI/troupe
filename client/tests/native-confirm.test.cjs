const assert = require("node:assert/strict");
const { readFileSync, readdirSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");

const nativeConfirm = /\b(?:window|globalThis|self)\s*(?:\??\.\s*confirm|(?:\?\.\s*)?\[\s*(["'])confirm\1\s*\])\s*(?:\?\.\s*)?\(/;

test("recognizes direct and optional native confirmation calls", () => {
  for (const call of ["window.confirm()", "globalThis?.confirm()", "self.confirm?.()", "window['confirm']()",
    'globalThis?.["confirm"]?.()', "self[\n'confirm'\n]()"]) {
    assert.ok(nativeConfirm.test(call), call);
  }
  for (const source of ['confirm({ title: "Remove" }, remove)', "dialog.confirm()", "window[confirm]()", "self.confirmation()"]) {
    assert.equal(nativeConfirm.test(source), false, source);
  }
});

test("client actions use the in-app confirmation dialog", () => {
  const src = join(__dirname, "../src");
  const offenders = readdirSync(src, { recursive: true })
    .filter(path => /\.[cm]?[jt]sx?$/.test(path))
    .filter(path => nativeConfirm.test(readFileSync(join(src, path), "utf8")));
  assert.deepEqual(offenders, [], "Replace the native confirm call with useConfirmDialog in the listed client files.");
});
