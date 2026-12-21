import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import type { CatchUpSummary } from "../src/catch-up";
import { CatchUpBar } from "../src/catch-up-bar";
import { ControlClient } from "../src/control-client";
import { externalClickAction, safeHttpsUrl } from "../src/external-link";
import type { BoardEvent, BoardItem, BoardSummary, Entity, Pane, Session, Team } from "../src/generated/contract";
import { OverlayGuardContext } from "../src/overlay-guard";
import {
  clampRightSplitWidth,
  clampSidebarWidth,
  loadRightSplitRatio,
  resolveRightSplitWidth,
  rightSplitBounds,
  rightSplitStageWidth,
  RIGHT_SPLIT_DEFAULT_RATIO,
  RIGHT_SPLIT_RATIO_KEY,
  saveRightSplitRatio,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_WIDTH_KEY,
} from "../src/pane-resize";
import { SessionWorkspace } from "../src/session-workspace";
import { pendingTargets } from "../src/workspace-sidebar";
import { page } from "./dom";
import { FakeControl, FakeRpcError } from "./fake-control";
import { createBrowserFixture } from "./browser-fixture";
import { creationScenario } from "./board-creation";
import { answerConfirmation } from "./confirm-dialog";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

Object.assign(globalThis, { FormData: page.FormData, localStorage: page.localStorage });

function makeMemoryStorage() {
  const data = new Map<string, string>();
  return {
    data,
    getItem(key: string) {
      return data.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      data.set(key, value);
    },
  };
}

async function mountWorkspace(
  t: TestContext,
  control: FakeControl,
  options?: {
    selected?: string;
    storage?: ReturnType<typeof makeMemoryStorage>;
    onOverlayStateChange?: (state: { overlayCount: number; isDraggingSplit: boolean }) => void;
  },
) {
  const client = new ControlClient(control.open, "desk", 120_000);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  const storage = options?.storage ?? makeMemoryStorage();
  function Workspace() {
    const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
    return <SessionWorkspace
      client={client}
      {...state}
      initialSessionId={options?.selected}
      storage={storage}
      unsentMessages={{}}
      readTerminal={async () => ""}
      readManagerTerminal={async () => ""}
      onOverlayStateChange={options?.onOverlayStateChange}
    />;
  }
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    view.remove();
  }));
  await act(async () => root.render(<Workspace />));
  await act(async () => {
    client.start();
    await control.until(() => client.store.getState().status === "connected");
  });
  return { view, client, storage };
}

function findButton(root: Element, label: string | RegExp) {
  const match = [...root.querySelectorAll("button")].find(item =>
    label instanceof RegExp
      ? label.test(item.textContent ?? "")
      : [item.getAttribute("aria-label"), item.textContent?.trim()].includes(label));
  assert.ok(match, `Expected button matching ${label}`);
  return match;
}

function rightTab(view: Element, name: string) {
  const tabs = view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]');
  assert.ok(tabs);
  return findButton(tabs, name);
}

function setFieldValue(element: HTMLInputElement | HTMLSelectElement, value: string) {
  const proto = element.tagName === "SELECT" ? window.HTMLSelectElement.prototype : window.HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(element, value);
  element.dispatchEvent(new window.Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
}

function makeItem(itemId: string, title: string, state: BoardItem["state"], links: BoardItem["links"] = []): BoardItem {
  return {
    sessionId: "session:demo",
    itemId,
    position: 1,
    title,
    state,
    version: 1,
    links,
    meta: { description: `Details for ${itemId}` },
    createdAt: "2026-12-08T10:00:00Z",
    updatedAt: "2026-12-08T10:05:00Z",
  };
}

function makeEvent(rev: string, kind: BoardEvent["kind"], title: string, extra?: Partial<BoardEvent>): BoardEvent {
  return {
    sessionId: "session:demo",
    rev,
    recordedAt: "2026-12-08T10:01:00Z",
    kind,
    title,
    inputs: [],
    outputs: [],
    ...extra,
  };
}

function publish(control: FakeControl, entity: Entity) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
}

function createRolePane(id: string, name: string, roleId = "role:rd", extra?: Partial<Pane>): Pane {
  return {
    ...pane(id, name, `primary/${name}`),
    role: { roleId, agent: name },
    ...extra,
  };
}

test("task and Manager open Chat, only the task stays highlighted and the caret only toggles expansion", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  const soloTeam: Team = {
    id: "team:solo",
    projectId: scenario.projectId,
    config: { name: "Solo", roles: [] },
  };
  publish(control, { resource: "team", value: soloTeam });
  publish(control, {
    resource: "manager",
    value: {
      id: "manager:solo",
      projectId: scenario.projectId,
      config: { name: "Solo Manager", handbook: "", scope: "solo", cliOrder: ["cli-profile:dev"], defaultTeamId: soloTeam.id },
    },
  });
  const soloSession: Session = {
    id: "session:solo",
    managerId: "manager:solo",
    managerShortId: "sol",
    name: "Solo chat",
    phase: "draft",
    cliSessions: [],
    teamId: "",
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m-solo" },
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  };
  publish(control, { resource: "session", value: soloSession });
  scenario.start();

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });

  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  const taskRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Workspace"));
  const caret = findButton(view, "Toggle Workspace team");
  assert.equal(caret.getAttribute("aria-expanded"), "false");
  assert.equal(view.querySelector(".tree-team-block"), null);
  await act(async () => caret.click());
  const managerRow = [...view.querySelectorAll(".tree-node")].find(el => el.textContent?.includes("Manager"));
  assert.ok(taskRow && managerRow);
  assert.equal(taskRow.classList.contains("active"), true);
  assert.equal(managerRow.classList.contains("active"), false);

  const views = view.querySelector('[role="group"][aria-label="Session view"]')!;
  assert.equal(findButton(views, "Chat").getAttribute("aria-pressed"), "true");
  assert.equal(findButton(views, "Board").getAttribute("aria-pressed"), "false");

  assert.equal(caret.getAttribute("aria-expanded"), "true");
  await act(async () => caret.click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll(".tree-team-block").length, 0);
  await act(async () => findButton(views, "Board").click());
  await act(async () => (taskRow as HTMLButtonElement).click());
  assert.equal(caret.getAttribute("aria-expanded"), "false");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  await act(async () => caret.click());
  assert.ok(view.querySelector(".tree-team-block"));
  await act(async () => (taskRow as HTMLButtonElement).click());
  assert.equal(caret.getAttribute("aria-expanded"), "true");
  assert.equal(taskRow.classList.contains("active"), true);
  assert.equal(view.querySelectorAll(".tree-node.active").length, 0);

  await act(async () => findButton(view, /Manager/).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(taskRow.classList.contains("active"), true);
  assert.equal(view.querySelectorAll(".tree-node.active").length, 0);
  assert.ok(view.querySelector(".tree-task-row.active"));

  const soloRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Solo chat"));
  assert.ok(soloRow);
  assert.equal(view.querySelectorAll('[aria-label="Toggle Solo chat team"]').length, 0);
  await act(async () => (soloRow as HTMLButtonElement).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelector('[aria-label="Session view"]'), null);
  assert.equal(soloRow.classList.contains("active"), true);
  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(rightTab(view, "Terminal").getAttribute("aria-selected"), "true");
  await act(async () => rightTab(view, "Explorer").click());
  assert.equal(rightTab(view, "Explorer").getAttribute("aria-selected"), "true");
  const explorer = view.querySelector('[aria-label="Explorer panel"]');
  assert.ok(explorer, "Show the Explorer panel for the selected Manager-only Session.");
  assert.ok(control.requests.some(request => request.method === "explorer.roots" && request.params.input.sessionId === soloSession.id));
  await act(async () => rightTab(view, "Roles").click());
  assert.match(view.querySelector('[aria-label="Roles panel"]')!.textContent!, /no active or standby roles/i);
});

