import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { developmentWorkflow } from "../board-workflows";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkUiBaseline, eachWindow } from "./browser";
import { addProfile, showcaseScenario } from "./workspace-showcase";
import type { BoardEvent } from "../../src/generated/contract";

const sizes = ["800x600", "1320x840"];

async function checkLayout(page: Page, mode: string) {
  const stage = page.locator(".board-stage");
  assert.equal(await stage.getByRole("button", { name: "Chat with Manager", exact: true }).count(), 0,
    mode + " must use Chat in the Session header");
  const metrics = await stage.evaluate(board => {
    const parts = [document.documentElement, board, ...board.querySelectorAll<HTMLElement>(".board-top, .board-bottom, .board-col, .board-col-body")];
    const cols = Array.from(board.querySelectorAll(".board-col"), col => {
      const { left, right, top, bottom, width, height } = col.getBoundingClientRect();
      return { left, right, top, bottom, width, height };
    });
    const rect = board.getBoundingClientRect();
    return {
      cols,
      width: rect.width,
      withinViewport: rect.left >= 0 && rect.right <= window.innerWidth + 1 && rect.bottom <= window.innerHeight + 1,
      overflow: parts.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.className || el.tagName),
    };
  });
  assert.equal(metrics.withinViewport, true, mode + " stage extends beyond the viewport");
  assert.deepEqual(metrics.overflow, [], mode + " has horizontal overflow");
  assert.equal(metrics.cols.length, 2);
  const [first, second] = metrics.cols;
  assert.ok(first.width && first.height && second.width && second.height, mode + " must show both lower panels");
  if (metrics.width < 680) {
    assert.ok(Math.abs(first.left - second.left) <= 1 && second.top >= first.bottom - 1, mode + " must stack below 680px");
  } else {
    assert.ok(Math.abs(first.top - second.top) <= 1 && second.left >= first.right - 1, mode + " must use two columns at 680px or wider");
  }
  const circuit = stage.locator("svg.pcb-circuit");
  await circuit.waitFor();
  const rect = await circuit.boundingBox();
  assert.ok(rect && rect.width > 0 && rect.height > 0 && rect.width <= metrics.width, mode + " PCB must fit the center column");
}

async function checkNoRunningAnimations(pcb: Locator) {
  const count = await pcb.locator("*").evaluateAll(elements => elements.filter(el => {
    const style = getComputedStyle(el);
    return style.animationName !== "none" && style.animationPlayState === "running";
  }).length);
  assert.equal(count, 0, "The PCB must have no running animations");
}

async function checkStaticChips(chips: Locator) {
  const staticFrames = await chips.evaluateAll(chips => chips.length > 0 && chips.every(chip => {
    const first = getComputedStyle(chip.querySelector(".pcb-frame-one")!);
    const second = getComputedStyle(chip.querySelector(".pcb-frame-two")!);
    return first.opacity === "1" && second.opacity === "0" && first.animationName === "none" && second.animationName === "none";
  }));
  assert.ok(staticFrames, "Inactive chips must show their first frame without a running animation");
}

async function checkActiveDispatch(pcb: Locator) {
  assert.equal(await pcb.getAttribute("data-paused"), "false");
  for (const selector of ['.pcb-signal[data-rev="5"] .pcb-packet', '.pcb-chip[data-kind="manager"] .pcb-frame-one', '.pcb-chip[data-state="working"] .pcb-frame-one']) {
    const running = await pcb.locator(selector).evaluate(el => {
      const style = getComputedStyle(el);
      return style.animationName !== "none" && style.animationPlayState === "running";
    });
    assert.ok(running, selector + " must animate during a live dispatch");
  }
  await checkStaticChips(pcb.locator('.pcb-chip[data-kind="user"], .pcb-chip[data-state="standby"]'));
}

