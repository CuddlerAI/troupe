import assert from "node:assert/strict";
import { cpus, release } from "node:os";
import type { Locator, Page } from "playwright-core";
import { emptySnapshot } from "../src/domain-state";
import { layoutPcb } from "../src/pcb-layout";
import { foldBoardPage, projectBoard } from "../src/board-projection";
import type { BoardEvent, BoardItem, Pane } from "../src/generated/contract";
import { eachWindow } from "../tests/layout/browser";
import { sessionScenario } from "../tests/session-scenario";
import { pane } from "../tests/terminal-scenario";
import { summary } from "./measure";

const roleNames = ["RD", "Reviewer", "Expert", "QA"];
const recordedAt = "2026-12-08T10:00:00Z";
const eventCount = 10_000;

function boardFixture() {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ name: "Board benchmark" });
  const worktree = scenario.updateWorktree({});
  const frozen = worktree.frozenTeam;
  const roles = roleNames.map(name => ({ id: "role:" + name.toLowerCase(), config: { name, instructions: "" } }));
  const running = scenario.updateWorktree({ frozenTeam: { ...frozen, roles, team: { ...frozen.team, config: {
    ...frozen.team.config, roles: roles.map(role => ({ ...frozen.team.config.roles[0], roleId: role.id, count: 5 })),
  } } } });
  const panes: Pane[] = roles.flatMap(role => Array.from({ length: 5 }, (_, i) => {
    const name = role.config.name + "-" + (i + 1);
    return { ...pane("pane:" + name, name, null), role: { roleId: role.id, agent: name },
      state: { kind: "known", activity: { kind: "working" } } as const };
  }));
  scenario.arrange(panes, { kind: "leaf", paneId: panes[0].id });
  const items: BoardItem[] = panes.map((p, index) => ({
    sessionId: session.id, itemId: "item:" + index, position: index, title: "Evaluate " + p.name,
    version: 1, state: "inProgress", links: [], meta: {}, createdAt: recordedAt, updatedAt: recordedAt,
  }));
  const events: BoardEvent[] = [];
  function append(fact: Pick<BoardEvent, "kind" | "title"> & Partial<BoardEvent>) {
    events.push({ sessionId: session.id, recordedAt, rev: String(events.length + 1), inputs: [], outputs: [], ...fact });
  }
  append({ kind: "worktreeStarted", title: "Start evaluation", outputs: panes.map(p => ({
    kind: "textSummary", label: p.name, source: p.id, value: p.role!.roleId, available: true,
  })) });
  for (const item of items) append({ kind: "itemCreated", title: item.title, itemId: item.itemId, itemAfter: item });
  for (let attempt = 0; events.length < eventCount; attempt++) {
    const i = attempt % panes.length;
    const task = { itemId: items[i].itemId, dispatchId: "dispatch:" + attempt };
    append({ ...task, kind: "dispatched", title: "Run evaluation " + attempt, from: session.managerId, to: panes[i].id });
    if (events.length < eventCount) append({ ...task, kind: "reported", title: "Metrics " + attempt,
      from: panes[i].id, to: session.managerId, outputs: [
        { kind: "artifactRef", label: "Evaluation", value: "runs/" + attempt + ".json", source: panes[i].id, available: true },
      ] });
  }
  const summary = { doneCount: 0, totalCount: items.length, latestTitle: events.at(-1)!.title };
  scenario.control.setBoard(session.id, { items, events, summary });
  const detail = { rev: String(eventCount), baselineRev: "0", eventsPruned: false, items, events,
    summary, archiveSummary: null, olderCursor: null, loading: false, loadingOlder: false, error: null };
  return { control: scenario.control, session, snapshot: { ...emptySnapshot(), panes }, worktree: running, detail };
}