test("the Session header switches both ways with the sidebar hidden and opens the selected Project home", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { view } = await mountWorkspace(t, scenario.control, { selected: "session:demo" });
  await act(async () => findButton(view, "Hide sidebar").click());
  const header = view.querySelector(".topbar")!;
  const views = header.querySelector('[role="group"][aria-label="Session view"]')!;
  assert.deepEqual([...views.querySelectorAll("button")].map(button => button.textContent), ["Chat", "Board"]);
  const board = findButton(views, "Board");
  const chat = findButton(views, "Chat");
  assert.deepEqual([board.tabIndex, chat.tabIndex], [0, 0], "Keep both Session views in the native Tab order while Chat is selected");
  await act(async () => board.click());
  assert.equal(board.getAttribute("aria-pressed"), "true");
  assert.deepEqual([board.tabIndex, chat.tabIndex], [0, 0], "Keep both Session views in the native Tab order while Board is selected");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  await act(async () => {
    board.focus();
    board.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  });
  assert.ok(document.activeElement === chat, "ArrowRight should leave focus on Chat for keyboard navigation");
  assert.equal(chat.getAttribute("aria-pressed"), "true");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  await act(async () => findButton(header, "Troupe").click());
  assert.match(view.querySelector('[aria-label="Project home"]')?.textContent ?? "", /Troupe/);
});

test("clicking Chat or activating it with Enter focuses the Manager input", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { view } = await mountWorkspace(t, scenario.control, { selected: "session:demo" });
  const views = view.querySelector('[aria-label="Session view"]')!;
  const chat = findButton(views, "Chat");
  for (const action of ["Click", "Enter"]) {
    await act(async () => findButton(views, "Board").click());
    await act(async () => {
      chat.focus();
      if (action === "Enter") {
        const enter = new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
        assert.ok(chat.dispatchEvent(enter), "Allow native button activation with Enter");
      }
      chat.click();
    });
    const input = view.querySelector("[data-manager-input]");
    assert.ok(input && document.activeElement === input, `${action} should focus the Manager input`);
  }
});

test("same-session right-split switches preserve center view and remember Roles/Browser per session", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  const rd1 = createRolePane("pane:rd1", "rd1");
  const rd2 = createRolePane("pane:rd2", "rd2");
  scenario.arrange([rd1, rd2], {
    kind: "split",
    direction: "horizontal",
    ratio: 0.5,
    first: { kind: "leaf", paneId: "pane:rd1" },
    second: { kind: "leaf", paneId: "pane:rd2" },
  });
  control.setBoard("session:demo", {
    rev: "2",
    items: [
      makeItem("ENG-1", "Implement board", "inProgress", [
        { provider: "linear", externalId: "ENG-1", label: "ENG-1", url: "https://linear.app/workspace/issue/ENG-1", kind: "ticket" },
        { provider: "github", externalId: "#42", label: "PR #42", url: "https://github.com/acme/app/pull/42", kind: "pr" },
      ]),
      makeItem("ENG-2", "Unlinked item", "planned", []),
    ],
    events: [makeEvent("1", "worktreeStarted", "Worktree started"), makeEvent("2", "dispatched", "Dispatched rd1")],
  });

  const secondSession: Session = {
    id: "session:second",
    managerId: scenario.managerId,
    managerShortId: "def",
    name: "Second task",
    phase: "executing",
    worktreeId: "wt:second",
    cliSessions: [],
    teamId: "team:launch",
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m2" },
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  };
  publish(control, { resource: "session", value: secondSession });
  publish(control, {
    resource: "worktree",
    value: {
      id: "wt:second",
      sessionId: secondSession.id,
      name: "second-wt",
      primaryMachineId: "machine:primary",
      frozenTeam: {
        team: { id: "team:launch", projectId: scenario.projectId, config: { name: "Engineering team", roles: [{ roleId: "role:rd", count: 1, cliOrder: ["cli-profile:dev"], overrides: "", skills: [] }] } },
        roles: [{ id: "role:rd", config: { name: "RD frontend", instructions: "" } }],
        cliProfiles: [],
      },
      addedRoles: [],
      activity: { kind: "working" },
      archiveProgress: { status: "notStarted" },
      deliveryBranches: [{ branch: "feat/second", prUrl: "https://github.com/acme/app/pull/99", state: "open" }],
      layout: { kind: "leaf", paneId: "pane:sec1" },
    },
  });
  publish(control, {
    resource: "pane",
    value: {
      ...createRolePane("pane:sec1", "sec1"),
      sessionId: secondSession.id,
      worktreeId: "wt:second",
    },
  });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await control.until(() => view.textContent?.includes("Implement board") ?? false);
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  await act(async () => findButton(view, /rd2/).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd2");
  assert.equal(rightTab(view, "Roles").getAttribute("aria-selected"), "true");

  await act(async () => findButton(view, /Implement board/).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Browser panel");
  assert.equal(rightTab(view, "Browser").getAttribute("aria-selected"), "true");
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("linear.app/workspace/issue/ENG-1"));
  assert.equal(view.querySelector('a[href="https://linear.app/workspace/issue/ENG-1"]')?.getAttribute("aria-label"), "Open in External Browser");

  await act(async () => findButton(view, "PR #42").click());
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("github.com/acme/app/pull/42"));

  await act(async () => findButton(view, "Hide right sidebar").click());
  assert.equal(view.querySelectorAll("section.right-split").length, 0);

  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(rightTab(view, "Browser").getAttribute("aria-selected"), "true");
  await act(async () => rightTab(view, "Roles").click());
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd2");

  await act(async () => rightTab(view, "Browser").click());
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("github.com/acme/app/pull/42"));

  await act(async () => findButton(view, /Unlinked item/).click());
  assert.ok(view.querySelector(".browser-viewport-host")?.textContent?.includes("No ticket, PR, or report URL is linked to this item yet."));
  assert.equal(view.querySelectorAll('a[target="_blank"]').length, 0);

  await act(async () => findButton(view, /Implement board/).click());
  await act(async () => findButton(view, "PR #42").click());

  await act(async () => {
    const secondRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Second task"));
    (secondRow as HTMLButtonElement).click();
  });
  assert.equal(view.querySelectorAll("section.right-split").length, 0);
  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(rightTab(view, "Roles").getAttribute("aria-selected"), "true");
  await act(async () => rightTab(view, "Browser").click());
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("pull/99"));
  await act(async () => rightTab(view, "Explorer").click());
  assert.ok(view.querySelector('[aria-label="Explorer panel"]'));

  await act(async () => {
    const firstRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Workspace"));
    (firstRow as HTMLButtonElement).click();
  });
  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(rightTab(view, "Browser").getAttribute("aria-selected"), "true");
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("pull/42"));
  await act(async () => rightTab(view, "Roles").click());
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd2");

  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await act(async () => findButton(view, "Open Manager conversation").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
});

