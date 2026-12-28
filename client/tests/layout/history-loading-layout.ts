import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import { FakeRpcError } from "../fake-control";
import { replyingHistory, sessionScenario } from "../session-scenario";
import { checkUiBaseline, eachWindow, measureContrast } from "./browser";
import { addProfile } from "./workspace-showcase";

const profile = { machine: "gpu-box-01-prod-01-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05-extra-long-context" };

function scenario() {
  const task = sessionScenario();
  const { control } = task;
  addProfile(task, profile);
  task.update({ name: "Orbit alerts", currentProfileId: "cli-profile:dev", managerMachineId: "machine:primary",
    managerState: { kind: "known", activity: { kind: "idle" } } });
  task.update({ id: "session:empty", name: "New draft" });
  task.update({ id: "session:old", name: "Launch notes", phase: "archived", managerTerminal: null });
  const pages: (() => void)[] = [];
  let failed = false;
  control.handle("conversation.read", ({ sessionId, cursor }) => {
    if (sessionId === "session:empty") return { entries: [], totalEntries: 0, nextCursor: null };
    if (cursor === "101" && !failed) {
      failed = true;
      throw new FakeRpcError("Read failed", -32603);
    }
    pages.push(control.holdOnce("conversation.read"));
    const end = sessionId === "session:old" ? 2 : Number(cursor ?? 201);
    const entries = Array.from({ length: Math.min(end, 100) }, (_, index) => {
      const n = Math.max(0, end - 100) + index;
      const content = n % 2
        ? { kind: "user" as const, text: "Check the next pass for relay " + n + "." }
        : { kind: "manager" as const, text: "Relay " + n + " is online. The next pass starts at 15:20.", options: [] };
      return { id: "entry:" + n, turnId: "turn:" + Math.ceil(n / 2), sessionId, createdAt: "2026-12-22T07:00:00Z", content };
    });
    return { entries, totalEntries: sessionId === "session:old" ? 2 : 201, nextCursor: end > 100 ? String(end - 100) : null };
  });
  return { control, async advance() {
    await control.until(() => pages.length > 0);
    pages.shift()!();
  } };
}

async function check({ control, advance }: ReturnType<typeof scenario>, page: Page, size: string, out: string) {
  const view = page.locator(".conversation-scroll");
  const line = page.locator(".history-line");
  const rail = page.getByRole("progressbar", { name: "History download" });
  await line.getByText("Downloading latest messages…").waitFor();
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  async function shot(state: string) {
    for (const colorScheme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme });
      await page.locator('html[data-theme="' + colorScheme + '"]').waitFor();
      const label = "history-" + size + "-" + colorScheme + "-" + state;
      await checkUiBaseline(page, label);
      if (await line.isVisible()) {
        assert.ok(await line.evaluate(el => el.scrollWidth <= el.clientWidth), label + " has a clipped history line");
        assert.ok((await measureContrast(line.locator("svg").first())).ratio >= 4.5, label + " icon contrast");
      }
      await page.screenshot({ path: join(out, label + ".png") });
    }
  }
  const bounds = await rail.boundingBox();
  const header = (await page.locator(".session-topbar").boundingBox())!;
  assert.equal(bounds?.height, 2);
  assert.equal(bounds.y + 2, header.y + header.height);
  assert.equal(await rail.getAttribute("aria-valuenow"), null);
  assert.equal(await view.getAttribute("aria-busy"), "true");
  await shot("latest");
  control.transcribe("session:demo", { kind: "manager", options: [], text: "All three relay stations are online." });
  const live = view.getByText("All three relay stations are online.");
  await live.waitFor();
  const skeleton = (await view.locator(".history-skeleton").boundingBox())!;
  assert.ok(skeleton.width <= 700 && skeleton.y + skeleton.height <= (await live.boundingBox())!.y);
  await shot("live");
  await advance();
  await line.getByText("History download failed.").waitFor();
  assert.equal(await rail.count(), 0);
  await shot("error");
  await line.getByRole("button", { name: "Retry" }).click();
  await line.getByText("1 / 3 pages").waitFor();
  await shot("earlier");
  const progress = (await rail.locator("i").boundingBox())!;
  assert.ok(Math.abs(progress.width - bounds.width * 100 / 201) < 1);
  await view.evaluate(el => { el.scrollTop = 420; });
  await page.locator(".jump-to-latest").waitFor();
  const anchor = view.getByText("Check the next pass for relay 107.");
  const y = (await anchor.boundingBox())!.y;
  await anchor.evaluate(element => {
    const range = document.createRange();
    range.selectNodeContents(element);
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
  });
  const quote = page.getByRole("button", { name: "Quote", exact: true });
  await quote.waitFor();
  await advance();
  await line.getByText("2 / 3 pages").waitFor();
  assert.equal((await anchor.boundingBox())!.y, y, "Prepending a full page moved the reading position");
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.ok(await quote.isVisible(), "Prepending history dismissed Quote");
  await page.evaluate(() => document.getSelection()?.removeAllRanges());
  await quote.waitFor({ state: "detached" });
  await advance();
  await line.getByText("History synced").waitFor();
  assert.equal((await anchor.boundingBox())!.y, y, "Prepending the last page moved the reading position");
  const nearEnd = size === "800x600" ? 80 : size === "1280x800" ? 65 : 108;
  await page.emulateMedia({ reducedMotion: "reduce" });
  await view.evaluate((el, gap) => { el.scrollTop = el.scrollHeight - el.clientHeight - gap; }, nearEnd);
  const reading = view.getByText("Check the next pass for relay 199.");
  const beforeCollapse = (await reading.boundingBox())!.y;
  await shot("synced");
  await line.waitFor({ state: "detached" });
  assert.equal((await reading.boundingBox())!.y, beforeCollapse, "Collapsing the status line moved the reading position");
  assert.equal(await view.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop), nearEnd);
  await page.getByText("New draft", { exact: true }).click();
  await view.getByText("Tell Manager what you want to work on.").waitFor();
  assert.equal(await line.count(), 0);
  await shot("draft");
  await page.locator(".archived-sessions summary").click();
  await page.getByText("Launch notes", { exact: true }).click();
  await line.getByText("Loading archived history…").waitFor();
  await page.emulateMedia({ reducedMotion: "reduce" });
  for (const el of [line.locator("svg"), rail.locator("i")]) {
    assert.equal(await el.evaluate(node => getComputedStyle(node).animationName), "none");
  }
  await shot("archive");
  await advance();
  await line.getByText("History synced").waitFor();
  const short = view.getByText("Check the next pass for relay 1.");
  await short.hover();
  const copy = view.getByRole("button", { name: "Copy", exact: true });
  await copy.hover();
  const actionY = (await copy.boundingBox())!.y;
  await page.waitForFunction(() => {
    const status = document.querySelector(".history-line");
    return !status || getComputedStyle(status).opacity === "0";
  });
  assert.equal((await copy.boundingBox({ timeout: 500 }))?.y, actionY, "A hovered message action moved on sync");
  await page.mouse.move(0, 0);
  await line.waitFor({ state: "detached" });
  console.log(size + " history loading passed in Dark and Light, prepend shift 0px, reduced motion gap " + nearEnd + "px");
}

