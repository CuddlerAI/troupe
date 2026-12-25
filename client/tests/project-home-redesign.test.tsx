import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { BoardHistoryEntry, Manager, Project, ProjectBoardState, Team } from "../src/generated/contract";
import { ProjectHome } from "../src/project-home";
import type { Notify } from "../src/toast-stack";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click, fill } from "./dom";

interface MountOptions {
  withRepo?: boolean;
  history?: BoardHistoryEntry[];
  revision?: number;
  onEditProject?: () => void;
}

async function mountHome(t: TestContext, options: MountOptions = {}) {
  const control = new FakeControl();
  const projectId = "project:troupe";
  const repoPath = "/workspace/troupe";
  const project: Project = {
    id: projectId,
    directoryKind: "git",
    hostingAccess: "ready",
    config: {
      name: "Troupe",
      primaryMachineId: "machine:dev",
      repositories: options.withRepo === false ? [] : [{ machineId: "machine:dev", path: repoPath }],
      integrationBranch: "main",
    },
  };
  const team: Team = {
    id: "team:core",
    projectId,
    config: { name: "Core Team", roles: [] },
  };
  const manager: Manager = {
    id: "manager:lead",
    projectId,
    config: { name: "Lead", scope: "", handbook: "", cliOrder: ["profile:dev"], defaultTeamId: team.id },
  };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value: team } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value: manager } } });

  const initialHistory = options.history ?? [];
  let board: ProjectBoardState = {
    projectId,
    revision: options.revision ?? 5,
    undoDepth: initialHistory.length,
    history: initialHistory,
    integrationBranch: "main",
    managers: [manager],
    teams: [team],
    widgets: [
      { id: "builtin:module-heatmap", title: "Module heatmap", modes: ["heatmap", "table"] },
      { id: "builtin:ci-health", title: "CI health", modes: ["kpi"] },
    ],
    layout: [{ widgetId: "builtin:module-heatmap", x: 0, y: 0, w: 2, h: 1, mode: "heatmap" }],
    customWidgets: [],
    approvals: [],
    diagnostics: {},
    snapshots: {},
  };

  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("projectBoard.setLayout", ({ expectedRevision, layout }) => {
    const nextRev = expectedRevision + 1;
    const entry: BoardHistoryEntry = {
      revision: nextRev,
      kind: "layout",
      label: 'Changed "Module heatmap" view to table',
      createdAt: Date.now(),
    };
    board = { ...board, revision: nextRev, layout, undoDepth: (board.history?.length ?? 0) + 1, history: [entry, ...(board.history ?? [])] };
    return board;
  });
  control.handle("project.updateIntegrationBranch", ({ expectedRevision, integrationBranch }) => {
    const nextRev = expectedRevision + 1;
    const entry: BoardHistoryEntry = {
      revision: nextRev,
      kind: "branch",
      label: `Changed branch to ${integrationBranch}`,
      createdAt: Date.now(),
    };
    board = {
      ...board,
      revision: nextRev,
      integrationBranch,
      undoDepth: (board.history?.length ?? 0) + 1,
      history: [entry, ...(board.history ?? [])],
    };
    return board;
  });
  control.handle("projectBoard.undo", ({ expectedRevision, steps }) => {
    if (expectedRevision !== board.revision) {
      throw new FakeRpcError("Revision conflict", 1008, { currentRevision: board.revision });
    }
    const count = steps ?? 1;
    const current = board.history ?? [];
    const remaining = current.slice(count);
    const revertedBranch = current.slice(0, count).some(entry => entry.kind === "branch");
    const revertedLayout = current.slice(0, count).some(entry => entry.kind === "layout");
    board = {
      ...board,
      revision: expectedRevision + 1,
      undoDepth: remaining.length,
      history: remaining,
      integrationBranch: revertedBranch ? "main" : board.integrationBranch,
      layout: revertedLayout ? [{ widgetId: "builtin:module-heatmap", x: 0, y: 0, w: 2, h: 1, mode: "heatmap" }] : board.layout,
    };
    return board;
  });

  const notices: { message: string; level?: string; copyText?: string }[] = [];
  const onNotify: Notify = (message: string, level?: "info" | "success" | "error", copyText?: string) => {
    notices.push({ message, level, copyText });
  };
  const client = new ControlClient(control.open, "home-redesign");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); client.stop(); host.remove(); }));
  client.start();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(client.store.getState().status, "connected");
  const render = async (project: Project) => act(async () => root.render(
    <ProjectHome
      client={client}
      project={project}
      snapshot={client.store.getState().snapshot}
      roleDefaultModels={{}}
      sidebarToggle={null}
      notices={null}
      openSession={() => {}}
      onEditProject={options.onEditProject}
      onNotify={onNotify}
    />,
  ));
  await render(project);
  await act(async () => new Promise(resolve => setImmediate(resolve)));
  assert.ok(host.querySelector(".home-save-pill"));
  return {
    control,
    host,
    notices,
    async switchProject(projectId: string) {
      board = { ...board, projectId };
      const next = { ...project, id: projectId };
      await act(async () => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: next } } }));
      await render(next);
    },
    getBoard: () => board,
    setBoard(next: ProjectBoardState) {
      board = next;
    },
  };
}