test("work item pills open one page and card clicks fill missing tabs without changing an associated active page", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const ticket = "https://linear.app/workspace/issue/ENG-109";
  const pr = "https://github.com/acme/app/pull/251";
  const item = makeItem("ENG-109", "Browser links", "inProgress", [
    { provider: "linear", externalId: "ENG-109", label: "ENG-109", url: ticket, kind: "ticket" },
    { provider: "github", externalId: "251", label: "PR #251", url: pr, kind: "pr" },
    { provider: "github.com", externalId: "#251", label: "PR #251 (merged)", url: pr.replace("github.com", "GITHUB.COM:443"), kind: "pr" },
    { provider: "github", externalId: "#251", label: "GitHub pull request #251", url: pr, kind: "pr" },
  ]);
  scenario.control.setBoard("session:demo", {
    rev: "2", items: [item],
    events: [makeEvent("1", "worktreeStarted", "Started"), makeEvent("2", "itemCreated", "Linked", { itemId: item.itemId, itemAfter: item })],
  });
  const fake = createBrowserFixture({});
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: fake.bridge } });
  t.after(() => { Object.assign(window, { troupe: previous }); });
  const { view } = await mountWorkspace(t, scenario.control, { selected: "session:demo" });
  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await scenario.control.until(() => !!view.querySelector(".board-item"));
  const card = view.querySelector(".board-item")!;
  assert.equal(card.querySelectorAll("button button").length, 0);
  assert.deepEqual([...card.querySelectorAll(".board-link-pill")].map(el => el.textContent), ["ENG-109", "PR #251 (merged)"]);
  const press = (parent: Element, label: string | RegExp) => act(async () => findButton(parent, label).click());
  const openCalls = () => fake.calls.filter(call => call[0] === "openUrl");
  const tabbar = () => view.querySelector(".browser-tabbar")!;
  await press(card, "PR #251 (merged)");
  assert.equal(card.querySelector(".board-item-card")?.getAttribute("aria-current"), "true");
  assert.equal(fake.snapshot().tabs.length, 1);
  assert.equal(fake.snapshot().tabs[0].url, pr);
  assert.equal(view.querySelector(".board-event-list")!.textContent!.includes("Started"), false);
  assert.match(view.querySelector(".board-event-list")!.textContent!, /Linked/);

  await press(card, /Browser links/);
  const { activeTabId, scope, tabs } = fake.snapshot();
  assert.equal(activeTabId, tabs[0].tabId);
  assert.deepEqual(openCalls(), [["openUrl", scope, pr, { title: "PR #251 (merged)" }],
    ["openUrl", scope, ticket, { activate: false, lazy: true, title: "ENG-109" }]]);
  assert.equal(tabs[1].status, "idle");
  const lazy = tabbar().querySelector('[data-lazy="true"] [role="tab"]')!;
  assert.equal(lazy.textContent, "ENG-109");
  assert.match(lazy.getAttribute("title")!, /load/i);
  await press(tabbar(), "ENG-109");
  assert.equal(fake.snapshot().tabs[1].status, "ready");
  await act(async () => fake.publish({ url: ticket + "/compact-header", sourceUrl: ticket }));
  await press(card, /Browser links/);
  assert.equal(fake.snapshot().activeTabId, tabs[1].tabId);
  assert.equal(openCalls().length, 2);

  await press(tabbar(), "Close tab PR #251 (merged)");
  for (const label of ["Roles", "Terminal", "Explorer"]) {
    await act(async () => rightTab(view, label).click());
    await act(async () => rightTab(view, "Browser").click());
    assert.equal(fake.snapshot().tabs.length, 1);
    assert.equal(fake.snapshot().activeTabId, tabs[1].tabId);
    assert.equal(openCalls().length, 2);
  }
  await press(card, /Browser links/);
  assert.deepEqual(openCalls().at(-1), ["openUrl", scope, pr, { activate: false, lazy: true, title: "PR #251 (merged)" }]);
  await press(tabbar(), "Close tab PR #251 (merged)");
  await press(tabbar(), "Close tab ENG-109");
  await press(card, /Browser links/);
  assert.deepEqual(fake.snapshot().tabs.map(tab => [tab.url, tab.status]), [[ticket, "ready"], [pr, "idle"]]);
  assert.equal(fake.snapshot().activeTabId, fake.snapshot().tabs[0].tabId);
  await press(tabbar(), "New tab");
  await press(tabbar(), "ENG-109");
  await press(tabbar(), "Close tab ENG-109");
  const afterClose = fake.snapshot();
  assert.deepEqual(afterClose.tabs.map(tab => [tab.url, tab.status]), [[pr, "ready"], ["", "idle"]]);
  assert.equal(afterClose.activeTabId, afterClose.tabs[0].tabId);
});