async function checkDraft(page: Page, size: string, out: string) {
  await page.locator("button.tree-task-row").filter({ hasText: "Evaluation board" }).click();
  const views = page.getByRole("group", { name: "Session view" });
  const board = views.getByRole("button", { name: "Board", exact: true });
  await board.click();
  const stage = page.locator(".board-stage");
  await stage.getByText("Draft preview", { exact: true }).waitFor();
  await checkLayout(page, "Draft");
  assert.equal(await stage.locator(".pcb-viewport").getAttribute("data-paused"), "true");
  await checkNoRunningAnimations(stage.locator(".pcb-viewport"));
  assert.equal(await stage.locator("select").count(), 0, "Keep Draft Team in the shared status row only");
  const select = page.locator(".closure-strip").getByLabel("Draft Team");
  await select.selectOption("team:other");
  await stage.getByLabel("Quick message to Manager").fill("Plan the work");
  await stage.getByRole("button", { name: "Send", exact: true }).click({ trial: true });

  await stage.locator(".board-col-head").first().scrollIntoViewIfNeeded();
  await page.screenshot({ path: join(out, "board-pcb-draft-" + size + ".png") });
  const chat = views.getByRole("button", { name: "Chat", exact: true });
  const input = page.locator("[data-manager-input]:focus");
  await stage.getByRole("button", { name: "Open Manager conversation", exact: true }).click();
  await input.waitFor();
  await board.click();
  await chat.click();
  await input.waitFor();
  await chat.press("ArrowLeft");
  await stage.waitFor();
  assert.ok(await board.evaluate(el => el === document.activeElement));
  await page.keyboard.press("ArrowRight");
  await page.locator("[data-manager-input]").waitFor();
  assert.ok(await chat.evaluate(el => el === document.activeElement));
  await page.keyboard.press("Enter");
  await input.waitFor();
  console.log(size + " passed Draft PCB, Team selector, Manager chip, Chat click, arrow navigation and Enter focus");
}

