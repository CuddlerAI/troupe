import "@xterm/xterm/css/xterm.css";
import { paneSource, type PaneApi } from "../src/pane-api";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import { HISTORY_LINES, HOT_TERMINALS, WEBGL_CONTEXTS } from "../src/terminal-tiers";
import { XtermScreen } from "../src/xterm-screen";
import { COLD_LIMIT_MS, ECHO_LIMIT_MS, Keys, delay, fill, now, summary, until, type KeyTrace } from "./measure";

interface Bench {
  hc(method: string, params: unknown): Promise<any>;
  setup(): Promise<{ flood: string[]; keys: number; switches: number }>;
  clock(): Promise<number>;
  shot(name: string): Promise<void>;
  bare(panes: PaneTarget[], count: number, typed: number): Promise<{ totals: number[]; typed: number }>;
  keyBegin(): Promise<void>;
  keyEnd(): Promise<KeyTrace>;
  memory(): Promise<number>;
  log(text: string): void;
  done(result: unknown): void;
}
declare const window: Window & { troupe: { panes: PaneApi }; bench: Bench; gc?: () => void };

const bench = window.bench;
const grid = document.getElementById("grid")!;
const screens = new Map<string, XtermScreen>();
const hot = new URLSearchParams(location.search).get("hot");
const pool = new TerminalPool(paneSource(window.troupe.panes, terminal => {
  const screen = new XtermScreen(terminal);
  screens.set(terminal.target.paneId, screen);
  return screen;
}), undefined, { webgl: WEBGL_CONTEXTS, hot: hot === null ? HOT_TERMINALS : Number(hot) });

let unmount: (() => void)[] = [];

function frame() {
  return new Promise<number>(resolve => requestAnimationFrame(() => resolve(now())));
}

function show(id: string, panes: PaneTarget[], columns: number) {
  for (const leave of unmount) leave();
  grid.replaceChildren();
  grid.style.gridTemplateColumns = `repeat(${columns}, 1fr)`;
  pool.show(id, panes);
  unmount = panes.map(pane => {
    const cell = grid.appendChild(document.createElement("div"));
    return screens.get(pane.paneId)!.mount(cell, { focused: () => pool.focus(pane.paneId), blurred: () => pool.blur(pane.paneId) });
  });
}

function settled(panes: PaneTarget[]) {
  return panes.every(pane => {
    const terminal = pool.terminal(pane.paneId);
    return terminal?.status.kind === "live" && !!terminal.feed?.settled;
  });
}

async function start(paneId: string, argv: string[]): Promise<PaneTarget> {
  const result = await bench.hc("terminal.run", { argv, size: { cols: 100, rows: 30 }, labels: { "troupe-pane": paneId }, no_notify: true });
  return { paneId, hcMachineId: null, hcTerminalId: result.address };
}

async function kill(panes: PaneTarget[]) {
  for (const pane of panes) await bench.hc("terminal.kill", { terminal: pane.hcTerminalId });
}

async function worktree(name: string, count: number) {
  const panes = await Promise.all(Array.from({ length: count }, (_, index) =>
    start(`pane:${name}${index}`, ["sh", "-c", fill(name, HISTORY_LINES + 500)])));
  for (const pane of panes) {
    for (;;) {
      const read = await bench.hc("terminal.read", { terminal: pane.hcTerminalId, lines: 0 });
      if (read.text.includes(`${name} ${HISTORY_LINES + 499} `)) break;
      await delay(20);
    }
  }
  return panes;
}

function viewport(paneId: string) {
  const buffer = screens.get(paneId)!.terminal.buffer.active;
  const lines: string[] = [];
  for (let row = buffer.baseY; row < buffer.length; row++) lines.push(buffer.getLine(row)!.translateToString(true));
  while (lines.length && !lines.at(-1)) lines.pop();
  return lines;
}