test("ChatExecCard fetches summary once, updates in place with zero board.read(events), Withdraw stays in chat, click opens board", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  control.setBoard("session:demo", {
    rev: "1",
    items: [],
    summary: {
      latestKind: "worktreeStarted",
      latestTitle: "Worktree feature started",
      doneCount: 0,
      totalCount: 0,
      fromActor: "Manager",
      activeActor: "Team",
    },
    events: [makeEvent("1", "worktreeStarted", "Worktree feature started")],
  });

  const { view, client } = await mountWorkspace(t, control, { selected: "session:demo" });
  await control.until(() => (view.querySelector(".chat-exec-card")?.getAttribute("data-board-rev") ?? "0") === "1");

  const cardBefore = view.querySelector(".chat-exec-card");
  assert.ok(cardBefore);
  assert.match(cardBefore.textContent ?? "", /Worktree started/);
  assert.doesNotMatch(view.querySelector(".closure-strip")!.textContent!, /items/);
  assert.equal(control.requests.filter(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "summary").length, 1);
  assert.equal(control.requests.filter(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "events").length, 0);

  const nextSummary: BoardSummary = {
    latestKind: "dispatched",
    latestTitle: "Implement board navigation",
    doneCount: 2,
    totalCount: 5,
    fromActor: "Manager",
    activeActor: "rd1",
    action: "dispatch",
    itemLabel: "ENG-106",
    packetLabel: "spec v2",
  };
  await act(async () => {
    for (const rev of ["2", "3", "4"]) {
      control.appendBoardEvent("session:demo", makeEvent(rev, "dispatched", nextSummary.latestTitle), nextSummary);
    }
  });

  const cardAfter = view.querySelector(".chat-exec-card");
  assert.equal(cardAfter, cardBefore);
  assert.equal(cardAfter?.getAttribute("data-board-rev"), "4");
  assert.doesNotMatch(cardAfter?.textContent ?? "", /Dispatched|Implement board navigation|2\/5 items/);
  assert.match(view.querySelector(".closure-strip")!.textContent!, /2\/5 items/);
  assert.equal(control.requests.filter(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "events").length, 0);

  let withdrawn = 0;
  control.handle("worktree.withdraw", () => {
    withdrawn += 1;
    return scenario.updateWorktree({});
  });
  await act(async () => findButton(cardAfter!, "Withdraw").click());
  await answerConfirmation(false);
  assert.equal(withdrawn, 0);
  await act(async () => findButton(cardAfter!, "Withdraw").click());
  await answerConfirmation(true);
  assert.equal(withdrawn, 1);
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");

  const releaseCurrent = control.hold("board.read");
  await act(async () => (view.querySelector(".chat-exec-card-main") as HTMLButtonElement).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.ok(control.requests.some(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "current"));

  await act(async () => {
    control.appendBoardEvent("session:demo", makeEvent("5", "reported", "Report arrived during board entry"), {
      ...nextSummary, latestKind: "reported", latestTitle: "Report arrived during board entry",
    });
    releaseCurrent();
    await control.until(() => client.store.getState().boardDetails["session:demo"]?.rev === "5");
  });
  assert.deepEqual(control.requests.flatMap(r => r.method === "board.read" && r.params.input.mode === "events"
    ? [[r.params.input.afterRev, r.params.input.throughRev]] : []), [["4", "5"]]);
  assert.match(view.querySelector(".board-stage")!.textContent!, /Report arrived during board entry/);

  await act(async () => findButton(view, "Open Manager conversation").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  const eventsAfterReturn = control.requests.filter(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "events").length;
  await act(async () => {
    control.emit({
      kind: "boardChanged",
      sessionId: "session:demo",
      rev: "6",
      summary: { ...nextSummary, latestTitle: "Updated while back in chat", doneCount: 3 },
    });
  });
  assert.equal(view.querySelector(".chat-exec-card")?.getAttribute("data-board-rev"), "6");
  assert.ok(findButton(view.querySelector(".closure-strip")!, "3/5 items"), "Prefer a newer summary over cached Board details");
  assert.equal(control.requests.filter(r => r.method === "board.read" && (r.params as { input?: { mode?: string } }).input?.mode === "events").length, eventsAfterReturn);
});

test("six entry points: NewTaskModal, NewProjectModal, Onboarding, pendingTargets, CatchUpBar, and tree context menu", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  const rd1 = createRolePane("pane:rd1", "rd1", "role:rd", {
    state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve test?", actions: ["openTerminal"] } },
  });
  scenario.arrange([rd1], { kind: "leaf", paneId: "pane:rd1" });

  const { view, client } = await mountWorkspace(t, control, { selected: "session:demo" });

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  const roleTargets = pendingTargets(client.store.getState().snapshot, client.store.getState().snapshot.sessions[0]);
  assert.deepEqual(roleTargets.pending, [
    { id: "session:demo", split: { kind: "instance", paneId: "pane:rd1" }, inspectorTab: "terminal", focus: "terminal" },
  ]);
  await act(async () => findButton(view, "1 waiting").click());
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd1");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  await act(async () => {
    publish(control, {
      resource: "pane",
      value: { ...rd1, state: { kind: "known", activity: { kind: "idle" } } },
    });
    scenario.update({
      managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Choose target", actions: ["openTerminal"] } },
    });
    await control.until(() => client.store.getState().snapshot.sessions[0].managerState.kind === "known");
  });
  const managerPending = pendingTargets(client.store.getState().snapshot, client.store.getState().snapshot.sessions[0]);
  assert.deepEqual(managerPending.pending, [
    { id: "session:demo", view: "chat", split: null, managerTerminal: false },
  ]);
  await act(async () => findButton(view, "1 waiting").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll("section.right-split").length, 0);

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await act(async () => findButton(view, /rd1/).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.ok(view.querySelector("section.right-split"));

  control.handle("session.create", input => {
    const created: Session = {
      id: "session:created",
      managerId: input.managerId,
      managerShortId: "new",
      name: input.name,
      phase: "draft",
      cliSessions: [],
      teamId: input.teamId ?? "team:launch",
      managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m-new" },
      conversationState: { kind: "ready" },
      managerState: { kind: "known", activity: { kind: "idle" } },
    };
    publish(control, { resource: "session", value: created });
    return created;
  });
  await act(async () => findButton(view, "Toggle Waiting tasks").click());
  assert.equal(view.querySelectorAll(".tree-task-row").length, 0);
  await act(async () => findButton(view, "New task in Troupe").click());
  const nameInput = view.querySelector<HTMLInputElement>("#new-task-name")!;
  const teamSelect = view.querySelector<HTMLSelectElement>("#new-task-team")!;
  await act(async () => {
    setFieldValue(nameInput, "Fresh feature");
    setFieldValue(teamSelect, "team:other");
  });
  await act(async () => findButton(view, "Create task").click());
  await act(async () => control.until(() => view.querySelector(".topbar-task")?.textContent === "Fresh feature"));
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll("section.right-split").length, 0);
  assert.equal(view.querySelectorAll(".tree-node.active").length, 0);
  assert.ok(view.querySelector(".tree-task-row.active"));

  const freshTaskRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Fresh feature")) as HTMLButtonElement;
  await act(async () => {
    freshTaskRow.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 50, clientY: 50 }));
  });
  const menuItems = [...document.querySelectorAll('[role="menuitem"]')].map(el => el.textContent?.trim());
  assert.deepEqual(menuItems.slice(0, 2), ["Open conversation", "Open task board"]);
  await act(async () => (document.querySelectorAll('[role="menuitem"]')[1] as HTMLButtonElement).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
});

test("NewProjectModal and Onboarding land in chat with cleared right split", async t => {
  const control = creationScenario();

  const { view } = await mountWorkspace(t, control);
  const dialog = view.querySelector("dialog.ob-dialog[open]");
  assert.ok(dialog);
  const pathInput = dialog.querySelector<HTMLInputElement>("#project-folder-input")!;
  await act(async () => setFieldValue(pathInput, "/tmp/demo-ob"));
  await act(async () => findButton(dialog, "Create & Start Chat").click());
  await control.until(() => view.querySelector("dialog.ob-dialog[open]") === null);
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll("section.right-split").length, 0);

  await act(async () => findButton(view, "New project").click());
  const modal = view.querySelector('dialog[open][aria-label="Create Project & Team"]')!;
  assert.ok(modal);
  const modalPath = modal.querySelector<HTMLInputElement>("#project-folder-input")!;
  await act(async () => setFieldValue(modalPath, "/tmp/demo-proj"));
  await act(async () => findButton(modal, "Create & Start Chat").click());
  await control.until(() => view.querySelector('dialog[open][aria-label="Create Project & Team"]') === null);
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll("section.right-split").length, 0);
});