async function checkRunning(page: Page, size: string, out: string) {
  await page.locator(".chat-exec-card-main").click();
  const stage = page.locator(".board-stage");
  await stage.getByText(/^LIVE · rev #5$/).waitFor();
  await checkLayout(page, "Running");
  const pcb = stage.locator(".pcb-viewport");
  await checkActiveDispatch(pcb);
  await stage.getByRole("button", { name: "Open Manager conversation", exact: true }).click({ trial: true });
  await page.screenshot({ path: join(out, "board-pcb-live-" + size + ".png") });

  const card = stage.locator(".board-item-card");
  const filter = stage.locator(".board-trail-filter");
  await card.click();
  await filter.waitFor();
  assert.equal(await card.getAttribute("aria-current"), "true");
  await stage.getByText("LIVE · rev #5", { exact: true }).waitFor();
  await filter.getByRole("button", { name: "Show all steps" }).click();
  await filter.waitFor({ state: "detached" });
  assert.equal(await card.getAttribute("aria-current"), null);
  await stage.getByText("LIVE · rev #5", { exact: true }).waitFor();

  await stage.locator(".board-event-row").filter({ hasText: "Rework requested" }).click();
  await stage.getByText("REPLAY · #4/5", { exact: true }).waitFor();
  await checkLayout(page, "Replay");
  assert.equal(await pcb.getAttribute("data-paused"), "true");
  await checkNoRunningAnimations(pcb);
  const packet = stage.locator('.pcb-signal[data-rev="4"] .pcb-packet');
  await packet.waitFor();
  assert.equal(await packet.evaluate(el => getComputedStyle(el).animationPlayState), "paused", "Historical packets must freeze");
  await stage.getByRole("button", { name: "Next step", exact: true }).click();
  await stage.getByText("REPLAY · #5/5", { exact: true }).waitFor();
  const roleFrames = pcb.locator('.pcb-chip[data-kind="role"][data-state="working"] :is(.pcb-frame-one, .pcb-frame-two)');
  assert.deepEqual(await roleFrames.evaluateAll(frames => frames.map(el => getComputedStyle(el).animationPlayState)),
    ["paused", "paused"], "Working Role frames must pause during replay");
  await page.emulateMedia({ reducedMotion: "reduce" });
  assert.deepEqual(await roleFrames.evaluateAll(frames => frames.map(el => getComputedStyle(el).animationName)),
    ["none", "none"], "Reduced motion must disable both working Role frames");
  await stage.getByRole("button", { name: "Previous step", exact: true }).click();
  await stage.getByText("REPLAY · #4/5", { exact: true }).waitFor();
  assert.equal(await packet.evaluate(el => getComputedStyle(el).animationName), "none", "Reduced motion must disable packet travel");
  await stage.getByRole("button", { name: "Previous step", exact: true }).click();
  await stage.getByText("REPLAY · #3/5", { exact: true }).waitFor();
  await stage.getByRole("button", { name: "Next step", exact: true }).click();
  await stage.getByText("REPLAY · #4/5", { exact: true }).waitFor();
  const detail = stage.getByRole("article", { name: "Step inputs and outputs" });
  const inView = await detail.evaluate(el => {
    const r = el.getBoundingClientRect();
    return r.height > 0 && [r.top + 1, r.bottom - 1].every(y =>
      el.contains(document.elementFromPoint(r.x + r.width / 2, y)));
  });
  assert.ok(inView, "Stepping must reveal the selected event inputs and outputs");
  await page.screenshot({ path: join(out, "board-pcb-replay-" + size + ".png") });
  await stage.getByRole("button", { name: "Back to LIVE", exact: true }).click();
  await stage.getByText(/^LIVE · rev #5$/).waitFor();
  await page.emulateMedia({ reducedMotion: "no-preference" });
  console.log(size + " passed live work item filtering, responsive replay, and return to LIVE");
}

function setRoleActivity(scenario: ReturnType<typeof sessionScenario>, activity: "working" | "done") {
  const frontend = {
    ...pane("pane:rd", "rd", "primary/t1"),
    role: { roleId: "role:rd", agent: "rd" },
    state: { kind: "known", activity: { kind: activity } } as const,
  };
  scenario.arrange([frontend], { kind: "leaf", paneId: frontend.id });
}

async function checkCompletion(page: Page, scenario: ReturnType<typeof sessionScenario>, size: string, out: string) {
  const pcb = page.locator(".pcb-viewport");
  const archive = page.getByRole("button", { name: "Archive", exact: true });
  scenario.update({ phase: "delivered" });
  await checkActiveDispatch(pcb);

  scenario.updateWorktree({ activity: { kind: "done" } });
  await pcb.getByRole("button", { name: "Open Manager conversation" }).click();
  await page.locator(".chat-exec-card .composer-spinner").waitFor();
  await page.locator(".chat-exec-card-main").click();
  setRoleActivity(scenario, "done");
  for (const event of developmentWorkflow("session:demo", scenario.managerId).slice(5, 7)) {
    scenario.control.appendBoardEvent(event.sessionId, event, {
      latestKind: event.kind, latestTitle: event.title, totalCount: 1, doneCount: 0,
    });
  }
  await pcb.locator('.pcb-chip[data-state="done"]').waitFor();
  await archive.waitFor();
  const trace = pcb.locator('.pcb-signal[data-rev="7"][data-tone="neutral"][data-settled="true"] path');
  const drawn = await trace.evaluate(path => path instanceof SVGPathElement
    && path.getTotalLength() > 0 && getComputedStyle(path).stroke === getComputedStyle(path).color);
  assert.ok(drawn, "Accepted work must retain its colored trace");
  await pcb.locator('.pcb-chip[data-kind="manager"] .pcb-bubble').getByText("Accepted (legacy)", { exact: true }).waitFor();
  assert.equal(await pcb.getAttribute("data-paused"), "false");
  assert.equal(await pcb.locator(".pcb-packet, .pcb-chip[data-animated=true]").count(), 0);
  await checkStaticChips(pcb.locator(".pcb-chip"));
  await checkNoRunningAnimations(pcb);
  await pcb.scrollIntoViewIfNeeded();
  await page.screenshot({ path: join(out, "board-pcb-completed-" + size + ".png") });
  setRoleActivity(scenario, "working");
  await pcb.locator('.pcb-chip[data-state="working"]').waitFor();
  assert.equal(await archive.count(), 0);
  assert.equal(await page.locator(".task-lane-header > span").first().textContent(), "Running");
  await page.screenshot({ path: join(out, "board-pcb-rerun-" + size + ".png") });
  scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
  await page.locator(".topbar").getByText("Archiving", { exact: true }).waitFor();
  assert.equal(await pcb.getAttribute("data-paused"), "true");
  await checkNoRunningAnimations(pcb);

  scenario.update({ phase: "abandoning" });
  scenario.updateWorktree({ archiveProgress: { status: "notStarted" } });
  await page.locator(".topbar").getByText("1/1 running", { exact: true }).waitFor();
  assert.equal(await pcb.getAttribute("data-paused"), "true");
  await checkNoRunningAnimations(pcb);
  console.log(size + " passed delivered dispatch, settled animation and archive or abandon pause");
}

const profile = {
  machine: "gpu-box-01-prod-01-accelerator-remote-machine",
  model: "gpt-5.4-codex-2026-03-05-extra-long-context",
};

async function ledgerShots(page: Page, size: string, out: string, view: string) {
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await page.locator('html[data-theme="' + colorScheme + '"]').waitFor();
    const name = "ledger-" + size + "-" + colorScheme + "-" + view;
    await checkUiBaseline(page, name);
    const overflow = await page.locator(".archive-split-body, .archive-ledger, .archive-ledger li, .board-item-top").evaluateAll(
      rows => rows.filter(row => row.scrollWidth > row.clientWidth + 1).map(row => row.textContent));
    assert.deepEqual(overflow, [], name);
    await page.screenshot({ path: join(out, name + ".png") });
  }
}

async function archiveRow(page: Page, size: string) {
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  const archived = page.locator(".archived-sessions");
  if (!(await archived.evaluate(el => el.hasAttribute("open")))) await archived.locator("summary").click();
  return archived.getByRole("button", { name: "Retry failed uploads No date", exact: true });
}

async function checkArchive(page: Page, size: string, out: string) {
  const row = await archiveRow(page, size);
  assert.equal(await row.count(), 1, "Show No date for a legacy archive without a timestamp");
  await row.click();
  const record = page.getByRole("region", { name: "Archive record" });
  const summary = page.getByLabel("Archive summary", { exact: true });
  await summary.getByRole("button", { name: "Details" }).waitFor();
  assert.equal(await record.count(), 0);
  await row.click({ button: "right" });
  await page.getByRole("menuitem", { name: "View archive", exact: true }).click();
  await record.getByText("Legacy archive · unverified").waitFor();
  await ledgerShots(page, size, out, "legacy");
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "chat");
  await page.getByRole("tablist", { name: "Right sidebar tabs" }).getByRole("tab", { name: "Archive", selected: true }).waitFor();
  await page.getByRole("button", { name: "Hide right sidebar" }).click();
  await record.waitFor({ state: "detached" });
  await row.click({ button: "right" });
  await page.getByRole("menuitem", { name: "View board replay" }).click();
  const stage = page.locator(".board-stage");
  await stage.getByText("Read-only archive board replay", { exact: true }).waitFor();
  assert.equal(await stage.locator(".pcb-viewport").getAttribute("data-paused"), "true");
  await checkNoRunningAnimations(stage.locator(".pcb-viewport"));
  assert.equal(await stage.locator(".pcb-hit[aria-label$=' terminal']").count(), 0);
  await stage.getByRole("button", { name: "Previous step" }).click();
  await stage.getByText("REPLAY · #8/9", { exact: true }).waitFor();
  await stage.getByRole("button", { name: "Back to archive", exact: true }).click();
  await stage.getByText("Archived · rev #9", { exact: true }).waitFor();
  await stage.getByRole("button", { name: "Open archive", exact: true }).click();
  await record.waitFor();
  await record.getByRole("button", { name: "View board replay" }).click();
  await stage.waitFor();
  const chat = page.getByRole("group", { name: "Session view" }).getByRole("button", { name: "Chat", exact: true });
  await chat.click();
  await page.locator('.stage-split[data-active-view="chat"]').waitFor();
  assert.ok(await chat.evaluate(el => el === document.activeElement));
  assert.equal(await page.locator("[data-manager-input]").count(), 0);
  console.log(size + " passed archive context menu, read-only replay, history navigation and archive record entry");
}