async function matches(panes: PaneTarget[], shown: Map<string, string[]>) {
  for (const pane of panes) {
    const read = await bench.hc("terminal.read", { terminal: pane.hcTerminalId, lines: 0 });
    const lines = shown.get(pane.paneId)!;
    const expected = read.text.replace(/\n+$/, "").split("\n").slice(-lines.length);
    if (lines.length < 5 || lines.join("\n") !== expected.join("\n"))
      throw Error(`${pane.paneId} screen differs from hc: ${JSON.stringify(lines.slice(-3))} / ${JSON.stringify(expected.slice(-3))}`);
  }
}

function contexts() {
  let live = 0;
  for (const canvas of document.querySelectorAll("canvas")) {
    const gl = canvas.getContext("webgl2");
    if (gl && !gl.isContextLost()) live++;
  }
  return live;
}

async function clockOffset() {
  let best = { round: Infinity, offset: 0 };
  for (let sample = 0; sample < 50; sample++) {
    const sent = now();
    const main = await bench.clock();
    const back = now();
    if (back - sent < best.round) best = { round: back - sent, offset: main - (sent + back) / 2 };
  }
  return best;
}

class LoopStall {
  private last = performance.now();
  private worst = 0;

  constructor() {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      const at = performance.now();
      this.worst = Math.max(this.worst, at - this.last);
      this.last = at;
      channel.port2.postMessage(0);
    };
    channel.port2.postMessage(0);
  }

  reset() {
    this.worst = 0;
    this.last = performance.now();
  }

  max() {
    return this.worst;
  }
}