test("CatchUpBar routes Manager question to chat and live Role pane to right-split terminal", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  const rd1 = createRolePane("pane:rd1", "rd1", "role:rd", {
    state: { kind: "known", activity: { kind: "blocked", reason: "permission", message: "Allow bash?", actions: ["openTerminal"] } },
  });
  scenario.arrange([rd1], { kind: "leaf", paneId: "pane:rd1" });
  scenario.update({
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Ship now?", actions: ["openTerminal"] } },
  });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  const summaryBtn = findButton(view, /Since you were away/);
  await act(async () => summaryBtn.click());
  const list = document.querySelector('[aria-label="Catch-up items"]')!;
  assert.ok(list);

  await act(async () => findButton(list, /Allow bash\?/).click());
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd1");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  await act(async () => findButton(list, /Ship now\?/).click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelectorAll("section.right-split").length, 0);
});

test("Draft Team partial update, Rename partial update, Draft start conflict refresh, and Draft Board kickoff", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.update({});
  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });

  const chatSelect = view.querySelector<HTMLSelectElement>(".draft-controls select")!;
  await act(async () => setFieldValue(chatSelect, "team:other"));
  const firstUpdate = control.requests.filter(r => r.method === "session.update").at(-1)!;
  assert.deepEqual((firstUpdate.params as { input: unknown }).input, { id: "session:demo", config: { teamId: "team:other" } });

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  const boardSelect = view.querySelector<HTMLSelectElement>('select[aria-label="Board draft team"]')!;
  assert.equal(boardSelect.value, "team:other");
  await act(async () => setFieldValue(boardSelect, "team:launch"));
  const secondUpdate = control.requests.filter(r => r.method === "session.update").at(-1)!;
  assert.deepEqual((secondUpdate.params as { input: unknown }).input, { id: "session:demo", config: { teamId: "team:launch" } });

  const taskRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Workspace")) as HTMLButtonElement;
  await act(async () => {
    taskRow.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 20, clientY: 20 }));
  });
  const renameBtn = [...document.querySelectorAll('[role="menuitem"]')].find(el => el.textContent?.trim() === "Rename task...") as HTMLButtonElement;
  await act(async () => renameBtn.click());
  const renameDialog = view.querySelector<HTMLElement>('dialog[aria-label="Rename task"]')!;
  const renameInput = renameDialog.querySelector<HTMLInputElement>('input[name="name"]')!;
  await act(async () => setFieldValue(renameInput, "Renamed task"));
  await act(async () => findButton(renameDialog, "Rename task").click());
  const renameUpdate = control.requests.filter(r => r.method === "session.update").at(-1)!;
  assert.deepEqual((renameUpdate.params as { input: unknown }).input, { id: "session:demo", config: { name: "Renamed task" } });

  const quickInput = view.querySelector<HTMLInputElement>('input[aria-label="Quick message to Manager"]')!;
  await act(async () => setFieldValue(quickInput, "Start implementing"));
  await act(async () => findButton(view, "Send").click());
  await control.until(() => control.managerInput.some(item => item.text === "Start implementing"));
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  control.handle("session.update", () => {
    scenario.start();
    throw new FakeRpcError("Session worktree already started", -32000);
  });
  await act(async () => setFieldValue(view.querySelector<HTMLSelectElement>('select[aria-label="Board draft team"]')!, "team:other"));
  await control.until(() => (view.textContent ?? "").includes("Work already started. Team is locked to"));
  assert.ok(control.requests.some(r => r.method === "session.get"));
  assert.ok(control.requests.some(r => r.method === "worktree.get"));

  await act(async () => scenario.fail());
  assert.ok(view.querySelector('section[aria-label="Preparation failed"]'));
  assert.ok(findButton(view, "Retry preparation"));
});

test("archived draft shows non-misleading copy and View board replay; 30-day pruned archive shows milestones", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  control.setBoard("session:demo", {
    rev: "3",
    eventsPruned: true,
    items: [makeItem("ENG-9", "Pre-registered task", "planned")],
    events: [],
    archiveSummary: {
      finalRev: "3",
      archivedAt: "2026-10-01T00:00:00Z",
      eventsPruned: true,
      roleFinalStates: [{ paneId: "pane:rd1", roleId: "role:rd", state: "done" }],
      keyMilestones: [{ rev: "1", kind: "itemCreated", recordedAt: "2026-10-01T00:00:00Z", title: "Registered ENG-9" }],
      summary: { latestKind: "archived", latestTitle: "Archived draft", doneCount: 0, totalCount: 1 },
    },
  });
  publish(control, {
    resource: "archive",
    value: {
      sessionId: "session:demo",
      outcome: "conclusionsOnly",
      files: [],
      prs: [],
      pending: [],
      leftovers: [],
      screens: [],
      summary: [],
    },
  });
  scenario.update({ phase: "archived", worktreeId: undefined });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });
  const recordSelector = 'section[aria-label="Archive record"]';
  assert.equal(view.querySelectorAll(recordSelector).length, 0);
  assert.match(view.querySelector('[aria-label="Archive summary"]')?.textContent ?? "", /Archive · Archived draft/);
  await act(async () => findButton(view, "Details").click());
  const archiveRegion = view.querySelector(recordSelector);
  assert.ok(archiveRegion);
  assert.match(archiveRegion.textContent ?? "", /Archive record · Archived draft/);
  assert.match(archiveRegion.textContent ?? "", /Archived before starting a Worktree/);

  await act(async () => findButton(archiveRegion, "View board replay").click());
  await control.until(() => (view.textContent ?? "").includes("Detailed step history expired"));
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.match(view.textContent ?? "", /Pre-registered task/);
  assert.match(view.textContent ?? "", /Registered ENG-9/);
  assert.match(view.textContent ?? "", /30-day retention window/);

  await act(async () => findButton(view, "Open archive").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.ok(view.querySelector(recordSelector));
  assert.equal(findButton(view, "Hide details").getAttribute("aria-expanded"), "true");
});

