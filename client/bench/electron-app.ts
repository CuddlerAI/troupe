import { app, BrowserWindow } from "electron";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { HcLink } from "../src/hc-link";
import { processPipe } from "../src/process-pipe";
import { delay, option, until } from "./measure";

if (!/^tp-/.test(process.env.HC_SESSION ?? "") || !process.env.HC_SOCKET) {
  console.error("Use an isolated hc session with HC_SESSION starting with tp- and HC_SOCKET set");
  process.exit(2);
}

const hc = option("hc", "herdr-core");
const out = option("out", process.cwd());
const seedPath = join(out, "app-seed.json");
const logPath = join(out, "app-control.log");
mkdirSync(out, { recursive: true });
writeFileSync(logPath, "");
process.env.TROUPE_HC_SESSION = process.env.HC_SESSION;
process.env.TROUPE_CONTROL_COMMAND = JSON.stringify([option("node", "node"), join(__dirname, "fake-control-stdio.js"), seedPath, logPath]);

let evidence: (() => Promise<string>) | undefined;

async function main() {
  let state = "";
  const link = new HcLink(processPipe([hc, "connect"], "hc", process.env), next => { state = next; });
  link.start();
  await until(() => state === "connected", "hc connection");
  const seed = [];
  for (const name of ["rd", "rd2", "reviewer"]) {
    const id = `pane:app-${name}`;
    const run = await link.call("terminal.run", {
      argv: ["sh", "-c", `echo "${name} ready"; exec cat`], size: { cols: 80, rows: 24 }, labels: { "troupe-pane": id }, no_notify: true,
    });
    seed.push({ id, name, terminal: run.address as string });
  }
  writeFileSync(seedPath, JSON.stringify(seed));
  require("../src/main");
  await app.whenReady();
  await until(() => BrowserWindow.getAllWindows().length === 1, "App window");
  const window = BrowserWindow.getAllWindows()[0];
  window.setSize(1500, 950);
  app.focus({ steal: true });
  window.focus();
  const view = window.webContents;
  const problems: string[] = [];
  view.on("console-message", details => {
    if (details.level === "warning" || details.level === "error") problems.push(details.message);
  });
  const js = <T>(code: string) => view.executeJavaScript(code, true) as Promise<T>;
  const wait = async (code: string, what: string) => {
    const deadline = Date.now() + 20_000;
    while (!await js<boolean>(code)) {
      if (Date.now() > deadline) throw Error(`Timed out waiting for ${what}`);
      await delay(50);
    }
  };
  const shot = async (name: string) => writeFileSync(join(out, name), (await view.capturePage()).toPNG());
  evidence = async () => {
    await shot("app-error.png");
    return js<string>(`[...document.querySelectorAll(".pane-title")].map(title => title.textContent).join(" | ")`);
  };
  const screenOf = async (terminal: string) => (await link.call("terminal.read", { terminal, lines: 0 })).text as string;

  await wait(`!!document.querySelector('[aria-label="Session view"]')`, "Session view switch");
  await js(`document.querySelector('[aria-label="Session view"] button:nth-child(2)').click()`);
  await wait(`document.querySelectorAll(".pane-leaf").length > 0`, "Terminal view");
  await js(`[...document.querySelectorAll(".pane-title button")].find(button => button.textContent === "Restore")?.click()`);
  await wait(`document.querySelectorAll(".pane-leaf").length === 3 && !document.querySelector(".pane-title [role=status]")`, "Three Pane streams");
  await wait(`document.querySelectorAll(".pane-title small").length === 3`, "Initial screens for three Panes");
  await delay(500);
  const webgl = await js<number>(`[...document.querySelectorAll(".pane-screen canvas")].filter(canvas => canvas.getContext("webgl2")).length`);
  await shot("app-1-split.png");

  view.focus();
  const at = await js<{ x: number; y: number }>(`(() => {
    const box = document.querySelector('[aria-label="Pane rd"] .pane-screen').getBoundingClientRect();
    return { x: Math.round(box.left + box.width / 2), y: Math.round(box.top + box.height / 2) };
  })()`);
  view.sendInputEvent({ type: "mouseDown", x: at.x, y: at.y, button: "left", clickCount: 1 });
  view.sendInputEvent({ type: "mouseUp", x: at.x, y: at.y, button: "left", clickCount: 1 });
  await wait(`document.querySelector('[aria-label="Pane rd"]').getAttribute("aria-current") === "true"`, "Select rd");
  await view.insertText("typed-in-app");
  view.sendInputEvent({ type: "keyDown", keyCode: "Enter" });
  view.sendInputEvent({ type: "char", keyCode: "\r" });
  view.sendInputEvent({ type: "keyUp", keyCode: "Enter" });
  const deadline = Date.now() + 10_000;
  let typed = "";
  while (Date.now() < deadline && typed.split("typed-in-app").length < 3) {
    typed = await screenOf(seed[0].terminal);
    await delay(50);
  }
  await delay(500);

  const before = await js<string>(`document.querySelector(".pane-divider").getAttribute("aria-valuenow")`);
  await js(`(() => {
    const divider = document.querySelector(".pane-divider");
    const box = divider.parentElement.getBoundingClientRect();
    const at = (type, y) => new PointerEvent(type, { bubbles: true, clientX: box.left + box.width / 2, clientY: y });
    divider.dispatchEvent(at("pointerdown", box.top + box.height * 0.5));
    window.dispatchEvent(at("pointermove", box.top + box.height * 0.3));
    window.dispatchEvent(at("pointerup", box.top + box.height * 0.3));
  })()`);
  await until(() => readFileSync(logPath, "utf8").includes("worktree.update"), "Send split change to control plane");
  await wait(`document.querySelector(".pane-divider").getAttribute("aria-valuenow") === "30"`, "Split ratio reaches 30");
  await delay(300);
  const resized = await js<string>(`document.querySelector('[aria-label="Pane rd"] small').textContent`);
  await shot("app-2-resized.png");

  await js(`[...document.querySelectorAll('[aria-label="Pane reviewer"] button')].find(button => button.textContent === "Zoom").click()`);
  await wait(`document.querySelectorAll(".pane-leaf").length === 1`, "Zoom");
  await delay(300);
  const stored = await js<string>(`localStorage.getItem("troupe.terminals.wt:demo")`);
  await shot("app-3-zoomed.png");

  const report = { webglCanvases: webgl, typedEchoedOnHc: typed.split("typed-in-app").length === 3, ratioBefore: before, ratioAfter: "30",
    paneSizeAfterResize: resized, storedLocally: stored, controlRequests: readFileSync(logPath, "utf8").trim().split("\n").length,
    electron: process.versions.electron, consoleProblems: problems };
  writeFileSync(join(out, "app.json"), JSON.stringify(report, null, 2));
  console.log(JSON.stringify(report, null, 2));
  for (const pane of seed) await link.call("terminal.kill", { terminal: pane.terminal });
  link.stop();
  app.exit(problems.some(text => /WebGL/i.test(text)) || !report.typedEchoedOnHc ? 1 : 0);
}

main().catch(async error => {
  console.error(error);
  const titles = await evidence?.().catch(() => "");
  if (existsSync(out)) writeFileSync(join(out, "app-error.txt"), `${error instanceof Error ? error.stack : error}\n${titles ?? ""}\n`);
  app.exit(2);
});
