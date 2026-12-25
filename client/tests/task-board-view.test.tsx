import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { BoardSessionDetail } from "../src/board-sync";
import type { BoardEvent, BoardItem } from "../src/generated/contract";
import { TaskBoardView, type TaskBoardViewProps } from "../src/task-board-view";
import { sessionScenario } from "./session-scenario";
import { developmentWorkflow, mlWorkflow, researchWorkflow } from "./board-workflows";
import { pane } from "./terminal-scenario";
import { press } from "./workspace-dom";

async function mountBoard(t: TestContext, draft = false) {
  const scenario = sessionScenario();
  if (draft) scenario.update({ phase: "draft" });
  else scenario.start();
  const client = new ControlClient(scenario.control.open, "desk", 120_000);
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const snapshot = client.store.getState().snapshot;
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); client.stop(); }));
  const props: TaskBoardViewProps = {
    client, snapshot, session: snapshot.sessions[0], worktree: snapshot.worktrees[0],
    project: snapshot.projects[0], entries: [], canSendPrompt: true,
    onOpenChat: t.mock.fn(), onOpenArchive: t.mock.fn(), onOpenRole: t.mock.fn(), onOpenLink: t.mock.fn(),
    onReloadBoard: t.mock.fn(), onLoadOlderEvents: t.mock.fn(),
  };
  const render = async (update: Partial<TaskBoardViewProps>) => {
    Object.assign(props, update);
    await act(async () => root.render(<TaskBoardView {...props} />));
  };
  return { view, props, snapshot, render };
}

const sessionId = "session:demo";
const item: BoardItem = {
  sessionId, itemId: "design", position: 1, title: "Review the design", state: "planned", version: 1,
  createdAt: "2026-12-01T12:00:00Z", updatedAt: "2026-12-01T12:00:00Z", meta: { description: "Design notes" },
  links: [{ kind: "ticket", label: "ENG-107", provider: "linear", externalId: "ENG-107", url: "https://linear.app/workspace/issue/ENG-107" }],
};
const created: BoardEvent = {
  sessionId, rev: "1", recordedAt: item.createdAt, kind: "itemCreated", title: "Registered design",
  inputs: [], outputs: [], itemId: item.itemId, itemAfter: item,
};
const closed: BoardEvent = {
  ...created, rev: "2", kind: "itemClosed", title: "Design accepted", itemAfter: { ...item, state: "done", version: 2 },
  outputs: [{ kind: "artifactRef", value: "notes/design.md", label: "Design file", source: "repo", available: true }],
};

test("a reference whose label is its value separates the source from the label", async t => {
  const { view, render } = await mountBoard(t);
  const event: BoardEvent = { ...created, inputs: [
    { kind: "ticket", label: "ENG-42", value: "ENG-42", source: "linear", available: true },
  ] };
  await render({ detail: boardDetail([event]) });
  const reference = view.querySelector<HTMLElement>(".board-step-detail .board-step-refs li")!;
  assert.match(reference.innerText, /^ENG-42\s+Source: linear · Available$/);
});