test("an archived Session whose Team was removed offers Board when its archive contains a replay", async t => {
  const scenario = sessionScenario();
  const session = scenario.update({ phase: "archived", teamId: "team:removed", worktreeId: null });
  const record = { sessionId: session.id, outcome: "conclusionsOnly" as const, files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] };
  publish(scenario.control, { resource: "archive", value: record });
  const { view } = await mountWorkspace(t, scenario.control, { selected: session.id });
  assert.ok(!view.querySelector('[aria-label="Session view"]'), "Hide the view switch when there is no Team or board replay");
  const boardSummary = {
    finalRev: "2", archivedAt: "2026-10-01T00:00:00Z", eventsPruned: true, keyMilestones: [], roleFinalStates: [],
    summary: { latestTitle: "Task archived", doneCount: 1, totalCount: 1 },
  };
  scenario.control.setBoard(session.id, { rev: boardSummary.finalRev, items: [], events: [], eventsPruned: true, archiveSummary: boardSummary });
  await act(async () => publish(scenario.control, { resource: "archive", value: { ...record, boardSummary } }));
  const views = view.querySelector('[aria-label="Session view"]')!;
  await act(async () => findButton(views, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  await act(async () => findButton(views, "Chat").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
});

test("right sidebar widths use the shared stage and protect the center at the upper bound", () => {
  assert.equal(RIGHT_SPLIT_DEFAULT_RATIO, 0.42);
  for (const [windowWidth, leftWidth, stageWidth, rightWidth] of [
    [1282, 292, 978, 411], [1440, 260, 1168, 491], [1920, 260, 1648, 692], [1280, 260, 1008, 423],
  ]) {
    assert.equal(rightSplitStageWidth(windowWidth, leftWidth), stageWidth);
    assert.equal(resolveRightSplitWidth(RIGHT_SPLIT_DEFAULT_RATIO, windowWidth, leftWidth), rightWidth);
  }
  assert.equal(rightSplitStageWidth(1282, 0), 1276);
  assert.equal(rightSplitStageWidth(200, 292), 0);
  assert.deepEqual(rightSplitBounds(1282, 292), { min: 320, max: 537 });
  assert.equal(clampRightSplitWidth(704, 1282, 292), 537);
  assert.equal(clampRightSplitWidth(100, 1282, 292), 320);
  assert.deepEqual(rightSplitBounds(800, 0), { min: 320, max: 434 });
  assert.deepEqual(rightSplitBounds(800, 260), { min: 320, max: 320 });
  assert.equal(resolveRightSplitWidth(RIGHT_SPLIT_DEFAULT_RATIO, 800, 260), 320);
});

test("only a finite fractional right sidebar preference overrides the default", () => {
  const storage = makeMemoryStorage();
  assert.equal(RIGHT_SPLIT_RATIO_KEY, "troupe.layout.rightSplitRatio");
  storage.setItem("troupe.layout.rightSplitWidth", "704");
  assert.equal(loadRightSplitRatio(storage), RIGHT_SPLIT_DEFAULT_RATIO);
  for (const invalid of ["", "NaN", "Infinity", "-0.1", "0", "1", "704"]) {
    storage.setItem(RIGHT_SPLIT_RATIO_KEY, invalid);
    assert.equal(loadRightSplitRatio(storage), RIGHT_SPLIT_DEFAULT_RATIO, `Ignore invalid ratio '${invalid}'.`);
  }
  saveRightSplitRatio(storage, 0.45678);
  assert.equal(Number(storage.getItem(RIGHT_SPLIT_RATIO_KEY)), 0.4568);
  assert.equal(loadRightSplitRatio(storage), 0.4568);
});

test("the workspace stores the right sidebar ratio and reapplies it as the window and left sidebar resize", async t => {
  const resizeWindow = (width: number) => act(async () => page.happyDOM.setViewport({ width }));
  const originalWidth = window.innerWidth;
  t.after(() => resizeWindow(originalWidth));
  await resizeWindow(1282);
  const scenario = sessionScenario();
  scenario.start();
  const storage = makeMemoryStorage();
  storage.setItem("troupe.layout.rightSplitWidth", "704");
  storage.setItem(SIDEBAR_WIDTH_KEY, "292");
  const { view } = await mountWorkspace(t, scenario.control, { selected: "session:demo", storage });
  await act(async () => findButton(view, "Show right sidebar").click());
  const right = view.querySelector<HTMLElement>('[aria-label="Resize right panel"]')!;
  const panel = view.querySelector<HTMLElement>(".right-sidebar")!;
  const checkWidth = (expected: number) => {
    assert.equal(Number(right.getAttribute("aria-valuenow")), expected);
    assert.equal(panel.style.width, `${expected}px`);
  };
  const pressKey = (handle: HTMLElement, key: string) => act(async () => {
    handle.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
  checkWidth(411);
  assert.equal(right.dataset.defaultWidth, "411");
  await pressKey(right, "End");
  checkWidth(537);
  assert.equal(978 - Number(right.getAttribute("aria-valuenow")), 441);
  await act(async () => { right.dispatchEvent(new window.MouseEvent("dblclick", { bubbles: true })); });
  checkWidth(411);
  assert.equal(Number(storage.getItem(RIGHT_SPLIT_RATIO_KEY)), 0.42);
  await pressKey(right, "ArrowLeft");
  checkWidth(427);
  assert.equal(Number(storage.getItem(RIGHT_SPLIT_RATIO_KEY)), 0.4366);

  await resizeWindow(1600);
  checkWidth(566);
  await resizeWindow(1200);
  checkWidth(391);
  await act(async () => findButton(view, "Hide sidebar").click());
  checkWidth(521);
  await act(async () => findButton(view, "Show sidebar").click());
  checkWidth(391);
  await pressKey(view.querySelector<HTMLElement>('[aria-label="Resize sidebar"]')!, "ArrowRight");
  checkWidth(384);
  await resizeWindow(800);
  checkWidth(320);
  await resizeWindow(1200);
  checkWidth(384);
  assert.equal(Number(storage.getItem(RIGHT_SPLIT_RATIO_KEY)), 0.4366);
});

test("left sidebar width clamping, keyboard resize, double-click reset, and unified overlayCount", async t => {
  assert.equal(SIDEBAR_DEFAULT_WIDTH, 308);
  assert.equal(clampSidebarWidth(SIDEBAR_DEFAULT_WIDTH, 800, false), 308);
  assert.equal(clampSidebarWidth(SIDEBAR_DEFAULT_WIDTH, 800, true), 260,
    "Reserve a 208px center column for the composer with both sidebars visible at 800px");
  assert.equal(clampSidebarWidth(120, 1320, false), 200);
  assert.equal(clampSidebarWidth(500, 1320, false), 420);

  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  const overlayEvents: { overlayCount: number; isDraggingSplit: boolean }[] = [];
  const storage = makeMemoryStorage();
  storage.setItem(RIGHT_SPLIT_RATIO_KEY, "0.48");

  const { view } = await mountWorkspace(t, control, {
    selected: "session:demo",
    storage,
    onOverlayStateChange: state => overlayEvents.push(state),
  });

  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(view.querySelector<HTMLElement>(".right-sidebar")?.style.width,
    `${resolveRightSplitWidth(0.48, window.innerWidth, SIDEBAR_DEFAULT_WIDTH)}px`);
  await act(async () => rightTab(view, "Browser").click());
  const host = () => view.querySelector(".browser-viewport-host")!;
  assert.equal(host().getAttribute("data-overlay-count"), "0");
  assert.equal(host().getAttribute("data-native-hidden"), "false");

  const leftResizer = view.querySelector<HTMLElement>('[aria-label="Resize sidebar"]')!;
  await act(async () => {
    leftResizer.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  });
  assert.equal(storage.getItem(SIDEBAR_WIDTH_KEY), String(SIDEBAR_DEFAULT_WIDTH + 16));
  await act(async () => {
    leftResizer.dispatchEvent(new window.MouseEvent("dblclick", { bubbles: true, cancelable: true }));
  });
  assert.equal(storage.getItem(SIDEBAR_WIDTH_KEY), String(SIDEBAR_DEFAULT_WIDTH));

  await act(async () => findButton(view, "New task in Troupe").click());
  assert.equal(host().getAttribute("data-overlay-count"), "1");
  assert.equal(host().getAttribute("data-native-hidden"), "true");
  const taskRow = [...view.querySelectorAll(".tree-task-row")].find(el => el.textContent?.includes("Workspace")) as HTMLButtonElement;
  await act(async () => {
    taskRow.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 20, clientY: 20 }));
  });
  assert.equal(host().getAttribute("data-overlay-count"), "2");
  assert.equal(host().getAttribute("data-native-hidden"), "true");
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.equal(host().getAttribute("data-overlay-count"), "1");
  assert.equal(host().getAttribute("data-native-hidden"), "true");
  await act(async () => findButton(view, "Cancel").click());
  assert.equal(host().getAttribute("data-overlay-count"), "0");
  assert.equal(host().getAttribute("data-native-hidden"), "false");

  const down = new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true, button: 0, clientX: 260 });
  Object.defineProperty(down, "pointerId", { value: 7 });
  await act(async () => {
    leftResizer.dispatchEvent(down);
  });
  assert.equal(host().getAttribute("data-dragging-split"), "true");
  assert.equal(host().getAttribute("data-native-hidden"), "true");
  assert.ok(Number(host().getAttribute("data-overlay-count")) >= 1);

  const cancel = new window.Event("pointercancel", { bubbles: true });
  Object.defineProperty(cancel, "pointerId", { value: 7 });
  await act(async () => {
    window.dispatchEvent(cancel);
  });
  assert.equal(host().getAttribute("data-dragging-split"), "false");
  assert.equal(host().getAttribute("data-overlay-count"), "0");
  assert.equal(host().getAttribute("data-native-hidden"), "false");
  assert.ok(overlayEvents.some(item => item.isDraggingSplit && item.overlayCount > 0));
});