function dispatchKey(target: EventTarget, key: string, init: KeyboardEventInit = {}) {
  return act(async () => {
    target.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
  });
}

test("ProjectHome replaces the undo banner with an auto-save status pill showing calm, saving, transient saved and inline undo states", async t => {
  const existingHistory: BoardHistoryEntry[] = [
    { revision: 5, kind: "layout", label: 'Resized "Module heatmap" to 2×1', createdAt: Date.now() - 120_000 },
  ];
  const { control, host, notices } = await mountHome(t, { revision: 5, history: existingHistory });

  assert.equal(host.querySelector(".home-undo"), null);
  const pill = host.querySelector(".home-save-pill")!;
  assert.equal(pill.classList.contains("just-saved"), false);
  assert.equal(pill.textContent, "All saved · rev 5");
  assert.equal(pill.querySelector(".home-save-pill-undo"), null);

  const release = control.hold("projectBoard.setLayout");
  const modeButton = host.querySelector<HTMLButtonElement>('button[aria-label="Show table"]')!;
  await click(modeButton);
  await control.until(() => host.querySelector(".home-save-pill")?.textContent === "Saving...");

  await act(async () => release());
  await control.until(() => host.querySelector(".home-save-pill.just-saved") !== null);
  assert.match(host.querySelector(".home-save-pill.just-saved")?.textContent ?? "", /Saved · Changed "Module heatmap" view to table/);
  const inlineUndo = host.querySelector<HTMLButtonElement>(".home-save-pill-undo")!;
  assert.equal(inlineUndo.disabled, false);

  await click(inlineUndo);
  await control.until(() => host.querySelector(".home-save-pill")?.textContent === "All saved · rev 7");
  assert.equal(control.requests.filter(req => req.method === "projectBoard.undo").length, 1);
  assert.deepEqual(control.requests.filter(req => req.method === "projectBoard.undo")[0].params.input, {
    projectId: "project:troupe",
    expectedRevision: 6,
  });
  assert.match(notices.at(-1)?.message ?? "", /Undid "Changed "Module heatmap" view to table"/);
});

test("ProjectHome status pill returns to calm All saved state after seven seconds", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { host } = await mountHome(t, { revision: 5, history: [] });
  await click(host.querySelector<HTMLButtonElement>('button[aria-label="Show table"]')!);
  await act(async () => new Promise(resolve => setImmediate(resolve)));
  assert.ok(host.querySelector(".home-save-pill.just-saved"));
  await act(async () => { t.mock.timers.tick(6999); });
  assert.ok(host.querySelector(".home-save-pill.just-saved"));
  await act(async () => { t.mock.timers.tick(1); });
  assert.equal(host.querySelector(".home-save-pill.just-saved"), null);
  assert.equal(host.querySelector(".home-save-pill")?.textContent, "All saved · rev 6");
});

test("ProjectHome copies the repository path with feedback and degrades cleanly without a repository", async t => {
  let copied = "";
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => { copied = text; } },
  });
  t.after(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard }));

  const first = await mountHome(t, { withRepo: true });
  const copyButton = first.host.querySelector<HTMLButtonElement>(".home-path-btn")!;
  assert.equal(copyButton.textContent, "/workspace/troupe");
  await click(copyButton);
  assert.equal(copied, "/workspace/troupe");
  assert.deepEqual(first.notices.at(-1), { message: "Copied path: /workspace/troupe", level: "success", copyText: undefined });

  const second = await mountHome(t, { withRepo: false });
  assert.equal(second.host.querySelector(".home-path-btn"), null);
  assert.match(second.host.querySelector(".home-path-empty")?.textContent ?? "", /No repository on primary machine/);
});

const branchList = {
  hasOrigin: true, defaultBaseRef: "main", syncedAt: Date.now(),
  branches: [
    { name: "main", location: "both" as const, headSha: "abcdef1", committedAt: Date.now() },
    { name: "release/v2", location: "origin" as const, headSha: "123ffff", committedAt: Date.now() },
    { name: "topic", location: "local" as const, headSha: "deaf123", committedAt: Date.now() },
  ],
};