function reviewedArchive() {
  const scenario = sessionScenario();
  scenario.start();
  const control = showcaseScenario(scenario, profile);
  scenario.update({ name: "Retry failed uploads" });
  const repository = "example/app";
  const pr = (number: number) => ({ number, repository, prUrl: "https://github.com/example/app/pull/" + number });
  const reference = { kind: "pr", label: "Pull request", source: "GitHub", value: "example/app#434", available: true } as const;
  const review = { paneId: "pane:review", prNumber: 434, repository, recordedAt: "2026-12-20T09:00:00Z" };
  const base = { sessionId: "session:demo", from: scenario.managerId, to: review.paneId, inputs: [reference], outputs: [],
    recordedAt: review.recordedAt, dispatchId: "dispatch:first" };
  const events: BoardEvent[] = [
    { ...base, rev: "1", kind: "dispatched", title: "Review retry handling" },
    { ...base, rev: "2", kind: "reportAccepted", title: "Report accepted" },
    { ...base, rev: "3", kind: "reviewChangesRequested", title: "Changes requested", detail: "changesRequested" },
    { ...base, rev: "4", kind: "reviewApproved", title: "Review approved", dispatchId: "dispatch:final", detail: "approved" },
    { ...base, rev: "5", kind: "prUpdated", title: "PR merged", dispatchId: null, detail: "merged", inputs: [],
      outputs: [{ ...reference, value: pr(434).prUrl }] },
  ];
  control.setBoard(base.sessionId, { items: [], events, archiveSummary: {
    finalRev: "5", archivedAt: "2026-12-20T10:00:00Z", keyMilestones: [], eventsPruned: false,
    summary: { latestKind: "prUpdated", latestTitle: "PR merged", doneCount: 1, totalCount: 2 },
    roleFinalStates: [{ paneId: review.paneId, roleId: "role:review", state: "done" }],
  } });
  scenario.archive({
    outcome: "merged", outcomeVerification: "verified", integrationBranch: "integration", pending: [], files: [], prs: [],
    leftovers: [], screens: [], summary: [], deliveryPrs: [
      { ...pr(432), state: "closed", targetBranch: "integration", supersededBy: pr(434) },
      { ...pr(434), state: "merged", targetBranch: "main" },
    ], reviews: [
      { ...review, dispatchId: base.dispatchId, reviewedHeadSha: "5e1f43dc".repeat(5), verdict: "changesRequested" },
      { ...review, dispatchId: "dispatch:final", reviewedHeadSha: "ae5363da".repeat(5), verdict: "approved" },
    ],
  });
  return control;
}