async function echo(flood: string[], count: number) {
  const panes = await Promise.all(Array.from({ length: 12 }, (_, index) => start(`pane:flood${index}`, flood)));
  const half = Math.ceil(count / 2);
  const before = await bench.bare(panes, half, 0);
  show("wt:flood", panes, 4);
  await until(() => panes.every(pane => pool.terminal(pane.paneId)?.status.kind === "live"), "12 Panes connected");
  await delay(500);
  await bench.shot("echo");
  const clock = await clockOffset();
  const typing = pool.terminal(panes[0].paneId)!;
  screens.get(panes[0].paneId)!.focus();
  pool.focus(panes[0].paneId);
  let parsed = 0;
  const paints = new Map<number, number>();
  let watch: (chunk: Uint8Array, receivedAt: number, parsedAt: number) => boolean = () => false;
  for (const pane of panes) {
    pool.terminal(pane.paneId)!.feed!.probe = (chunk, receivedAt, parsedAt) => {
      parsed += chunk.length;
      if (pane !== panes[0] || !watch(chunk, receivedAt - clock.offset, parsedAt)) return;
      const rendered = screens.get(pane.paneId)!.terminal.onRender(() => {
        rendered.dispose();
        paints.set(parsedAt, now() - parsedAt);
      });
    };
  }
  const frames: number[] = [];
  let counting = true;
  const tick = (at: number) => {
    frames.push(at);
    if (counting) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  const began = now();
  const stall = new LoopStall();
  const keys = new Keys(count, before.typed);
  const { hits, totals: _totals, parts: { stalls: [mainStall, rendererStall], ...parts }, ...result } = await keys.run({
    begin: async () => {
      await bench.keyBegin();
      stall.reset();
    },
    type: bytes => typing.type(bytes),
    watch: seen => { watch = seen; },
    end: async () => {
      const renderer = stall.max();
      const main = await bench.keyEnd();
      return { writtenAt: main.writtenAt === undefined ? undefined : main.writtenAt - clock.offset, stalls: [...main.stalls, renderer] };
    },
  });
  const seconds = (now() - began) / 1000;
  counting = false;
  await frame();
  const drift = (await clockOffset()).offset - clock.offset;
  const size = typing.size;
  const webgl = contexts();
  pool.keep(new Set());
  const after = await bench.bare(panes, half, keys.typed);
  await kill(panes);
  const painted = hits.flatMap(hit => paints.has(hit.parsedAt) ? [hit.own + paints.get(hit.parsedAt)!] : []);
  return {
    ...result, parts: { ...parts, mainStall, rendererStall }, ownPainted: { keys: painted.length, ...summary(painted) },
    bareEndToEnd: summary([...before.totals, ...after.totals]), bareBefore: summary(before.totals), bareAfter: summary(after.totals),
    parsedToPainted: summary([...paints.values()]), framesPerSecond: Math.round(frames.length / seconds),
    parsedMiBPerSecond: Math.round(parsed / seconds / 1024 / 1024 * 10) / 10, size, webgl,
    clockRoundTrip: Math.round(clock.round * 100) / 100, clockDrift: Math.round(drift * 100) / 100,
  };
}

async function switching(a: PaneTarget[], b: PaneTarget[], wide: PaneTarget[], count: number) {
  show("wt:a", a, 3);
  await until(() => settled(a), "a connected");
  show("wt:b", b, 3);
  await until(() => settled(b), "b connected");
  const cold = !pool.terminal(a[0].paneId);
  const times: number[] = [];
  let history = Infinity;
  for (let round = 0; round < count; round++) {
    const panes = round % 2 ? b : a;
    const began = now();
    show(round % 2 ? "wt:b" : "wt:a", panes, 3);
    if (cold) await until(() => settled(panes), "Cold Worktree restored");
    const shown = new Map(panes.map(pane => [pane.paneId, viewport(pane.paneId)]));
    times.push(await frame() - began);
    await matches(panes, shown);
    for (const pane of panes) history = Math.min(history, screens.get(pane.paneId)!.terminal.buffer.active.baseY);
    await delay(50);
  }
  let most = 0;
  for (let round = 0; round < count; round++) {
    const [id, panes, columns] = ([["wt:wide", wide, 6], ["wt:a", a, 3], ["wt:b", b, 3]] as const)[round % 3];
    show(id, [...panes], columns);
    await until(() => settled([...panes]), "Connected after switching");
    await frame();
    most = Math.max(most, contexts());
    if (round === 0) await bench.shot("switch");
  }
  return { cold, switches: count, ms: summary(times), historyLines: history, mostWebglContexts: most };
}

async function memory(panes: PaneTarget[]) {
  const settle = async () => {
    window.gc?.();
    await delay(500);
    return bench.memory();
  };
  show("wt:none", [], 1);
  const before = await settle();
  show("wt:memory", panes, 4);
  await until(() => settled(panes), "Memory test Pane connected");
  await frame();
  const visible = await settle();
  show("wt:none", [], 1);
  const kept = await settle();
  const each = (bytes: number) => Math.round(bytes / panes.length / 1024 / 1024 * 100) / 100;
  return { terminals: panes.length, visibleMiBEach: each(visible - before), hotMiBEach: each(kept - before) };
}

async function main() {
  const { flood, keys, switches } = await bench.setup();
  const result: Record<string, unknown> = { userAgent: navigator.userAgent, hotLimit: hot === null ? HOT_TERMINALS : Number(hot) };
  if (hot === null) result.echo = await echo(flood, keys);
  const [a, b, wide] = [await worktree("a", 6), await worktree("b", 6), await worktree("w", 18)];
  result.switching = await switching(a, b, wide, switches);
  const used = [...a, ...b, ...wide];
  if (hot === null) {
    pool.keep(new Set());
    const filled = await worktree("m", 16);
    used.push(...filled);
    result.memory = await memory(filled);
  }
  pool.keep(new Set());
  await kill(used);
  result.limits = { echoMs: ECHO_LIMIT_MS, coldMs: COLD_LIMIT_MS };
  bench.done(result);
}

window.addEventListener("error", event => bench.log(`Page error: ${event.message}`));
main().catch(error => bench.done({ error: String(error instanceof Error ? error.stack : error) }));