test("ProjectHome filters Git branches, previews origin and saves the bare name on Enter", async t => {
  const { control, host, getBoard } = await mountHome(t);
  control.handle("project.listBranches", () => branchList);
  await click(button(host, "Edit integration branch"));
  const input = host.querySelector<HTMLInputElement>('[aria-label="Search branches"]');
  assert.ok(input, "Opening the branch chip must show the branch search");
  assert.match(host.textContent!, /local \+ origin/);
  await dispatchKey(input, "ArrowDown");
  assert.match(host.textContent!, /New Worktrees start from origin\/release\/v2 automatically/);
  await dispatchKey(input, "ArrowUp");
  await fill(input, "bad..ref");
  assert.match(host.textContent!, /valid Git branch/);
  await dispatchKey(input, "Enter");
  assert.equal(getBoard().revision, 5);
  await fill(input, "origin/release/v2");
  assert.equal(host.querySelectorAll('[role="option"]').length, 1);
  await dispatchKey(input, "Enter");
  assert.equal(getBoard().integrationBranch, "release/v2");
  assert.equal(getBoard().history?.[0].kind, "branch");
});

for (const query of ["integration/", "origin/", "-mvp", "v1.", "HEAD"]) {
  test(`ProjectHome accepts branch filter ${query} and selects the highlighted match on Enter`, async t => {
    const { control, host, getBoard } = await mountHome(t);
    const name = "integration/v1.0-mvp-HEAD";
    control.handle("project.listBranches", () => ({
      ...branchList, branches: [{ ...branchList.branches[2], name: "main" }, { ...branchList.branches[1], name }],
    }));
    await click(button(host, "Edit integration branch"));
    const input = host.querySelector<HTMLInputElement>('[aria-label="Search branches"]')!;
    await fill(input, query);
    assert.equal(host.querySelector(".branch-choice.active .branch-name")?.textContent, name);
    assert.equal(input.getAttribute("aria-invalid"), "false");
    assert.equal(host.querySelectorAll(".home-branch-popover .field-error").length, 0);
    await dispatchKey(input, "Enter");
    assert.equal(getBoard().integrationBranch, name);
  });
}

test("ProjectHome preserves a missing branch warning when an in-flight reload is dismissed", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => ({ ...branchList, branches: branchList.branches.slice(1) }));
  await click(button(host, "Edit integration branch"));
  await click(button(host, "Close branch editor"));
  assert.ok(host.querySelector(".home-branch-tag.problem"));
  control.handle("project.listBranches", () => branchList);
  const release = control.holdOnce("project.listBranches");
  await click(button(host, "Edit integration branch"));
  await dispatchKey(document, "Escape");
  await act(async () => release());
  assert.equal(host.querySelectorAll(".home-branch-popover").length, 0);
  assert.ok(host.querySelector(".home-branch-tag.problem"));
});

test("ProjectHome labels repositories that have never fetched", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => ({ ...branchList, syncedAt: undefined }));
  await click(button(host, "Edit integration branch"));
  assert.match(host.querySelector(".branch-controls")!.textContent!, /Not fetched yet/);
  control.handle("project.listBranches", () => branchList);
  await click(button(host, "Fetch"));
  assert.match(host.querySelector(".branch-controls")!.textContent!, /Last sync/);
});

test("ProjectHome ignores simultaneous branch form submissions", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => branchList);
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: true }));
  await click(button(host, "Edit integration branch"));
  await fill(host.querySelector('[aria-label="Search branches"]')!, "release/new");
  await click(button(host, 'Create branch "release/new"…'));
  const form = host.querySelector(".home-branch-popover form")!;
  const release = control.holdOnce("project.createBranch");
  await act(async () => {
    for (let i = 0; i < 2; i++) form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await act(async () => release());
  assert.equal(control.requests.filter(request => request.method === "project.createBranch").length, 1);
});

test("ProjectHome opens Branch in an anchored popover, closes on Escape and outside click, and restores focus", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  const branchBtn = host.querySelector<HTMLButtonElement>('button[aria-label="Edit integration branch"]')!;
  assert.equal(branchBtn.getAttribute("aria-haspopup"), "dialog");
  assert.equal(branchBtn.getAttribute("aria-expanded"), "false");

  await click(branchBtn);
  assert.equal(branchBtn.getAttribute("aria-expanded"), "true");
  const popover = host.querySelector<HTMLElement>('.home-branch-popover[role="dialog"]')!;
  assert.ok(popover);
  assert.equal(popover.closest(".home-content"), null);

  await dispatchKey(document, "Escape");
  assert.equal(host.querySelector(".home-branch-popover"), null);
  assert.equal(document.activeElement, branchBtn);

  await click(branchBtn);
  assert.ok(host.querySelector(".home-branch-popover"));
  await act(async () => {
    host.querySelector(".home-content")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
  });
  assert.equal(host.querySelector(".home-branch-popover"), null);

  await click(branchBtn);
  const input = host.querySelector<HTMLInputElement>(".home-branch-popover input")!;
  await fill(input, "release/v2");
  await click(host.querySelector<HTMLButtonElement>('.home-branch-popover button[type="submit"]')!);
  await control.until(() => host.querySelector(".home-branch-popover") === null);
  assert.equal(document.activeElement, branchBtn);
  assert.match(branchBtn.textContent ?? "", /release\/v2/);
  assert.match(host.querySelector(".home-save-pill.just-saved")?.textContent ?? "", /Saved · Changed branch to release\/v2/);
});

