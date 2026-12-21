import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { Terminal } from "@xterm/headless";
import { HcLink } from "../src/hc-link";
import { processPipe } from "../src/process-pipe";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import { HISTORY_LINES, HOT_TERMINALS, TERMINAL_MEMORY, WEBGL_CONTEXTS } from "../src/terminal-tiers";
import { headlessSource } from "../tests/hc/headless";
import { COLD_LIMIT_MS, delay, ECHO_LIMIT_MS, fill, flood, Keys, now, option, summary, tapKeys, TimerStall, type Typing, until } from "./measure";

assert.match(process.env.HC_SESSION ?? "", /^tp-/, "Only run this benchmark in an isolated hc session started by with-hc");

const PANES = 12;
const KEYS = Number(option("keys", "200"));
const SWITCHES = Number(option("switches", "20"));
const JSON_OUT = option("json", "");
const COLS = 100;
const ROWS = 30;

let keyWrittenAt: number | undefined;
let typed = 0;

async function connect() {
  let state = "";
  const link = new HcLink(tapKeys(processPipe(["hc", "connect"], "hc", process.env), at => { keyWrittenAt = at; }), next => { state = next; });
  link.start();
  await until(() => state === "connected", "hc connection");
  return link;
}

async function start(link: HcLink, paneId: string, argv: string[]): Promise<PaneTarget> {
  const result = await link.call("terminal.run", {
    argv, size: { cols: COLS, rows: ROWS }, labels: { "troupe-pane": paneId }, no_notify: true,
  });
  return { paneId, hcMachineId: null, hcTerminalId: result.address };
}

function settled(pool: TerminalPool, panes: PaneTarget[]) {
  return panes.every(pane => {
    const terminal = pool.terminal(pane.paneId);
    return terminal?.status.kind === "live" && !!terminal.feed?.settled;
  });
}

const loop = new TimerStall();
const traced = {
  begin() {
    loop.reset();
    keyWrittenAt = undefined;
  },
  end: () => ({ writtenAt: keyWrittenAt, stalls: [loop.max()] }),
};

async function bare(link: HcLink, panes: PaneTarget[]) {
  let watch: Parameters<Typing["watch"]>[0] = () => false;
  const streams = panes.map((pane, index) => {
    const stream = link.attach({ terminal: pane.hcTerminalId, paneId: pane.paneId, cols: COLS, rows: ROWS, history: HISTORY_LINES }, {
      paint() {}, size() {}, waiting() {}, closed() {},
      data(chunk, receivedAt) {
        if (index === 0) watch(chunk, receivedAt, now());
        stream.credit(chunk.length);
      },
    });
    return stream;
  });
  const keys = new Keys(Math.ceil(KEYS / 2), typed);
  const result = await keys.run({ ...traced, type: bytes => streams[0].input(bytes), watch: seen => { watch = seen; } });
  typed = keys.typed;
  for (const stream of streams) stream.close();
  return result.totals;
}

async function echo(link: HcLink) {
  const script = join(process.env.HOME!, "flood.py");
  writeFileSync(script, flood);
  const panes = await Promise.all(Array.from({ length: PANES }, (_, index) =>
    start(link, `pane:flood${index}`, ["python3.11", script])));
  const before = await bare(link, panes);
  const { source } = headlessSource(link);
  const pool = new TerminalPool(source);
  pool.show("wt:flood", panes);
  for (const pane of panes) pool.terminal(pane.paneId)!.fitted(COLS, ROWS);
  await until(() => panes.every(pane => pool.terminal(pane.paneId)!.status.kind === "live"), "12 Panes connected");
  const typing = pool.terminal(panes[0].paneId)!;
  pool.focus(panes[0].paneId);
  let parsed = 0;
  let watch: Parameters<Typing["watch"]>[0] = () => false;
  for (const pane of panes) {
    pool.terminal(pane.paneId)!.feed!.probe = (chunk, receivedAt, parsedAt) => {
      parsed += chunk.length;
      if (pane === panes[0]) watch(chunk, receivedAt, parsedAt);
    };
  }
  const began = now();
  const keys = new Keys(KEYS, typed);
  const { hits: _hits, totals: _totals, ...result } = await keys.run({ ...traced, type: bytes => typing.type(bytes), watch: seen => { watch = seen; } });
  typed = keys.typed;
  const seconds = (now() - began) / 1000;
  pool.keep(new Set());
  const after = await bare(link, panes);
  for (const pane of panes) await link.call("terminal.kill", { terminal: pane.hcTerminalId });
  return {
    ...result, bareEndToEnd: summary([...before, ...after]), bareBefore: summary(before), bareAfter: summary(after),
    parsedMiBPerSecond: Math.round(parsed / seconds / 1024 / 1024 * 10) / 10,
  };
}