test("a historical step pins the board, item state and I/O while new events arrive", async t => {
  const { view, render } = await mountBoard(t);
  const detail = {
    baselineRev: "0", rev: "2", olderCursor: null, loading: false, loadingOlder: false, error: null,
    items: [closed.itemAfter!], events: [created, closed], eventsPruned: false, archiveSummary: null,
    summary: { doneCount: 1, totalCount: 1, latestTitle: closed.title },
  };
  await render({ detail });
  await press(view, "Previous step");
  assert.match(view.textContent!, /REPLAY · #1\/2/);
  assert.match(view.querySelector(".board-item-card")!.textContent!, /Planned/);
  assert.doesNotMatch(view.querySelector(".board-step-detail")!.textContent!, /Design file/);

  const newer: BoardEvent = { ...closed, rev: "3", title: "Published design" };
  await render({ detail: { ...detail, events: [...detail.events, newer], rev: "3" } });
  assert.match(view.textContent!, /REPLAY · #1\/2/);
  assert.match(view.textContent!, /1 new step/);
  await press(view, "Back to LIVE");
  assert.match(view.textContent!, /LIVE · rev #3/);
  assert.match(view.querySelector(".board-item-card")!.textContent!, /Done/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Design file/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Source: repo · Available/);
});

function boardDetail(events: BoardEvent[], items: BoardItem[] = []): BoardSessionDetail {
  return { rev: events.at(-1)?.rev ?? "0", baselineRev: "0", eventsPruned: false, items, events,
    loading: false, loadingOlder: false, olderCursor: null, error: null, archiveSummary: null,
    summary: { doneCount: 0, totalCount: items.length, latestTitle: events.at(-1)?.title ?? "" } };
}

for (const phase of ["draft", "live"]) {
  test(`the ${phase} board opens chat from the Manager chip without a duplicate button`, async t => {
    const { view, render } = await mountBoard(t, phase === "draft");
    const onOpenChat = t.mock.fn();
    await render({ onOpenChat, detail: boardDetail([]) });
    assert.ok(![...view.querySelectorAll("button")].some(button =>
      (button.getAttribute("aria-label") ?? button.textContent?.trim()) === "Chat with Manager"));
    await press(view, "Open Manager conversation");
    assert.equal(onOpenChat.mock.callCount(), 1);
    if (phase === "draft") {
      await press(view, "Open conversation");
      assert.equal(onOpenChat.mock.callCount(), 2);
    }
    assert.equal(view.querySelectorAll(".board-top select").length, 0, "The status row owns Draft Team");
  });
}

for (const phase of ["draft", "abandoning", "archived"] as const) {
  test(`the ${phase} Session freezes the task board circuit`, async t => {
    const { view, render, props } = await mountBoard(t, phase === "draft");
    await render({ session: { ...props.session, phase } });
    assert.equal(view.querySelector(".pcb-circuit")?.getAttribute("data-draft"), String(phase === "draft"));
    assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "true",
      `Freeze the entire PCB while the Session is ${phase}.`);
  });
}

test("a delivered Session freezes the board during archive preflight", async t => {
  const { view, render, props } = await mountBoard(t);
  await render({ session: { ...props.session, phase: "delivered" },
    worktree: { ...props.worktree!, archiveProgress: { status: "running", step: "preflight" } } });
  assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "true");
});

for (const phase of ["executing", "delivered"] as const) {
  test(`a ${phase} board animates the dispatch and keeps accepted or closed work visible without movement`, async t => {
    const { view, render, snapshot, props } = await mountBoard(t);
    const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
    const dispatch: BoardEvent = { ...created, kind: "dispatched", dispatchId: "dispatch:design", from: props.session.managerId, to: rd.id };
    await render({ session: { ...props.session, phase }, snapshot: { ...snapshot, panes: [{ ...rd, state: { kind: "known", activity: { kind: "working" } } }] },
      detail: boardDetail([dispatch]) });
    assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "false");
    assert.equal(view.querySelectorAll('.pcb-signal[data-rev="1"] .pcb-packet').length, 1);
    assert.equal(view.querySelectorAll('.pcb-chip[data-kind="manager"][data-animated="true"]').length, 1);
    assert.equal(view.querySelectorAll('.pcb-chip[data-state="working"][data-animated="true"]').length, 1);
    for (const [kind, tone, label] of [
      ["itemClosed", "green", "Item done"],
      ["reportAccepted", "cyan", "Report received"],
      ["reviewChangesRequested", "amber", "Changes requested"],
      ["reviewApproved", "green", "Review passed"],
      ["reviewAccepted", "neutral", "Accepted (legacy)"],
    ] as const) {
      const settled = { ...closed, kind, dispatchId: dispatch.dispatchId, from: props.session.managerId, to: rd.id };
      await render({ snapshot: { ...snapshot, panes: [{ ...rd, state: { kind: "known", activity: { kind: "done" } } }] },
        detail: boardDetail([dispatch, settled], [closed.itemAfter!]) });
      assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "false");
      assert.equal(view.querySelectorAll('.pcb-chip[data-kind="role"][data-state="done"]').length, 1);
      assert.equal(view.querySelectorAll('.pcb-signal[data-rev="2"][data-settled="true"][data-tone="' + tone + '"] path').length, 1);
      assert.equal(view.querySelector('.pcb-chip[data-kind="manager"] .pcb-bubble')?.textContent, label);
      assert.equal(view.querySelectorAll('.pcb-packet, .pcb-chip[data-animated="true"]').length, 0,
        `Preserve the ${kind} interaction without animating a completed dispatch.`);
    }
    const managerClose = { ...closed, from: props.session.managerId };
    await render({ detail: boardDetail([dispatch, managerClose], [closed.itemAfter!]) });
    assert.equal(view.querySelector('.pcb-chip[data-kind="manager"] .pcb-bubble')?.textContent, "Item done");
    assert.equal(view.querySelectorAll('.pcb-signal, .pcb-packet, .pcb-chip[data-animated="true"]').length, 0,
      "A Manager-only item closure shows a bubble without a destination trace or moving chips.");
  });
}