test("Board external links retain their HTTPS policy while the browser accepts local HTTP pages", async t => {
  const rejected = [
    "",
    "http://github.com/org/repo",
    "javascript:alert(1)",
    "file:///etc/passwd",
    "https://localhost/dev",
    "https://sub.localhost:8443/path",
    "https://localhost./path",
    "https://127.0.0.1/admin",
    "https://127.255.0.1/admin",
    "https://2130706433/admin",
    "https://0.0.0.0/admin",
    "https://169.254.169.254/latest/meta-data/",
    "https://[::1]/admin",
    "https://[::]/admin",
    "https://[fe80::1]/admin",
    "https://[::ffff:127.0.0.1]/admin",
    "https://[::ffff:169.254.169.254]/meta",
    "https://user:pass@github.com/org/repo",
    "https://github.com/org/repo with space",
    "https://github.com/org\\repo",
    "https://github.com/org\nrepo",
    "https://.github.com/org/repo",
    "https://foo..bar.com/org/repo",
  ];
  for (const url of rejected) {
    assert.equal(safeHttpsUrl(url), undefined, `Expected ${url} to be rejected`);
  }
  assert.equal(safeHttpsUrl("https://github.com/acme/app/pull/217"), "https://github.com/acme/app/pull/217");
  assert.equal(safeHttpsUrl("https://linear.app/workspace/issue/ENG-106"), "https://linear.app/workspace/issue/ENG-106");
  assert.equal(safeHttpsUrl("https://10.20.30.40/report.html"), "https://10.20.30.40/report.html");
  assert.equal(safeHttpsUrl("https://[2001:db8::1]/report"), "https://[2001:db8::1]/report");

  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  control.setBoard("session:demo", {
    rev: "2",
    items: [
      makeItem("ENG-1", "Safe item", "inProgress", [
        { provider: "github", externalId: "#217", label: "PR #217", url: "https://github.com/acme/app/pull/217", kind: "pr" },
        { provider: "custom", externalId: "local", label: "Local preview", url: "http://localhost:3000/preview", kind: "report" },
      ]),
    ],
    events: [makeEvent("1", "worktreeStarted", "Started"), makeEvent("2", "itemCreated", "Created")],
  });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });
  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await control.until(() => (view.textContent ?? "").includes("Safe item"));

  await act(async () => findButton(view, /Safe item/).click());
  const externalAnchor = view.querySelector<HTMLAnchorElement>('a[data-external-link="true"]');
  assert.ok(externalAnchor);
  assert.equal(externalAnchor.getAttribute("href"), "https://github.com/acme/app/pull/217");
  assert.deepEqual(externalClickAction(externalAnchor), {
    channel: "board:openExternal",
    href: "https://github.com/acme/app/pull/217",
  });

  await act(async () => findButton(view, "Local preview").click());
  assert.equal(view.querySelectorAll('a[data-external-link="true"]').length, 0);
  assert.equal(view.querySelector<HTMLInputElement>('.browser-url-text')?.value, "http://localhost:3000/preview");
});

test("P3 & B3: archiving an open standby Role replaces its controls with a Roles empty state and preserves board replay", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  publish(control, {
    resource: "cliProfile",
    value: { id: "cli-profile:dev", config: { name: "Dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [] } },
  });
  scenario.update({ teamId: "team:launch" });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });
  await act(async () => findButton(view, "Show right sidebar").click());
  assert.equal(rightTab(view, "Roles").getAttribute("aria-selected"), "true");
  const rightBefore = view.querySelector("section.right-split")!;
  assert.ok(rightBefore);
  assert.match(rightBefore.textContent ?? "", /on call/);
  assert.equal(rightBefore.querySelector<HTMLButtonElement>('button[aria-label^="Default model for"]')!.disabled, false);
  assert.ok([...rightBefore.querySelectorAll("button")].some(btn => btn.textContent?.includes("Role config")));

  await act(async () => {
    scenario.update({ phase: "archived", worktreeId: undefined });
  });
  assert.equal(rightTab(view, "Roles").getAttribute("aria-selected"), "true");
  const rightArchived = view.querySelector(".right-sidebar")!;
  assert.match(rightArchived.textContent ?? "", /archived/i);
  assert.equal(rightArchived.querySelectorAll(".dispatch-form, button[aria-label^='Default model for']").length, 0);
  assert.equal([...rightArchived.querySelectorAll("button")].some(btn => btn.textContent?.includes("Role config")), false);
  await act(async () => findButton(view, "Hide right sidebar").click());
  assert.equal(view.querySelectorAll(".right-sidebar").length, 0);

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  await control.until(() => view.querySelector(".stage-split")?.getAttribute("data-active-view") === "board");
  assert.equal(view.querySelectorAll(".board-error-box").length, 0);
  const draftArchivedText = view.querySelector(".board-stage")?.textContent ?? "";
  assert.match(draftArchivedText, /Archived before starting a Worktree/);
  assert.match(draftArchivedText, /No execution events were recorded for this archived draft/);

  const scenario2 = sessionScenario();
  scenario2.start();
  scenario2.control.setBoard("session:demo", {
    rev: "0",
    items: [],
    events: [],
    summary: { latestKind: "archived", latestTitle: "Task archived", doneCount: 0, totalCount: 0 },
  });
  scenario2.archive({ outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] });

  const { view: view2 } = await mountWorkspace(t, scenario2.control, { selected: "session:demo" });
  await act(async () => findButton(view2, "Show right sidebar").click());
  await act(async () => rightTab(view2, "Roles").click());
  assert.match(view2.querySelector(".right-sidebar")!.textContent!, /archived/i);
  const execCardText = view2.querySelector(".chat-exec-card")?.textContent ?? "";
  assert.equal(execCardText.includes("Waiting for breakdown"), false);
  assert.equal(execCardText.includes("Waiting for task breakdown"), false);
  assert.match(execCardText, /Worktree started.*View board/);

  await act(async () => findButton(view2.querySelector(".topbar")!, "Board").click());
  await scenario2.control.until(() => view2.querySelector(".stage-split")?.getAttribute("data-active-view") === "board");
  await scenario2.control.until(() => !(view2.querySelector(".board-stage")?.textContent ?? "").includes("Loading..."));
  assert.equal(view2.querySelectorAll(".board-error-box").length, 0);
  const text = view2.querySelector(".board-stage")?.textContent ?? "";
  assert.equal(text.includes("Waiting for breakdown"), false);
  assert.equal(text.includes("Waiting for task breakdown"), false);
  assert.match(text, /0 items/);
  assert.match(text, /No work items or delivery PRs were recorded for this archived task/);
  assert.match(text, /No execution events were recorded for this archived task/);
});