async function worktree(link: HcLink, name: string, count: number) {
  const panes = await Promise.all(Array.from({ length: count }, (_, index) =>
    start(link, `pane:${name}${index}`, ["sh", "-c", fill(name, HISTORY_LINES + 500)])));
  for (const pane of panes) {
    for (;;) {
      const read = await link.call("terminal.read", { terminal: pane.hcTerminalId, lines: 0 });
      if (read.text.includes(`${name} ${HISTORY_LINES + 499} `)) break;
      await delay(20);
    }
  }
  return panes;
}

async function matches(link: HcLink, screenOf: (paneId: string) => { viewport(): string[] }, panes: PaneTarget[]) {
  for (const pane of panes) {
    const read = await link.call("terminal.read", { terminal: pane.hcTerminalId, lines: 0 });
    const viewport = screenOf(pane.paneId).viewport();
    assert.ok(viewport.length >= ROWS - 1, "Incomplete screen");
    assert.deepEqual(viewport, read.text.replace(/\n+$/, "").split("\n").slice(-viewport.length));
  }
}

async function switching(link: HcLink, hot: number) {
  const a = await worktree(link, "a", 6);
  const b = await worktree(link, "b", 6);
  const { source, screen, attaches } = headlessSource(link);
  const pool = new TerminalPool(source, undefined, { webgl: WEBGL_CONTEXTS, hot });
  const show = (id: string, panes: PaneTarget[]) => {
    pool.show(id, panes);
    for (const pane of panes) pool.terminal(pane.paneId)!.fitted(COLS, ROWS);
  };
  show("wt:a", a);
  await until(() => settled(pool, a), "a connected");
  show("wt:b", b);
  await until(() => settled(pool, b), "b connected");
  const times: number[] = [];
  let historyLines = Infinity;
  for (let round = 0; round < SWITCHES; round++) {
    const [id, panes] = round % 2 ? ["wt:b", b] as const : ["wt:a", a] as const;
    const attached = attaches();
    const began = now();
    show(id, panes);
    if (hot) {
      times.push(now() - began);
      assert.equal(attaches(), attached, "Hot Worktree reconnected");
      assert.ok(settled(pool, panes), "Hot Worktree still had pending screen updates on return");
    } else {
      await until(() => settled(pool, panes), "Cold Worktree restored");
      times.push(now() - began);
      assert.equal(attaches(), attached + panes.length);
    }
    await matches(link, screen, panes);
    for (const pane of panes) historyLines = Math.min(historyLines, screen(pane.paneId).terminal.buffer.active.baseY);
    await delay(50);
  }
  pool.keep(new Set());
  for (const pane of [...a, ...b]) await link.call("terminal.kill", { terminal: pane.hcTerminalId });
  return { switches: SWITCHES, panes: 6, historyLines, ms: summary(times) };
}

async function memory() {
  const collect = (globalThis as { gc?: () => void }).gc;
  if (!collect) return undefined;
  const used = async () => {
    for (let pass = 0; pass < 3; pass++) {
      collect();
      await delay(100);
    }
    const usage = process.memoryUsage();
    return usage.heapUsed + usage.arrayBuffers;
  };
  const before = await used();
  const line = "m".repeat(COLS - 1) + "\r\n";
  const terminals = await Promise.all(Array.from({ length: 16 }, async () => {
    const terminal = new Terminal({ cols: COLS, rows: ROWS, scrollback: HISTORY_LINES, allowProposedApi: true });
    await new Promise<void>(written => terminal.write(line.repeat(HISTORY_LINES + ROWS), written));
    return terminal;
  }));
  const each = (await used() - before) / terminals.length;
  for (const terminal of terminals) terminal.dispose();
  return Math.round(each / 1024 / 1024 * 100) / 100;
}

