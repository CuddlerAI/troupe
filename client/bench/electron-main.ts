import { app, BrowserWindow, ipcMain } from "electron";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { HcLink } from "../src/hc-link";
import { paneIpc } from "../src/pane-ipc";
import { processPipe } from "../src/process-pipe";
import { HISTORY_LINES, WEBGL_CONTEXTS } from "../src/terminal-tiers";
import { COLD_LIMIT_MS, ECHO_LIMIT_MS, Keys, flood, now, option, tapKeys, TimerStall, until } from "./measure";

if (!/^tp-/.test(process.env.HC_SESSION ?? "") || !process.env.HC_SOCKET) {
  console.error("Run the benchmark in an isolated hc session with HC_SESSION starting with tp- and HC_SOCKET set");
  process.exit(2);
}

const hc = option("hc", "herdr-core");
const out = option("out", process.cwd());
const hot = option("hot", "");
const script = join(process.env.HOME!, "flood.py");
app.commandLine.appendSwitch("js-flags", "--expose-gc");

void app.whenReady().then(async () => {
  let state = "";
  let keyWrittenAt: number | undefined;
  const open = tapKeys(processPipe([hc, "connect"], "hc", process.env), at => { keyWrittenAt = at; });
  const loop = new TimerStall();
  const traced = {
    begin() {
      loop.reset();
      keyWrittenAt = undefined;
    },
    end: () => ({ writtenAt: keyWrittenAt, stalls: [loop.max()] }),
  };
  const link = new HcLink(open, next => { state = next; });
  link.start();
  await until(() => state === "connected", "hc connection");
  const window = new BrowserWindow({
    width: 1600, height: 1000, title: "Troupe terminal benchmark",
    webPreferences: {
      contextIsolation: true, sandbox: true, nodeIntegration: false, backgroundThrottling: false,
      preload: join(__dirname, "page/electron-preload.js"),
    },
  });
  const view = window.webContents;
  app.focus({ steal: true });
  window.focus();
  view.focus();
  const panes = paneIpc(view, { local: open });
  const warnings: string[] = [];
  view.on("console-message", details => {
    if (details.level === "warning" || details.level === "error") warnings.push(details.message);
  });
  ipcMain.handle("bench:hc", (_event, method: string, params: unknown) => link.call(method, params));
  ipcMain.handle("bench:clock", () => now());
  ipcMain.handle("bench:shot", async (_event, name: string) => {
    mkdirSync(out, { recursive: true });
    writeFileSync(join(out, `${hot === "" ? "bench" : `bench-hot${hot}`}-${name.replace(/[^a-z]/g, "")}.png`), (await view.capturePage()).toPNG());
  });
  ipcMain.handle("bench:key-begin", () => traced.begin());
  ipcMain.handle("bench:key-end", () => traced.end());
  ipcMain.handle("bench:bare", async (_event, panes: { paneId: string; hcTerminalId: string }[], count: number, typed: number) => {
    const keys = new Keys(count, typed);
    let watch: (chunk: Uint8Array, receivedAt: number, parsedAt: number) => boolean = () => false;
    const streams = panes.map((pane, index) => {
      const stream = link.attach({ terminal: pane.hcTerminalId, paneId: pane.paneId, cols: 51, rows: 21, history: HISTORY_LINES }, {
        paint() {}, size() {}, waiting() {}, closed() {},
        data(chunk, receivedAt) {
          if (index === 0) watch(chunk, receivedAt, now());
          stream.credit(chunk.length);
        },
      });
      return stream;
    });
    const result = await keys.run({ ...traced, type: bytes => streams[0].input(bytes), watch: seen => { watch = seen; } });
    for (const stream of streams) stream.close();
    return { totals: result.totals, typed: keys.typed };
  });
  ipcMain.handle("bench:setup", () => {
    writeFileSync(script, flood);
    return { flood: [option("python", "python3"), script], keys: Number(option("keys", "200")), switches: Number(option("switches", "20")) };
  });
  ipcMain.handle("bench:memory", () => app.getAppMetrics()
    .filter(metric => metric.pid === view.getOSProcessId() || metric.type === "GPU")
    .reduce((total, metric) => total + metric.memory.workingSetSize * 1024, 0));
  ipcMain.on("bench:log", (_event, text: string) => console.log(text));
  ipcMain.on("bench:done", async (_event, result: any) => {
    mkdirSync(out, { recursive: true });
    const name = hot === "" ? "bench" : `bench-hot${hot}`;
    const report = { ...result, electron: process.versions.electron, chrome: process.versions.chrome, consoleWarnings: warnings };
    writeFileSync(join(out, `${name}.json`), JSON.stringify(report, null, 2));
    console.log(JSON.stringify(report, null, 2));
    const failed = !!result.error || warnings.some(text => /WebGL/i.test(text)) ||
      (result.echo && (result.echo.own.p95 >= ECHO_LIMIT_MS || result.echo.lost > 0)) ||
      (result.switching.cold && result.switching.ms.p95 >= COLD_LIMIT_MS) || result.switching.mostWebglContexts > WEBGL_CONTEXTS;
    panes.stop();
    link.stop();
    rmSync(script, { force: true });
    app.exit(failed ? 1 : 0);
  });
  void window.loadFile(join(__dirname, "page/electron.html"), hot === "" ? undefined : { query: { hot } });
});