test("work item selection filters live activity independently of the board's replay step", async t => {
  const { view, render } = await mountBoard(t);
  const second = { ...item, itemId: "release", title: "Prepare release", position: 2 };
  const events = [created, closed,
    { ...created, rev: "3", itemId: second.itemId, itemAfter: second, title: "Release planned" },
    { ...closed, rev: "4", itemId: second.itemId, itemAfter: { ...second, state: "done" as const }, title: "Release accepted" },
  ].map(event => ({ ...event, from: "user", to: "manager" }));
  const openLink = t.mock.fn();
  await render({ detail: boardDetail(events, [closed.itemAfter!, events[3].itemAfter!]), onOpenLink: openLink });
  const items = view.querySelector('[aria-label="Work items"]')!;
  const activity = view.querySelector('[aria-label="Execution activity"]')!;
  const assertLiveBoard = () => {
    assert.match(view.textContent!, /LIVE · rev #4/);
    assert.match(items.textContent!, /2\/2/);
    assert.deepEqual([...items.querySelectorAll(".board-item-top .badge")].map(b => b.textContent), ["Done", "Done"]);
    assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "false");
    assert.ok(view.querySelector('.pcb-signal[data-rev="4"]'));
  };
  const assertAllSteps = () => {
    assert.equal(activity.querySelector(".board-trail-filter"), null);
    assert.equal(items.querySelectorAll(".board-item-card[aria-current]").length, 0);
    assert.equal(activity.querySelectorAll(".board-event-row").length, 4);
    assert.match(activity.querySelector(".board-step-detail")!.textContent!, /Release accepted/);
  };

  await press(items, /Review the design/);
  assertLiveBoard();
  assert.match(activity.querySelector(".board-step-detail")!.textContent!, /Design accepted/);
  assert.deepEqual([...activity.querySelectorAll(".board-event-title")].map(row => row.textContent), [closed.title, created.title]);
  await press(items, /Review the design/);
  assertLiveBoard();
  assert.match(items.querySelector('.board-item-card[aria-current="true"]')!.textContent!, /Review the design/);
  assert.equal(items.querySelectorAll(".board-item-card[aria-pressed]").length, 0,
    "Use aria-current for the selected Work Item. Show all steps clears the filter.");
  assert.equal(activity.querySelectorAll(".board-event-row").length, 2);
  assert.deepEqual(openLink.mock.calls.map(call => call.arguments[0].url), [item.links[0].url, item.links[0].url]);
  await press(activity, "Show all steps");
  assertLiveBoard();
  assertAllSteps();

  await press(items, /Prepare release/);
  await press(activity, /Release planned/);
  assert.match(view.textContent!, /REPLAY · #3\/4/);
  assert.match(items.textContent!, /1\/2/);
  assert.equal(items.querySelector('[aria-current="true"] .badge')?.textContent, "Planned");
  assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "true");
  assert.ok(view.querySelector('.pcb-signal[data-rev="3"]'));
  assert.equal(view.querySelector('.pcb-signal[data-rev="4"]'), null);
  await press(view, "Previous step");
  assert.match(view.textContent!, /REPLAY · #2\/4/);
  assert.doesNotMatch(items.textContent!, /Prepare release/);
  assert.match(activity.querySelector(".board-trail-filter")!.textContent!, /Prepare release/);
  assert.equal(activity.querySelectorAll(".board-event-row").length, 2);
  assert.match(activity.querySelector(".board-step-detail")!.textContent!, /Design accepted/);
  await press(view, "Back to LIVE");
  assertLiveBoard();
  assert.match(activity.querySelector(".board-trail-filter")!.textContent!, /Prepare release/);
  assert.match(activity.querySelector(".board-step-detail")!.textContent!, /Release accepted/);

  await press(view, "Previous step");
  await press(items, /Review the design/);
  assert.match(view.textContent!, /REPLAY · #3\/4/);
  assert.match(activity.querySelector(".board-trail-filter")!.textContent!, /Review the design/);
  assert.match(activity.querySelector(".board-step-detail")!.textContent!, /Release planned/);
  assert.equal(openLink.mock.calls.at(-1)!.arguments[0].itemId, item.itemId);
  await press(activity, "Show all steps");
  assert.match(view.textContent!, /REPLAY · #3\/4/);
  assert.equal(activity.querySelectorAll(".board-event-row").length, 4);
});

test("a planned work item with no steps opens its link and shows its own empty trail", async t => {
  const { view, render } = await mountBoard(t);
  const openLink = t.mock.fn();
  const events = researchWorkflow();
  await render({ detail: boardDetail(events, [item]), onOpenLink: openLink });
  await press(view, /Review the design/);
  assert.match(view.textContent!, /LIVE · rev #4/);
  assert.match(view.querySelector('.board-item-card[aria-current="true"]')!.textContent!, /Planned/);
  assert.equal(openLink.mock.calls[0].arguments[0].url, item.links[0].url);
  assert.match(view.textContent!, /No execution steps recorded for this work item yet/);
  assert.equal(view.querySelector(".board-step-detail"), null);
  assert.equal(view.querySelector(".board-event-row"), null);
  await press(view, "Previous step");
  assert.match(view.textContent!, /REPLAY · #3\/4/);
  assert.match(view.querySelector(".board-trail-filter")!.textContent!, /Review the design/,
    "Keep the selected card's title when it has no events in the replay projection");
  await press(view, "Back to LIVE");
  await render({ detail: boardDetail([...events, { ...closed, rev: "5" }], [closed.itemAfter!]) });
  assert.match(view.textContent!, /LIVE · rev #5/);
  assert.match(view.querySelector('.board-item-card[aria-current="true"]')!.textContent!, /Done/);
  assert.equal(view.querySelectorAll(".board-event-row").length, 1);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Design accepted/);
});

test("filtered replay waits for the complete history before showing its trail", async t => {
  const { view, render } = await mountBoard(t);
  const detail = boardDetail([created, closed], [closed.itemAfter!]);
  await render({ detail: { ...detail, events: [closed], olderCursor: "older" } });
  await press(view, /Review the design/);
  await press(view, "Previous step");
  assert.match(view.textContent!, /REPLAY · #1\/2/);
  const message = "Filtered replay while missingPages must hide the trail filter and duplicate loading note";
  assert.ok(!view.querySelector(".board-trail-filter"), message);
  assert.deepEqual([...view.querySelectorAll(".board-empty-note")].map(note => note.textContent),
    ["Loading session history for replay…"], message);
  assert.ok(!view.querySelector(".board-event-row"), "Wait for all replay pages before showing steps");
  await render({ detail });
  assert.match(view.querySelector(".board-trail-filter")!.textContent!, /Review the design/);
  assert.deepEqual([...view.querySelectorAll(".board-event-title")].map(row => row.textContent), [closed.title, created.title]);
});

test("a delivery PR waits for board details before declaring its trail empty", async t => {
  const { view, render, props } = await mountBoard(t);
  await render({ detail: undefined, worktree: { ...props.worktree!, deliveryBranches: [
    { branch: "rd/design", prUrl: "https://github.com/example/app/pull/42", state: "open" },
  ] } });
  await press(view, /rd\/design/);
  assert.match(view.textContent!, /LIVE · rev #0/);
  assert.equal(view.querySelector(".board-empty-note")?.textContent, "Loading earlier steps for this work item...",
    "Wait for the first board detail response before showing an empty PR trail");
  assert.doesNotMatch(view.textContent!, /No execution steps recorded for this work item yet/);
});

test("an idle history error shows retry controls without a loading or empty trail message", async t => {
  const { view, render } = await mountBoard(t);
  const detail = { ...boardDetail([], [item]), olderCursor: "older", error: "History unavailable" };
  const loadOlder = t.mock.fn();
  await render({ detail, onLoadOlderEvents: loadOlder });
  await press(view, /Review the design/);
  assert.match(view.querySelector(".board-trail-filter")!.textContent!, /Review the design/);
  assert.match(view.querySelector('[role="alert"]')!.textContent!, /History unavailable/);
  assert.ok(!view.querySelector(".board-empty-note"), "Hide loading and empty notes while pagination waits for a retry");
  assert.equal(loadOlder.mock.callCount(), 0);
  await press(view, "Load earlier steps");
  assert.equal(loadOlder.mock.callCount(), 1);
  await render({ detail: { ...detail, loadingOlder: true } });
  assert.equal(view.querySelector(".board-empty-note")?.textContent, "Loading earlier steps for this work item...");
  await render({ detail: { ...detail, olderCursor: null } });
  assert.ok(!view.querySelector(".board-empty-note"), "An error without a cursor does not establish an empty trail");
});

test("a work item in a pruned archive opens its link without selecting a trail", async t => {
  const { view, render, props } = await mountBoard(t);
  const openLink = t.mock.fn();
  await render({ session: { ...props.session, phase: "archived" }, onOpenLink: openLink,
    detail: { ...boardDetail([], [closed.itemAfter!]), eventsPruned: true } });
  await press(view, /Review the design/);
  assert.equal(openLink.mock.callCount(), 1);
  assert.equal(openLink.mock.calls[0].arguments[0].url, item.links[0].url);
  assert.equal(view.querySelector(".board-item-card")?.getAttribute("aria-current"), null);
  assert.ok(!view.querySelector(".board-trail-filter"), "Pruned archives only open the work item's link");
});

test("the PR card opens its linked page and loads its earlier steps while live", async t => {
  const { view, render } = await mountBoard(t);
  const events = developmentWorkflow();
  const complete = boardDetail(events, [events.at(-1)!.itemAfter!]);
  const latest = { ...events.at(-1)!, rev: "10", itemAfter: null, itemId: null, title: "Task delivered", kind: "delivered" as const };
  const older = t.mock.fn();
  const link = t.mock.fn();
  const partial = { ...complete, events: [latest], rev: "10", olderCursor: "history:1" };
  await render({ detail: partial, onOpenLink: link, onLoadOlderEvents: older });
  await press(view, /Fix the retry path/);
  assert.equal(link.mock.callCount(), 1);
  const target = link.mock.calls[0].arguments[0];
  assert.equal(target.url, events.at(-1)!.itemAfter!.links[0].url);
  assert.equal(target.linkKind, "pr");
  assert.equal(target.itemId, "ENG-42");
  assert.equal(older.mock.callCount(), 1);
  assert.match(view.textContent!, /LIVE · rev #10/);
  assert.match(view.textContent!, /Loading earlier steps for this work item/);
  assert.doesNotMatch(view.textContent!, /Loading session history for replay/);
  assert.equal(view.querySelector(".board-step-detail"), null);
  assert.ok(view.querySelector(".pcb-circuit"));
  assert.match(view.querySelector('.board-item-card[aria-current="true"]')!.textContent!, /Done/);
  await render({ detail: { ...partial, events: [events[0], latest], olderCursor: "history:2" } });
  assert.equal(older.mock.callCount(), 2);
  await render({ detail: { ...partial, events: [...events, latest], olderCursor: null } });
  assert.match(view.textContent!, /LIVE · rev #10/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Retry fix complete/);
  await press(view, /Rework requested/);
  assert.match(view.textContent!, /REPLAY · #4\/10/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Keep the original request ID/);
  await press(view.querySelector(".board-event-list")!, /PR merged/);
  assert.match(view.textContent!, /REPLAY · #8\/10/);
  assert.equal(link.mock.callCount(), 1);
});

test("ML replay shows each round's evaluation file and opens the missing-link summary", async t => {
  const { view, render } = await mountBoard(t);
  const events = mlWorkflow();
  const link = t.mock.fn();
  await render({ detail: boardDetail(events), onOpenLink: link });
  await act(async () => view.querySelector<HTMLButtonElement>(".board-item-card")!.click());
  assert.equal(link.mock.callCount(), 1);
  assert.match(link.mock.calls[0].arguments[0].missingReason, /No ticket, PR, or report URL/);
  await press(view, /Evaluation complete/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /runs\/b\/eval.json/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /F1=0.92/);
  await press(view, /Calibrated experiment/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /LR=1e-4/);
  await press(view, /Baseline metrics/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /runs\/a\/eval.json/);
});

test("a filtered research trail keeps the other Expert on the board and isolates ambiguous reports", async t => {
  const { view, render, snapshot } = await mountBoard(t);
  const events = researchWorkflow();
  const roles = ["expert1", "expert2"].map(name => ({ ...pane("pane:" + name, name, null), role: { roleId: "role:expert", agent: name } }));
  const ambiguous: BoardEvent = { ...events[3], rev: "5", title: "Concurrent report", dispatchId: null,
    binding: { kind: "ambiguous", candidates: ["dispatch:docs", "dispatch:survey"] } };
  const openRole = t.mock.fn();
  const openChat = t.mock.fn();
  await render({ snapshot: { ...snapshot, panes: roles }, detail: boardDetail([...events, ambiguous]), onOpenRole: openRole, onOpenChat: openChat });
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Candidate dispatches: dispatch:docs, dispatch:survey/);
  await press(view, "Open expert2 terminal");
  assert.deepEqual(openRole.mock.calls[0].arguments, [{ kind: "instance", paneId: "pane:expert2" }]);
  await press(view, "Open Manager conversation");
  assert.equal(openChat.mock.callCount(), 1);
  await act(async () => [...view.querySelectorAll<HTMLButtonElement>(".board-item-card")].find(b => b.textContent!.includes("primary sources"))!.click());
  assert.match(view.textContent!, /LIVE · rev #5/);
  assert.match(view.querySelector(".board-step-detail")!.textContent!, /Source notes/);
  assert.doesNotMatch(view.querySelector(".board-event-list")!.textContent!, /Survey notes|Concurrent report/);
  assert.equal(view.querySelector('[data-chip-id="pane:pane:expert2"]')?.getAttribute("data-state"), "unknown");
});

for (const withPr of [false, true]) {
  test(`paging a rework card restores its full ${withPr ? "PR" : "dispatch"} trail and preserves the selected step`, async t => {
    const { view, render } = await mountBoard(t);
    const events = mlWorkflow();
    if (withPr) events[0].inputs = [{ kind: "pr", label: "Evaluation PR", value: "example/lab#42", source: "github", available: true }];
    const latest: BoardEvent = { ...researchWorkflow()[0], rev: "7", title: "Separate research" };
    const detail = boardDetail([...events, latest]);
    const openLink = t.mock.fn();
    const loadOlder = t.mock.fn();
    await render({ detail: { ...detail, events: detail.events.slice(3), olderCursor: "older" }, onOpenLink: openLink, onLoadOlderEvents: loadOlder });
    await press(view.querySelector('[aria-label="Work items"]')!, /Calibrated experiment/);
    assert.match(view.textContent!, /LIVE · rev #7/);
    assert.equal(loadOlder.mock.callCount(), 1);
    assert.equal(view.querySelectorAll(".board-event-row").length, 3);
    await render({ detail });

    const title = withPr ? "Evaluation PR" : "Train baseline";
    const assertTrail = () => {
      assert.equal(view.querySelectorAll(".board-event-row").length, 6);
      assert.match(view.querySelector(".board-trail-filter")!.textContent!, new RegExp(title));
      assert.match(view.querySelector('.board-item-card[aria-current="true"]')!.textContent!, new RegExp(title));
    };
    assertTrail();
    assert.match(view.querySelector(".board-step-detail")!.textContent!, /Metrics accepted/);
    await press(view, "Previous step");
    assert.match(view.textContent!, /REPLAY · #6\/7/);
    await press(view, "Next step");
    assert.match(view.querySelector(".board-step-detail")!.textContent!, /Separate research/);
    assertTrail();
    await press(view.querySelector(".board-event-list")!, /Baseline metrics/);
    assert.match(view.querySelector(".board-step-detail")!.textContent!, /runs\/a\/eval.json/);
    assertTrail();
    assert.equal(openLink.mock.callCount(), 1);
  });
}