test("ProjectHome Revision History shows typed badges, timestamps, multi-step undo and confirms Branch/Team reverts without side effects on cancel", async t => {
  const now = Date.now();
  const entries: BoardHistoryEntry[] = [
    { revision: 8, kind: "layout", label: 'Moved "Module heatmap"', createdAt: now - 30_000 },
    { revision: 7, kind: "branch", label: "Changed branch to release/v2", createdAt: now - 5 * 60_000 },
    { revision: 6, kind: "team", label: 'Updated Team "Core Team"' },
  ];
  const { control, host, notices } = await mountHome(t, { revision: 8, history: entries });

  const historyBtn = host.querySelector<HTMLButtonElement>(".home-history-btn")!;
  await click(historyBtn);
  const popover = host.querySelector<HTMLElement>('.home-history-popover[role="dialog"]')!;
  assert.ok(popover);
  assert.match(popover.textContent ?? "", /Revision history · rev 8/);
  assert.match(popover.textContent ?? "", /All changes auto-save\. Undo reverts the selected step and newer changes\./);

  const items = [...popover.querySelectorAll(".home-history-item")];
  assert.equal(items.length, 3);
  assert.equal(items[0].querySelector(".badge")?.textContent, "Layout");
  assert.equal(items[0].querySelector(".home-history-warn"), null);
  assert.match(items[0].querySelector(".home-history-meta")?.textContent ?? "", /rev 8 · Just now/);
  assert.equal(items[0].querySelector(".home-history-undo")?.textContent, "Undo");

  assert.equal(items[1].querySelector(".badge-cyan")?.textContent, "Branch");
  assert.match(items[1].querySelector(".home-history-meta")?.textContent ?? "", /rev 7 · 5m ago/);
  assert.match(items[1].querySelector(".home-history-warn")?.textContent ?? "", /integration branch/);
  assert.equal(items[1].querySelector(".home-history-undo")?.textContent, "Undo 2 steps");

  assert.equal(items[2].querySelector(".badge-violet")?.textContent, "Team");
  assert.equal(items[2].querySelector(".home-history-meta")?.textContent?.trim(), "rev 6");
  assert.match(items[2].querySelector(".home-history-warn")?.textContent ?? "", /integration branch and Team/);
  assert.equal(items[2].querySelector(".home-history-undo")?.textContent, "Undo 3 steps");

  await click(items[2].querySelector<HTMLButtonElement>(".home-history-undo")!);
  const confirmModal = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  assert.ok(confirmModal);
  assert.match(confirmModal.textContent ?? "", /integration branch and Team/);

  const cancelBtn = [...confirmModal.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Cancel")!;
  await click(cancelBtn);
  assert.equal(document.body.querySelector("dialog.confirm-dialog[open]"), null);
  assert.equal(control.requests.filter(req => req.method === "projectBoard.undo").length, 0);

  await click(items[0].querySelector<HTMLButtonElement>(".home-history-undo")!);
  assert.equal(document.body.querySelector("dialog.confirm-dialog[open]"), null);
  await control.until(() => control.requests.filter(req => req.method === "projectBoard.undo").length === 1);
  assert.deepEqual(control.requests.filter(req => req.method === "projectBoard.undo")[0].params.input, {
    projectId: "project:troupe",
    expectedRevision: 8,
  });
  assert.match(notices.at(-1)?.message ?? "", /Undid "Moved "Module heatmap""/);

  await click(historyBtn);
  const refreshedItems = [...host.querySelectorAll(".home-history-popover .home-history-item")];
  assert.equal(refreshedItems.length, 2);
  await click(refreshedItems[1].querySelector<HTMLButtonElement>(".home-history-undo")!);
  const confirmTwo = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  const confirmAction = [...confirmTwo.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Undo 2 steps")!;
  await click(confirmAction);
  await control.until(() => control.requests.filter(req => req.method === "projectBoard.undo").length === 2);
  assert.deepEqual(control.requests.filter(req => req.method === "projectBoard.undo")[1].params.input, {
    projectId: "project:troupe",
    expectedRevision: 9,
    steps: 2,
  });

  await click(historyBtn);
  assert.match(host.querySelector(".home-history-popover")?.textContent ?? "", /No recent changes to undo\./);
  await dispatchKey(document, "Escape");
  assert.equal(host.querySelector(".home-history-popover"), null);
  assert.equal(document.activeElement, historyBtn);
});

test("ProjectHome split Add widget button opens WidgetLibrary, More widget actions and optional Project settings", async t => {
  let settingsOpened = 0;
  const withSettings = await mountHome(t, { onEditProject: () => { settingsOpened += 1; } });

  await click(withSettings.host.querySelector<HTMLButtonElement>(".home-add-widget")!);
  assert.ok(withSettings.host.querySelector('dialog[aria-label="Widget library"]'));
  await click(withSettings.host.querySelector<HTMLButtonElement>('button[aria-label="Close widget library"]')!);

  const caret = withSettings.host.querySelector<HTMLButtonElement>('button[aria-label="More widget actions"]')!;
  await click(caret);
  const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
  assert.deepEqual(items.map(item => item.textContent), ["Browse widget library", "New Widget Task", "Project settings"]);
  await click(items[2]);
  assert.equal(settingsOpened, 1);

  const withoutSettings = await mountHome(t);
  await click(withoutSettings.host.querySelector<HTMLButtonElement>('button[aria-label="More widget actions"]')!);
  const noSettingsItems = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
  assert.deepEqual(noSettingsItems.map(item => item.textContent), ["Browse widget library", "New Widget Task"]);
  await click(noSettingsItems[0]);
  assert.ok(withoutSettings.host.querySelector('dialog[aria-label="Widget library"]'));
});

test("ProjectHome Cmd/Ctrl+Z undoes only without active inputs or overlays and confirms Branch or Team steps", async t => {
  const entries: BoardHistoryEntry[] = [
    { revision: 7, kind: "layout", label: 'Moved "Module heatmap"' },
    { revision: 6, kind: "branch", label: "Changed branch to release/v2" },
  ];
  const { control, host } = await mountHome(t, { revision: 7, history: entries });
  const undoCalls = () => control.requests.filter(req => req.method === "projectBoard.undo");

  await click(host.querySelector<HTMLButtonElement>(".home-history-btn")!);
  await dispatchKey(document, "z", { metaKey: true });
  assert.equal(undoCalls().length, 0);
  await dispatchKey(document, "Escape");

  const input = document.createElement("input");
  host.appendChild(input);
  input.focus();
  await dispatchKey(input, "z", { ctrlKey: true });
  assert.equal(undoCalls().length, 0);
  input.remove();

  await dispatchKey(document, "z", { metaKey: true });
  await control.until(() => undoCalls().length === 1);

  await dispatchKey(document, "z", { ctrlKey: true });
  const confirmModal = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  assert.ok(confirmModal);
  assert.equal(undoCalls().length, 1);
  const cancelBtn = [...confirmModal.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Cancel")!;
  await click(cancelBtn);
  assert.equal(undoCalls().length, 1);

  await dispatchKey(document, "z", { ctrlKey: true });
  const confirmAgain = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  const confirmBtn = [...confirmAgain.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Undo")!;
  await click(confirmBtn);
  await control.until(() => undoCalls().length === 2);
});

test("ProjectHome sends the user-confirmed revision when concurrent updates arrive during undo confirmation", async t => {
  const initialEntries: BoardHistoryEntry[] = [
    { revision: 5, kind: "branch", label: "Changed branch to release" },
  ];
  const { control, host, notices, getBoard, setBoard } = await mountHome(t, { revision: 5, history: initialEntries });
  setBoard({ ...getBoard(), integrationBranch: "release" });

  await click(host.querySelector<HTMLButtonElement>(".home-history-btn")!);
  await click(host.querySelector<HTMLButtonElement>(".home-history-undo")!);
  const confirmModal = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  assert.ok(confirmModal);

  setBoard({
    ...getBoard(),
    revision: 6,
    undoDepth: 2,
    history: [
      { revision: 6, kind: "team", label: 'Updated Team "Core"' },
      { revision: 5, kind: "branch", label: "Changed branch to release" },
    ],
  });
  await act(async () => {
    control.emit({ kind: "projectBoardChanged", projectId: "project:troupe", revision: 6 });
  });
  await control.until(() => host.querySelector(".home-history-popover")?.textContent?.includes("Revision history · rev 6") ?? false);

  const confirmBtn = [...confirmModal.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Undo")!;
  await click(confirmBtn);
  await control.until(() => control.requests.filter(req => req.method === "projectBoard.undo").length === 1);
  const undoReq = control.requests.filter(req => req.method === "projectBoard.undo")[0];
  assert.equal(
    undoReq.params.input.expectedRevision,
    5,
    "projectBoard.undo must send the revision confirmed by the user so concurrent updates trigger 1008 revisionConflict",
  );
  await control.until(() => host.querySelector('.home-feedback[role="alert"]')?.textContent?.includes("revision 6") ?? false);
  assert.equal(getBoard().revision, 6);
  assert.equal(getBoard().history?.[0]?.label, 'Updated Team "Core"');
  assert.equal(notices.some(note => note.message.includes("Undid")), false);
});

test("ProjectHome History dual triggers toggle cleanly without reopening, guard detached anchors and restore focus after undo", async t => {
  const entries: BoardHistoryEntry[] = [
    { revision: 8, kind: "layout", label: 'Moved "Module heatmap"' },
    { revision: 7, kind: "branch", label: "Changed branch to release/v2" },
  ];
  const { control, host } = await mountHome(t, { revision: 8, history: entries });
  const historyBtn = host.querySelector<HTMLButtonElement>(".home-history-btn")!;
  const pillBtn = host.querySelector<HTMLButtonElement>(".home-save-pill-btn")!;
  t.mock.method(historyBtn, "getBoundingClientRect", () => new window.DOMRect(700, 12, 80, 26));
  t.mock.method(pillBtn, "getBoundingClientRect", () => new window.DOMRect(400, 12, 120, 26));

  async function pointerClick(button: HTMLButtonElement) {
    await act(async () => {
      button.dispatchEvent(new window.Event("pointerdown", { bubbles: true, cancelable: true }));
    });
    await act(async () => {
      button.focus();
      button.click();
    });
  }

  await pointerClick(pillBtn);
  assert.ok(host.querySelector(".home-history-popover"));
  assert.equal(pillBtn.getAttribute("aria-expanded"), "true");
  assert.equal(historyBtn.getAttribute("aria-expanded"), "true");

  await pointerClick(historyBtn);
  assert.equal(
    host.querySelectorAll(".home-history-popover").length,
    0,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );

  await pointerClick(historyBtn);
  assert.equal(host.querySelectorAll(".home-history-popover").length, 1);
  await pointerClick(pillBtn);
  assert.equal(
    host.querySelectorAll(".home-history-popover").length,
    0,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );

  await pointerClick(pillBtn);
  const popoverWhileSaving = host.querySelector<HTMLElement>(".home-history-popover")!;
  const release = control.hold("projectBoard.setLayout");
  let released = false;
  const finishSave = () => {
    if (released) return;
    released = true;
    release();
  };
  t.after(finishSave);
  await click(host.querySelector<HTMLButtonElement>('button[aria-label="Show table"]')!);
  await control.until(() => host.querySelector(".home-save-pill.is-saving") !== null);
  await act(async () => { window.dispatchEvent(new window.Event("resize")); });
  assert.ok(
    parseFloat(popoverWhileSaving.style.left) > 12,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );
  await dispatchKey(document, "Escape");
  assert.equal(host.querySelectorAll(".home-history-popover").length, 0);
  assert.equal(
    document.activeElement === historyBtn,
    true,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );
  await act(async () => finishSave());
  await control.until(() => host.querySelector(".home-save-pill.just-saved") !== null);

  await pointerClick(historyBtn);
  const layoutUndo = host.querySelectorAll<HTMLButtonElement>(".home-history-popover .home-history-undo")[0];
  await click(layoutUndo);
  await control.until(() => host.querySelector(".home-history-popover") === null);
  await act(async () => new Promise(resolve => setImmediate(resolve)));
  assert.equal(
    document.activeElement === historyBtn,
    true,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );

  await pointerClick(historyBtn);
  const branchUndo = host.querySelectorAll<HTMLButtonElement>(".home-history-popover .home-history-undo")[1];
  await click(branchUndo);
  const confirmModal = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  assert.ok(confirmModal);
  const confirmBtn = [...confirmModal.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Undo 2 steps")!;
  await click(confirmBtn);
  await control.until(() => document.body.querySelector("dialog.confirm-dialog[open]") === null);
  await act(async () => new Promise(resolve => setImmediate(resolve)));
  assert.equal(
    document.activeElement === historyBtn,
    true,
    "Closing Revision history via either trigger or undo must not reopen the popover or drop focus to document.body",
  );
});

test("ProjectHome Branch popover validates invalid branch names on blur and submit without sending RPC", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => { throw new FakeRpcError("Not Git", -32602, { kind: "repositoryUnavailable" }); });
  const branchBtn = host.querySelector<HTMLButtonElement>('button[aria-label="Edit integration branch"]')!;
  await click(branchBtn);

  const input = host.querySelector<HTMLInputElement>(".home-branch-popover input")!;
  const submit = host.querySelector<HTMLButtonElement>('.home-branch-popover button[type="submit"]')!;
  await fill(input, "bad branch");
  await act(async () => {
    input.focus();
    input.blur();
  });
  const blurError = host.querySelector(".home-branch-popover .field-error");
  assert.ok(blurError && blurError.textContent && blurError.textContent.trim().length > 0);

  await click(submit);
  assert.ok(host.querySelector(".home-branch-popover"));
  assert.ok(host.querySelector(".home-branch-popover .field-error"));
  assert.equal(control.requests.filter(req => req.method === "project.updateIntegrationBranch").length, 0);

  await fill(input, "   ");
  await click(submit);
  assert.ok(host.querySelector(".home-branch-popover .field-error"));
  assert.equal(control.requests.filter(req => req.method === "project.updateIntegrationBranch").length, 0);
});

test("ProjectHome blocks Cmd/Ctrl+Z during active widget drag gestures and non-native overlays", async t => {
  const entries: BoardHistoryEntry[] = [
    { revision: 7, kind: "layout", label: 'Moved "Module heatmap"' },
  ];
  const { control } = await mountHome(t, { revision: 7, history: entries });
  const undoCalls = () => control.requests.filter(req => req.method === "projectBoard.undo");

  const blockers = [
    () => { const el = document.createElement("div"); el.className = "widget-target"; return el; },
    () => { const el = document.createElement("div"); el.setAttribute("role", "dialog"); return el; },
    () => { const el = document.createElement("div"); el.setAttribute("role", "menu"); return el; },
    () => { const el = document.createElement("div"); el.setAttribute("role", "listbox"); return el; },
    () => { const el = document.createElement("div"); el.className = "combo-popover"; return el; },
  ];

  for (const makeBlocker of blockers) {
    const el = makeBlocker();
    document.body.appendChild(el);
    await dispatchKey(document, "z", { metaKey: true });
    await dispatchKey(document, "z", { ctrlKey: true });
    el.remove();
    assert.equal(undoCalls().length, 0);
  }

  const hiddenDialog = document.createElement("div");
  hiddenDialog.setAttribute("role", "dialog");
  hiddenDialog.hidden = true;
  document.body.appendChild(hiddenDialog);
  await dispatchKey(document, "z", { metaKey: true });
  hiddenDialog.remove();
  await control.until(() => undoCalls().length === 1);
});

test("ProjectHome creates from an origin base and retries a rejected push without saving early or recreating", async t => {
  const { control, host, getBoard } = await mountHome(t);
  control.handle("project.listBranches", () => branchList);
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: false, pushError: "Origin rejected the push." }));
  control.handle("project.pushBranch", () => ({ createdLocally: false, pushed: true }));
  await click(button(host, "Edit integration branch"));
  await fill(host.querySelector('[aria-label="Search branches"]')!, "integration/v3");
  await click(button(host, 'Create branch "integration/v3"…'));
  assert.equal(host.querySelector<HTMLInputElement>('[type="checkbox"]')?.checked, true);
  assert.equal(button(host, "Base branch").getAttribute("aria-haspopup"), "dialog");
  await click(button(host, "Base branch"));
  const search = host.querySelector<HTMLInputElement>('[aria-label="Search base branches"]')!;
  await fill(search, "origin/main");
  await dispatchKey(search, "Enter");
  await click(button(host, "Create & switch"));
  const creates = () => control.requests.filter(req => req.method === "project.createBranch");
  assert.deepEqual(creates()[0].params.input, { projectId: "project:troupe", name: "integration/v3", baseRef: "origin/main", push: true });
  assert.match(host.textContent!, /Created locally. Push to origin failed./);
  assert.match(host.textContent!, /Origin rejected the push/);
  assert.equal(getBoard().revision, 5);
  await click(button(host, "Retry push"));
  assert.equal(creates().length, 1);
  assert.deepEqual(control.requests.find(req => req.method === "project.pushBranch")?.params.input,
    { projectId: "project:troupe", name: "integration/v3" });
  assert.equal(getBoard().integrationBranch, "integration/v3");
});

test("ProjectHome repairs a missing branch and only switches to the local copy on explicit selection", async t => {
  const { control, host, getBoard } = await mountHome(t);
  control.handle("project.listBranches", () => ({ ...branchList, branches: branchList.branches.slice(1), defaultBaseRef: "origin/release/v2" }));
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: false, pushError: "Denied." }));
  await click(button(host, "Edit integration branch"));
  assert.ok(host.querySelector(".home-branch-tag.problem"));
  assert.match(host.textContent!, /Missing: main/);
  await click(button(host, "Create main and switch"));
  assert.equal(button(host, "Base branch").textContent, "origin/release/v2");
  await fill(host.querySelector('[aria-label="Branch name"]')!, "fixed");
  await click(button(host, "Create & switch"));
  assert.equal(getBoard().revision, 5);
  await click(button(host, "Use local branch anyway"));
  assert.equal(getBoard().integrationBranch, "fixed");
  assert.equal(control.requests.some(req => req.method === "project.pushBranch"), false);
});