test("P4: omitted teamId resolves defaultTeamId consistently while deleted teamId stays visible and selectable across Chat, Board, and Sidebar", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.update({ teamId: "" });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });
  const chatSelect = view.querySelector<HTMLSelectElement>(".draft-controls select")!;
  assert.equal(chatSelect.value, "team:launch");
  assert.equal(chatSelect.textContent?.includes("Deleted Team"), false);
  assert.ok(view.querySelector('[aria-label="Toggle Workspace team"]'));

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  const boardSelect = view.querySelector<HTMLSelectElement>('select[aria-label="Board draft team"]')!;
  assert.equal(boardSelect.value, "team:launch");
  assert.equal(boardSelect.textContent?.includes("Deleted Team"), false);

  await act(async () => {
    scenario.update({ teamId: "team:deleted" });
  });
  assert.equal(view.querySelectorAll('[aria-label="Toggle Workspace team"]').length, 0);
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  const deletedChatSelect = view.querySelector<HTMLSelectElement>(".draft-controls select")!;
  assert.equal(deletedChatSelect.value, "team:deleted");
  assert.match(deletedChatSelect.textContent ?? "", /Deleted Team \(team:deleted\)/);

  await act(async () => setFieldValue(deletedChatSelect, "team:launch"));
  const update = control.requests.filter(r => r.method === "session.update").at(-1)!;
  assert.deepEqual((update.params as { input: unknown }).input, { id: "session:demo", config: { teamId: "team:launch" } });
});

test("P5: topbar reflects rightSplitVisible, empty-role switch resets viewBySession, CatchUpBar releases overlayCount when emptied, and Browser does not cache empty placeholder", async t => {
  const scenario = sessionScenario();
  const { control } = scenario;
  const soloTeam: Team = { id: "team:empty", projectId: scenario.projectId, config: { name: "Solo", roles: [] } };
  publish(control, { resource: "team", value: soloTeam });
  scenario.update({ teamId: "team:launch" });

  const { view } = await mountWorkspace(t, control, { selected: "session:demo" });

  await act(async () => findButton(view, "Show right sidebar").click());
  await act(async () => rightTab(view, "Browser").click());
  assert.equal(view.querySelector<HTMLInputElement>('input[aria-label="Address"]')?.value, "");
  assert.match(view.querySelector(".browser-viewport-host")?.textContent ?? "", /Enter an address/);
  await act(async () => findButton(view, "Hide right sidebar").click());

  await act(async () => findButton(view.querySelector(".topbar")!, "Board").click());
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");

  const boardSelect = view.querySelector<HTMLSelectElement>('select[aria-label="Board draft team"]')!;
  await act(async () => setFieldValue(boardSelect, "team:empty"));
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  const chatSelect = view.querySelector<HTMLSelectElement>(".draft-controls select")!;
  await act(async () => setFieldValue(chatSelect, "team:launch"));
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");

  await act(async () => {
    scenario.start();
    const rd1 = createRolePane("pane:rd1", "rd1", "role:rd", {
      state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve?", actions: ["openTerminal"] } },
    });
    scenario.arrange([rd1], { kind: "leaf", paneId: "pane:rd1" });
    scenario.updateWorktree({
      deliveryBranches: [{ branch: "feat/real", prUrl: "https://github.com/acme/app/pull/55", state: "open" }],
    });
  });

  await act(async () => findButton(view, "Show right sidebar").click());
  assert.ok(view.querySelector<HTMLInputElement>(".browser-url-text")?.value?.includes("pull/55"));

  await act(async () => rightTab(view, "Roles").click());
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane rd1");
  assert.equal(rightTab(view, "Roles").getAttribute("aria-selected"), "true");
  assert.ok(findButton(view, "Hide right sidebar"));

  await act(async () => {
    publish(control, {
      resource: "pane",
      value: createRolePane("pane:rd1", "rd1", "role:rd", { state: { kind: "closed" } }),
    });
    scenario.updateWorktree({ layout: undefined });
  });
  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "pane", id: "pane:rd1" } } });
  });
  assert.equal(view.querySelectorAll("section.right-split").length, 0);
  assert.equal(view.querySelectorAll(".right-sidebar").length, 0);
  assert.equal(findButton(view, "Show right sidebar").getAttribute("aria-expanded"), "false");
});

test("P5.3: CatchUpBar releases overlayCount and Escape handler when expanded list empties", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desk", 120_000);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    view.remove();
  }));
  let overlayCount = 0;
  let escapeCalls = 0;
  const guard = {
    acquire() {
      overlayCount += 1;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        overlayCount -= 1;
      };
    },
  };
  const emptySummary: CatchUpSummary = { waiting: [], readyToArchive: [], offline: [] };
  const oneItemSummary: CatchUpSummary = {
    ...emptySummary,
    waiting: [{ id: "w1", label: "Task · rd1", detail: "Needs input", sessionId: "session:demo" }],
  };
  const snapshot = client.store.getState().snapshot;
  const renderBar = (summary: CatchUpSummary) => root.render(
    <OverlayGuardContext.Provider value={guard}>
      <CatchUpBar
        client={client}
        snapshot={snapshot}
        summary={summary}
        mode="expanded"
        reviewed={new Set()}
        onModeChange={() => { escapeCalls += 1; }}
        onSelect={() => {}}
      />
    </OverlayGuardContext.Provider>,
  );

  await act(async () => renderBar(oneItemSummary));
  assert.equal(overlayCount, 1);

  await act(async () => renderBar(emptySummary));
  assert.equal(overlayCount, 0);
  assert.equal(view.querySelectorAll(".catch-up").length, 0);

  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.equal(escapeCalls, 0);
});