async function clickToFrame(page: Page, button: Locator, badge: string, expectedRows: number) {
  await button.evaluate((el, { badge, expectedRows }) => {
    performance.clearMeasures("board-click-to-frame");
    el.addEventListener("click", () => {
      const start = performance.now();
      function checkFrame() {
        const ready = document.querySelector(".board-top-left .badge")?.textContent === badge
          && document.querySelector(".board-event-list")?.childElementCount === expectedRows
          && document.querySelectorAll('.pcb-chip[data-chip-id^="group:"]').length === 4;
        if (ready) requestAnimationFrame(() => performance.measure("board-click-to-frame", { start }));
        else requestAnimationFrame(checkFrame);
      }
      requestAnimationFrame(checkFrame);
    }, { once: true });
  }, { badge, expectedRows });
  await button.click();
  await page.waitForFunction(() => performance.getEntriesByName("board-click-to-frame").length === 1);
  return page.evaluate(() => performance.getEntriesByName("board-click-to-frame")[0].duration);
}

async function main() {
  console.log(JSON.stringify({ platform: process.platform, os: release(), arch: process.arch, cpu: cpus()[0].model,
    node: process.version, roles: 20, rolesPerCluster: 5, items: 20, events: eventCount }));
  const fixture = boardFixture();
  const { detail, control } = fixture;
  const { events } = detail;
  const firstPage = { ...detail, events: events.slice(-100) };
  for (const selectedRev of [null, "5000"]) {
    const timings = [];
    for (let i = 0; i < 21; i++) {
      const start = performance.now();
      const board = projectBoard({ ...fixture, detail: selectedRev === null ? firstPage : detail, selectedRev });
      const clusters = layoutPcb(board.roles).chips.filter(chip => chip.target?.kind === "role-grid");
      timings.push(performance.now() - start);
      assert.equal(board.currentEvent?.rev, selectedRev ?? String(eventCount));
      assert.equal(board.groups.length, 20);
      assert.deepEqual(clusters.map(chip => chip.members.length), [5, 5, 5, 5]);
    }
    console.log(JSON.stringify({ projection: selectedRev ?? "firstPage", firstSampleMs: timings[0],
      warmMs: summary(timings.slice(1)), samplesMs: timings }));
  }
  for (const through of [eventCount, 5000]) {
    const samples = [];
    for (let i = 0; i < 21; i++) {
      const start = performance.now();
      const history = foldBoardPage(undefined, events, String(through));
      samples.push(performance.now() - start);
      assert.equal(history.currentEvent?.rev, String(through));
      assert.equal(history.events.length, through);
      assert.equal(history.items.size, 20);
    }
    console.log(JSON.stringify({ foldThroughRev: through, firstSampleMs: samples[0], warmMs: summary(samples.slice(1)), samplesMs: samples }));
  }
  if (process.argv.includes("--projection-only")) return;
  await eachWindow(() => control, async (page, viewport) => {
    page.setDefaultTimeout(120_000);
    const first = await clickToFrame(page, page.locator(".chat-exec-card-main"), "LIVE · rev #10000", 100);
    assert.equal(await page.locator(".board-item-card").count(), 20);
    console.log(JSON.stringify({ chromium: page.context().browser()!.version(), viewport, firstBoardFrameMs: first }));
    const enterReplay = await clickToFrame(page, page.locator(".board-event-row").first(), "REPLAY · #10000/10000", eventCount);
    console.log(JSON.stringify({ replayIncludingHistoryReadMs: enterReplay }));
    const steps = [];
    for (let i = 0; i < 10; i++) {
      const previous = i % 2 === 0;
      const button = page.locator(".board-step-controls").getByRole("button", { name: previous ? "Previous step" : "Next step", exact: true });
      steps.push(await clickToFrame(page, button, "REPLAY · #" + (previous ? "9999" : "10000") + "/10000", eventCount));
    }
    console.log(JSON.stringify({ replayStepMs: summary(steps), samplesMs: steps }));
  }, undefined, ["1320x840"]);
}

main().catch(error => { console.error(error); process.exitCode = 1; });