test("ProjectHome ignores a late Fetch and a late branch creation after closing and reopening", async t => {
  const { control, host, getBoard } = await mountHome(t);
  control.handle("project.listBranches", ({ fetch }) => fetch ? { ...branchList, branches: [] } : branchList);
  const open = () => click(button(host, "Edit integration branch"));
  await open();
  const release = control.holdOnce("project.listBranches");
  const fetch = button(host, "Fetch");
  await click(fetch);
  assert.equal(fetch.disabled, true);
  await click(fetch);
  assert.equal(control.requests.filter(req => req.method === "project.listBranches" && req.params.input.fetch).length, 1);
  await dispatchKey(document, "Escape");
  await open();
  await act(async () => release());
  assert.equal(host.querySelectorAll('[role="option"]').length, 3);
  assert.equal(button(host, "Fetch").disabled, false);
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: true }));
  const finish = control.holdOnce("project.createBranch");
  const input = host.querySelector('[aria-label="Search branches"]')!;
  await fill(input, "release/late");
  await dispatchKey(input, "Enter");
  await click(button(host, "Create & switch"));
  await click(button(host, "Close branch editor"));
  await open();
  await act(async () => finish());
  assert.equal(host.querySelector<HTMLInputElement>('[aria-label="Search branches"]')?.value, "");
  assert.equal(getBoard().revision, 5);
  assert.equal(control.requests.some(req => req.method === "project.updateIntegrationBranch"), false);
});