async function checkLedger(page: Page, size: string, out: string) {
  const row = await archiveRow(page, size);
  await row.click();
  await page.getByRole("button", { name: "Details", exact: true }).click();
  const record = page.getByRole("region", { name: "Archive record" });
  await record.getByText("Superseded by #434").waitFor();
  await record.getByText("Changes requested", { exact: true }).waitFor();
  await record.getByText("Passed", { exact: true }).waitFor();
  await ledgerShots(page, size, out, "archive");
  await record.getByRole("button", { name: "View board replay" }).click();
  const stage = page.locator(".board-stage");
  if (await record.isVisible()) await page.getByRole("button", { name: "Hide right sidebar" }).click();
  for (const [state, view] of [["Done", "merged"], ["In progress", "approved"], ["Blocked", "changes"]]) {
    if (view !== "merged") await stage.getByRole("button", { name: "Previous step" }).click();
    const card = stage.locator(".board-item-card").filter({ hasText: "#434" });
    await card.getByText(state, { exact: true }).waitFor();
    if (view === "merged") await stage.locator(".board-item-card").filter({ hasText: "#432" }).getByText("Closed").waitFor();
    const reviewer = stage.locator(".pcb-chip").filter({ has: page.locator(".pcb-chip-name", { hasText: "review" }) });
    await reviewer.getByText(view === "changes" ? "BLOCKED" : "DONE", { exact: true }).waitFor();
    await card.scrollIntoViewIfNeeded();
    await ledgerShots(page, size, out, view);
  }
  console.log(size + " verified delivery ledger, receipt and verdict states in both themes");
}

async function main() {
  await eachWindow(() => {
    const scenario = sessionScenario();
    scenario.update({ name: "Evaluation board" });
    return scenario.control;
  }, checkDraft, undefined, sizes);

  let scenario: ReturnType<typeof sessionScenario>;
  await eachWindow(() => {
    scenario = sessionScenario();
    scenario.update({ name: "Retry failed uploads" });
    scenario.start();
    setRoleActivity(scenario, "working");
    const events = developmentWorkflow("session:demo", scenario.managerId).slice(0, 5);
    const item = events[1].itemAfter!;
    scenario.control.setBoard(item.sessionId, {
      items: [item], events,
      summary: { latestKind: "dispatched", latestTitle: "Preserve request identity", doneCount: 0, totalCount: 1 },
    });
    return scenario.control;
  }, async (page, size, out) => {
    await checkRunning(page, size, out);
    await checkCompletion(page, scenario, size, out);
  }, undefined, sizes);

  await eachWindow(() => {
    const scenario = sessionScenario();
    scenario.update({ name: "Retry failed uploads" });
    scenario.start();
    const events = developmentWorkflow("session:demo", scenario.managerId);
    scenario.control.setBoard("session:demo", { items: [events.at(-1)!.itemAfter!], events });
    addProfile(scenario, profile);
    scenario.archive({ outcome: "merged", pending: [], files: [], prs: [], leftovers: [], screens: [], summary: [] });
    return scenario.control;
  }, checkArchive);
  await eachWindow(reviewedArchive, checkLedger);
}

main().catch(error => { console.error(error); process.exitCode = 1; });
