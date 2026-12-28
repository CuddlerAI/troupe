import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { desktopHcEnv } from "../src/hc-session";
import { controlHcCommand } from "../src/process-pipe";
import { readManagerTerminal, readPreparation } from "../src/read-terminal";

async function controlHost(t: TestContext) {
  const bin = await mkdtemp(join(tmpdir(), "tp-read-screen-"));
  t.after(() => rm(bin, { recursive: true, force: true }));
  await writeFile(join(bin, "ssh"), '#!/bin/sh\nwhile test "$1" != --; do shift || exit 1; done\nshift 2\nexec /bin/sh -c "$*"\n', { mode: 0o700 });
  await writeFile(join(bin, "herdr-core"), [
    "#!/bin/sh", 'test "$HC_SESSION" = "${EXPECTED_SESSION:-troupe}" || exit 1',
    'test "$HC_SOCKET" = "$EXPECTED_SOCKET" || exit 1',
    'if test "$1" = connect; then echo "$HC_SESSION"; exit; fi',
    'if test "$1 $2 $3 $4" = "get --json -- primary/t1"; then echo \'{"labels":{"troupe-worktree":"wt:demo","troupe-prepare":"1"}}\'; exit; fi',
    'if test "$1 $2 $3 $4" = "get --json -- primary/m1"; then echo \'{"labels":{"troupe-session":"session:demo"}}\'; exit; fi',
    'test "$1 $2 $3 $4" = "read --lines 100 --" || exit 1',
    'case "$5" in primary/t1) printf \'build\\nexit 19\\n\';; primary/m1) printf \'● Reading login page\\n\';; *) exit 2;; esac', "",
  ].join("\n"), { mode: 0o700 });
  return { PATH: bin, TROUPE_CONTROL_HOST: "control" };
}

test("desktop and remote hc commands honor the same session and use its matching socket", async t => {
  const host = await controlHost(t);
  const socket = "fixture.sock";
  const cases = [
    { selected: "tp-explicit", inherited: "tp-inherited", session: "tp-explicit", socket: undefined },
    { selected: "tp-explicit", inherited: undefined, session: "tp-explicit", socket: undefined },
    { selected: "tp-same", inherited: "tp-same", session: "tp-same", socket },
    { selected: "", inherited: "tp-inherited", session: "tp-inherited", socket },
    { selected: "", inherited: "", session: "troupe", socket },
    { selected: undefined, inherited: undefined, session: "troupe", socket },
  ];
  for (const entry of cases) {
    const env = {
      ...host, PATH: `${host.PATH}:/bin`, TROUPE_HC_SESSION: entry.selected, HC_SESSION: entry.inherited,
      HC_SOCKET: socket, EXPECTED_SESSION: entry.session, EXPECTED_SOCKET: entry.socket,
    };
    const desktop = desktopHcEnv(env);
    assert.equal(desktop.HC_SESSION, entry.session);
    assert.equal(desktop.HC_SOCKET, entry.socket);
    const [program, ...args] = controlHcCommand(env)!;
    assert.equal(execFileSync(program, args, { env, encoding: "utf8" }).trim(), entry.session);
    assert.equal(await readPreparation("primary/t1", "wt:demo", env), "build\nexit 19\n");
  }
});

test("Read setup terminal address from control plane preserving newlines and remote route", async t => {
  const env = await controlHost(t);
  assert.equal(await readPreparation("primary/t1", "wt:demo", env), "build\nexit 19\n");
  await assert.rejects(readPreparation("primary/t1", "wt:other", env), /does not match/);
  await assert.rejects(readPreparation("primary/m1", "wt:demo", env), /does not match/);
  await assert.rejects(readPreparation("primary/missing", "wt:demo", env), /Failed to read terminal/);
});

test("Verify Session ownership before reading Manager terminal screens", async t => {
  const env = await controlHost(t);
  assert.equal(await readManagerTerminal("primary/m1", "session:demo", env), "● Reading login page\n");
  await assert.rejects(readManagerTerminal("primary/m1", "session:other", env), /Terminal does not match this Session Manager/);
  await assert.rejects(readManagerTerminal("primary/t1", "session:demo", env), /Terminal does not match this Session Manager/);
  await assert.rejects(readManagerTerminal("primary/t1", undefined as never, env), /Terminal does not match this Session Manager/);
  await assert.rejects(readManagerTerminal("primary/missing", "session:demo", env), /Failed to read terminal/);
  await assert.rejects(readManagerTerminal("primary/m1\nprimary/t1", "session:demo", env), /Invalid Manager terminal address/);
  await assert.rejects(readManagerTerminal("primary/m1", "session:demo", { ...env, TROUPE_CONTROL_COMMAND: '["node"]' }),
    /Custom control-plane command does not provide Manager terminal reader/);
});

test("both terminal readers use the selected profile for every SSH call", async t => {
  const env = await controlHost(t);
  await writeFile(join(env.PATH, "ssh"), [
    "#!/bin/sh",
    'while test "$1" != "-p"; do test "$#" -gt 1 || exit 1; shift; done',
    'test "$1 $2 $3 $4 $5 $6 $7 $8" = "-p 2222 -l dev -J gateway -- office" || exit 1',
    'shift 8; exec /bin/sh -c "$1"',
  ].join("\n"), { mode: 0o700 });
  const profile = { name: "Office", host: "office", port: 2222, user: "dev", proxyJump: "gateway" };
  assert.equal(await readPreparation("primary/t1", "wt:demo", { PATH: env.PATH }, profile), "build\nexit 19\n");
  assert.equal(await readManagerTerminal("primary/m1", "session:demo", { PATH: env.PATH }, profile), "● Reading login page\n");
});

test("local control reads both terminal types without SSH, checks labels and honors cancellation", async t => {
  const { PATH } = await controlHost(t);
  await rm(join(PATH, "ssh"));
  const env = { HOME: PATH, PATH, TROUPE_HC_SESSION: "tp-read", HC_SESSION: "unrelated", HC_SOCKET: "wrong", EXPECTED_SESSION: "tp-read" };
  const target = { name: "This machine", id: "local", kind: "local", host: "dev" } as const;
  assert.equal(await readPreparation("primary/t1", "wt:demo", env, target), "build\nexit 19\n");
  assert.match(await readManagerTerminal("primary/m1", "session:demo", env, target), /Reading login page/);
  await assert.rejects(readPreparation("primary/t1", "wt:other", env, target), /does not match/);
  await assert.rejects(readManagerTerminal("primary/m1", "session:other", env, target), /does not match/);
  await assert.rejects(readManagerTerminal("primary/m1", "session:demo", env, target, AbortSignal.abort()));
});