async function main() {
  const link = await connect();
  const echoed = await echo(link);
  const hot = await switching(link, HOT_TERMINALS);
  const cold = await switching(link, 0);
  link.stop();
  const terminalMiB = await memory();
  const result = { echo: echoed, hot, cold, terminalMiB };
  console.log(`Echo under full load on ${PANES} Panes. Sent ${echoed.keys} keys to one Pane, lost ${echoed.lost}. Troupe overhead P50 ${echoed.own.p50} ms / P95 ${echoed.own.p95} ms / max ${echoed.own.max} ms (limit ${ECHO_LIMIT_MS} ms)`);
  console.log(`      For each key, sum input to hc pipe write (P95 ${echoed.parts.key.p95} ms), echo read to parse completion (P95 ${echoed.parts.echo.p95} ms) and longest event loop stall (P95 ${echoed.parts.stalls[0].p95} ms)`);
  console.log(`      Key to parsed echo P50 ${echoed.endToEnd.p50} ms / P95 ${echoed.endToEnd.p95} ms, including hc and producer P50 ${echoed.parts.hc.p50} ms. Raw connection with immediate credit and no parsing on the same terminals P50 ${echoed.bareEndToEnd.p50} ms / P95 ${echoed.bareEndToEnd.p95} ms (first half P50 ${echoed.bareBefore.p50}, second half P50 ${echoed.bareAfter.p50}). Parsed ${echoed.parsedMiBPerSecond} MiB/s`);
  console.log(`Hot Worktree with ${hot.panes} Panes, ${hot.switches} switches. No reconnects, screens match hc. Switch P95 ${hot.ms.p95} ms / max ${hot.ms.max} ms`);
  console.log(`Cold Worktree with ${cold.panes} Panes, ${cold.switches} switches. Each reconnect restored the screen and at least ${cold.historyLines} lines. P50 ${cold.ms.p50} ms / P95 ${cold.ms.p95} ms / max ${cold.ms.max} ms (limit ${COLD_LIMIT_MS} ms)`);
  if (terminalMiB !== undefined)
    console.log(`Memory per terminal with ${HISTORY_LINES} history lines and ${COLS} columns is about ${terminalMiB} MiB. Budget ${TERMINAL_MEMORY / 1024 / 1024} MiB per terminal, up to ${HOT_TERMINALS} hot terminals`);
  if (JSON_OUT) writeFileSync(JSON_OUT, JSON.stringify(result, null, 2));
  const failures = [
    echoed.lost > 0 && `Lost ${echoed.lost} echoed keys`,
    echoed.own.p95 >= ECHO_LIMIT_MS && `Echo P95 ${echoed.own.p95} ms exceeds ${ECHO_LIMIT_MS} ms`,
    cold.ms.p95 >= COLD_LIMIT_MS && `Cold switch P95 ${cold.ms.p95} ms exceeds ${COLD_LIMIT_MS} ms`,
    cold.historyLines < HISTORY_LINES && `Cold switch restored ${cold.historyLines} history lines, expected ${HISTORY_LINES}`,
    hot.historyLines < HISTORY_LINES && `Hot Worktree kept ${hot.historyLines} history lines, expected ${HISTORY_LINES}`,
    terminalMiB !== undefined && terminalMiB * 1024 * 1024 > TERMINAL_MEMORY && `Terminal memory ${terminalMiB} MiB exceeds ${TERMINAL_MEMORY / 1024 / 1024} MiB budget`,
  ].filter(Boolean);
  for (const failure of failures) console.error(`Failed: ${failure}`);
  process.exit(failures.length ? 1 : 0);
}

main().catch(error => {
  console.error(error);
  process.exit(2);
});
