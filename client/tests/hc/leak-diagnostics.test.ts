import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, rmdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { hcConnection, remoteEnv, remotes } from "./fixture";

test("Leak checks associate local and worker connections with the current test and cores", t => {
  const worker = remotes.find(item => item.name === "worker");
  assert.ok(worker);
  const localPid = readFileSync(join(process.env.HOME!, "core.pid"), "utf8").trim();
  const remotePid = readFileSync(join(dirname(worker.socket), "core.pid"), "utf8").trim();
  assert.notEqual(localPid, remotePid);

  const repo = process.cwd();
  const cwd = mkdtempSync(join(process.env.HOME!, "node-client-"));
  const manifest = mkdtempSync(join(process.env.HOME!, "manifest-"));
  t.after(() => rmSync(manifest, { recursive: true, force: true }));
  writeFileSync(join(manifest, "local"), process.env.HOME!);
  writeFileSync(join(manifest, "worker"), dirname(worker.socket));
  try {
    process.chdir(cwd);
    for (const env of [process.env, remoteEnv(worker.name)]) {
      const pipe = hcConnection(t, env)(() => {}, () => {});
      t.after(() => pipe.close());
    }
  } finally {
    process.chdir(repo);
    rmdirSync(cwd);
  }

  const scanEnv = { ...process.env };
  delete scanEnv.TP_HC_FIXTURE_MANIFEST;
  const scan = spawnSync("python3.11", ["scripts/check-hc-leaks.py", "--manifest", manifest], {
    encoding: "utf8",
    env: scanEnv,
  });
  assert.equal(scan.status, 1, scan.stderr);
  for (const [session, pid] of [[process.env.HC_SESSION, localPid], [worker.session, remotePid]]) {
    const line = scan.stdout.split("\n").find(row => row.includes(`cwd=${cwd} (deleted) HC_SESSION=${session} `));
    assert.ok(line, scan.stdout);
    assert.ok(line.includes(`creator=${t.name}@`), line);
    assert.ok(line.includes(`core.pid=${pid} `), line);
    t.diagnostic(line);
  }
});