async function checkReply(task: ReturnType<typeof replyingHistory>, page: Page, size: string, out: string) {
  const view = page.locator(".conversation-scroll");
  await page.getByText("1 / 2 pages").waitFor();
  if (size === "800x600") await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
  await page.addStyleTag({ content: '.chat-inner:not(:has([data-entry-id="older"])) .reply-progress::after { content: ""; display: block; height: 97px; }' });
  const scrollUp = () => view.evaluate(el => { el.scrollTop = el.scrollHeight - el.clientHeight - 400; });
  await scrollUp();
  await page.locator(".jump-to-latest").waitFor();
  await scrollUp();
  const gap = () => view.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
  const text = await view.evaluate(el => {
    const box = el.getBoundingClientRect();
    return [...el.querySelectorAll(".msg-manager-text p")].find(p => {
      const rect = p.getBoundingClientRect();
      return rect.top >= box.top + 20 && rect.bottom <= box.bottom;
    })?.textContent;
  });
  assert.ok(text);
  const paragraph = view.getByText(text, { exact: true });
  const y = (await paragraph.boundingBox())!.y;
  async function shot(state: string) {
    for (const colorScheme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme });
      await page.locator('html[data-theme="' + colorScheme + '"]').waitFor();
      const label = "history-" + size + "-" + colorScheme + "-" + state;
      await checkUiBaseline(page, label);
      await page.screenshot({ path: join(out, label + ".png") });
      assert.equal((await paragraph.boundingBox())!.y - y, 0, label + " shifted the visible paragraph");
    }
  }
  await shot("replying");
  assert.equal(await gap(), 400);
  await task.prepend();
  await view.locator('[data-entry-id="older"]').waitFor();
  await shot("prepended");
  await page.locator(".history-line").waitFor({ state: "detached" });
  assert.equal((await paragraph.boundingBox())!.y, y, "Collapsing the status line moved the visible paragraph");
  assert.equal(await gap(), 303);
  assert.equal(await view.locator(".reply-progress .step-label").textContent(), "Running cargo test");
  console.log(size + " replying history passed in Dark and Light, bottom gap 400px to 303px, paragraph shift 0px");
}

let active: ReturnType<typeof scenario>;
let replying: ReturnType<typeof replyingHistory>;
eachWindow(() => {
  active = scenario();
  return active.control;
}, (page, size, out) => check(active, page, size, out))
  .then(() => eachWindow(() => {
    replying = replyingHistory();
    addProfile(replying, profile);
    return replying.control;
  }, (page, size, out) => checkReply(replying, page, size, out)))
  .catch(error => { console.error(error); process.exitCode = 1; });