test("ProjectHome retries offline discovery and keeps business errors separate from manual entry", async t => {
  const { control, host } = await mountHome(t);
  control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  await click(button(host, "Edit integration branch"));
  assert.match(host.textContent!, /Primary machine is offline/);
  await fill(host.querySelector(".home-branch-editor input")!, "draft/offline");
  await click(button(host, "Retry"));
  assert.equal(host.querySelector<HTMLInputElement>(".home-branch-editor input")?.value, "draft/offline");
  control.handle("project.listBranches", () => { throw new FakeRpcError("Machine is not registered.", -32602); });
  await click(button(host, "Retry"));
  assert.match(host.textContent!, /Machine is not registered/);
  assert.equal(host.querySelectorAll(".home-branch-editor").length, 0);
  control.handle("project.listBranches", () => branchList);
  await click(button(host, "Retry"));
  assert.equal(host.querySelectorAll('[role="option"]').length, 3);
  control.handle("project.listBranches", () => { throw new FakeRpcError("Could not fetch origin.", -32602); });
  await click(button(host, "Fetch"));
  assert.match(host.textContent!, /Could not fetch origin/);
  assert.equal(host.querySelectorAll('[role="option"]').length, 3);
  assert.equal(host.querySelectorAll(".home-branch-editor").length, 0);
  control.handle("project.listBranches", () => branchList);
  await click(button(host, "Retry"));
  assert.equal(control.requests.filter(req => req.method === "project.listBranches").at(-1)?.params.input.fetch, true);
  assert.doesNotMatch(host.textContent!, /Could not fetch origin/);
});

test("ProjectHome discards a pending branch creation when switching Projects", async t => {
  const { control, host, switchProject } = await mountHome(t);
  control.handle("project.listBranches", () => branchList);
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: true }));
  const finish = control.holdOnce("project.createBranch");
  await click(button(host, "Edit integration branch"));
  const search = host.querySelector('[aria-label="Search branches"]')!;
  await fill(search, "new/old-project");
  await dispatchKey(search, "Enter");
  await click(button(host, "Create & switch"));
  await switchProject("project:other");
  assert.equal(host.querySelectorAll(".home-branch-popover").length, 0);
  await click(button(host, "Edit integration branch"));
  await act(async () => finish());
  assert.equal(host.querySelector<HTMLInputElement>('[aria-label="Search branches"]')?.value, "");
  assert.equal(control.requests.some(req => req.method === "project.updateIntegrationBranch"), false);
  assert.equal(control.requests.filter(req => req.method === "project.listBranches").at(-1)?.params.input.projectId, "project:other");
});
