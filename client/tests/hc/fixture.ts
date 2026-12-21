import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import type { TestContext } from "node:test";
import { HcLink, type AttachRequest, type StreamEnd, type StreamEvents } from "../../src/hc-link";
import { processPipe } from "../../src/process-pipe";
import type { OpenPipe, Pipe } from "../../src/stdio";

const session = process.env.HC_SESSION ?? "";
assert.match(session, /^tp-/, "Run only in an isolated hc session started by with-hc");
assert.ok(process.env.HC_SOCKET, "Missing HC_SOCKET for isolated session");

export const remotes: { name: string; session: string; socket: string; pid: number }[] = JSON.parse(process.env.TP_HC_REMOTES ?? "[]");

export function hcConnection(t: TestContext, env: NodeJS.ProcessEnv = process.env): OpenPipe {
  return processPipe(["hc", "connect"], "hc", { ...env, TP_HC_FIXTURE_CREATOR: `${t.name}@${env.TP_HC_FIXTURE_CREATOR}` });
}

function hcPipe(t: TestContext, env?: NodeJS.ProcessEnv) {
  let current: Pipe | undefined;
  let end: ((reason: string) => void) | undefined;
  const open: OpenPipe = (data, ended) => {
    end = ended;
    current = hcConnection(t, env)(data, ended);
    return current;
  };
  return { open, cut() { current?.close(); end?.("Test disconnected pipe"); } };
}

export function remoteEnv(name: string): NodeJS.ProcessEnv {
  const remote = remotes.find(item => item.name === name);
  assert.ok(remote, `with-hc did not start ${name}`);
  return { ...process.env, HC_SESSION: remote.session, HC_SOCKET: remote.socket, TP_HC_CORE_PID: String(remote.pid) };
}

export async function connect(t: TestContext, env?: NodeJS.ProcessEnv) {
  const pipe = hcPipe(t, env);
  const states: string[] = [];
  const link = new HcLink(pipe.open, state => states.push(state), 50);
  t.after(() => link.stop());
  link.start();
  await until(() => states.at(-1) === "connected");
  return { link, states, cut: pipe.cut };
}

export async function until(done: () => boolean, what = "condition", ms = 10_000) {
  const deadline = Date.now() + ms;
  while (!done()) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for ${what}`);
    await delay(5);
  }
}

export async function run(link: HcLink, paneId: string, script: string, on?: string, cols = 80, rows = 24): Promise<string> {
  const result = await link.call("terminal.run", {
    argv: ["sh", "-c", script], size: { cols, rows }, labels: { "troupe-pane": paneId }, no_notify: true,
    ...(on ? { on } : {}),
  });
  return result.address;
}

export class Capture implements StreamEvents {
  paints: [number, number][] = [];
  chunks: Uint8Array[] = [];
  sizes: [number, number][] = [];
  waits: string[] = [];
  end?: StreamEnd;
  bytes = 0;
  paint(cols: number, rows: number) { this.paints.push([cols, rows]); this.chunks = []; }
  data(bytes: Uint8Array) { this.chunks.push(bytes); this.bytes += bytes.length; }
  size(cols: number, rows: number) { this.sizes.push([cols, rows]); }
  waiting(detail: string) { this.waits.push(detail); }
  closed(end: StreamEnd) { this.end = end; }
  text() { return Buffer.concat(this.chunks).toString("latin1"); }
}

export function request(terminal: string, paneId: string, history = 0, cols = 80, rows = 24): AttachRequest {
  return { terminal, paneId, cols, rows, history };
}

export function dropLine(name: string) {
  const remote = remotes.find(item => item.name === name);
  assert.ok(remote, `with-hc did not start ${name}`);
  const core = process.env.TP_HC_CORE_PID;
  assert.match(core ?? "", /^\d+$/);
  const children = (pid: string) => {
    try { return execFileSync("pgrep", ["-P", pid]).toString().split("\n").filter(Boolean); }
    catch { return []; }
  };
  const lines = children(core!).filter(pid => {
    const command = readFileSync(`/proc/${pid}/cmdline`).toString();
    return command.includes(`HC_SESSION=${remote.session}`) && command.includes(" sh -c");
  });
  assert.equal(lines.length, 1, "Expected one route to remote session");
  const doomed: string[] = [];
  for (let frontier = lines; frontier.length; frontier = frontier.flatMap(children)) doomed.push(...frontier);
  for (const pid of doomed) {
    try { process.kill(Number(pid), "SIGKILL"); } catch { continue; }
  }
}
