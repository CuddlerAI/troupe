import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { unsentMessages } from "../src/conversation-drafts";
import type { ProjectBoardState } from "../src/generated/contract";
import { FakeRpcError } from "./fake-control";
import { fill } from "./dom";
import { creationScenario } from "./board-creation";
import { sessionScenario, startingManager } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

async function stage(t: TestContext) {
  const scenario = sessionScenario(creationScenario());
  const { control, projectId, managerId } = scenario;
  const session = scenario.update({});
  const workspace = await openWorkspace(t, control);
  const { managers, teams } = workspace.client.store.getState().snapshot;
  const second = { ...managers[0], id: "manager:quality", config: { ...managers[0].config, name: "Quality" } };
  await act(async () => control.emit({ kind: "domainChanged", change: {
    operation: "upsert", entity: { resource: "manager", value: second },
  } }));
  const board: ProjectBoardState = { projectId, revision: 3, undoDepth: 0, integrationBranch: "main",
    managers: [managers[0], second], teams, customWidgets: [], widgets: [], approvals: [], layout: [], diagnostics: {}, snapshots: {} };
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  await act(async () => workspace.view.querySelector<HTMLElement>(".tree-project-row")!.click());
  return { ...workspace, control, projectId, managerId, second, session, board, scenario };
}

test("the integration branch editor validates on blur and submit and preserves server errors", async t => {
  const { view, control } = await stage(t);
  control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  await press(view, "Edit integration branch");
  const form = view.querySelector<HTMLFormElement>(".home-branch-editor")!;
  const input = form.querySelector("input")!;
  const submit = form.querySelector<HTMLButtonElement>('[type="submit"]')!;
  assert.ok(form.noValidate);
  assert.equal(input.getAttribute("aria-invalid"), null);
  const writes = () => control.requests.filter(request => request.method === "project.updateIntegrationBranch");
  await fill(input, "feat..broken");
  assert.equal(input.getAttribute("aria-invalid"), null);
  await act(async () => submit.focus());
  const errorId = input.getAttribute("aria-describedby")!;
  assert.match(document.getElementById(errorId)?.textContent ?? "", /valid Git branch/);
  assert.equal(input.getAttribute("aria-invalid"), "true");
  await fill(input, "release/next");
  assert.equal(input.getAttribute("aria-describedby"), null);
  assert.equal(document.getElementById(errorId), null);
  await fill(input, "  ");
  assert.equal(submit.disabled, false);
  await act(async () => submit.click());
  assert.equal(document.activeElement, input);
  assert.equal(input.getAttribute("aria-describedby"), errorId);
  assert.match(document.getElementById(errorId)?.textContent ?? "", /Enter an integration branch/);
  assert.equal(writes().length, 0);
  await fill(input, "feat/eng-112");
  control.handle("project.updateIntegrationBranch", () => { throw new FakeRpcError("Policy denied", 1001); });
  await act(async () => submit.click());
  assert.equal(writes().length, 1);
  assert.match(view.querySelector('.home-feedback[role="alert"]')?.textContent ?? "", /Project rules/);
  assert.equal(input.hasAttribute("aria-invalid"), false);
  await fill(input, "not a branch");
  await act(async () => submit.focus());
  assert.ok(document.activeElement === submit);
  await act(async () => submit.click());
  assert.ok(document.activeElement === input);
  assert.equal(view.querySelectorAll('.home-feedback[role="alert"]').length, 0);
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(writes().length, 1);
  await press(form, "Cancel");
  await press(view, "Edit integration branch");
  const reopened = view.querySelector<HTMLInputElement>(".home-branch-editor input")!;
  await fill(reopened, "bad ref");
  assert.equal(reopened.hasAttribute("aria-invalid"), false);
});

for (const fromLibrary of [false, true]) {
  test(`New Widget Task opens a prefilled draft from the ${fromLibrary ? "library for the selected" : "home for the first"} Manager`, async t => {
    const { client, control, managerId, second, view, session } = await stage(t);
    if (fromLibrary) {
      await press(view, "Edit roles");
      const selector = view.querySelector<HTMLSelectElement>("dialog.home-team-dialog select")!;
      await act(async () => {
        selector.value = second.id;
        selector.dispatchEvent(new window.Event("change", { bubbles: true }));
      });
      await press(view, "Close");
      await press(view, "Add widget");
    }
    control.handle("session.create", ({ name, managerId }) => ({ ...session, ...startingManager, id: "session:widget", name, managerId }));
    if (fromLibrary) {
      await press(view.querySelector("dialog")!, "+ New Widget Task");
    } else {
      await press(view, "More widget actions");
      const taskItem = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(el => el.textContent === "New Widget Task");
      assert.ok(taskItem);
      await act(async () => taskItem.click());
    }
    const created = client.store.getState().snapshot.sessions.find(item => item.id === "session:widget");
    assert.equal(created?.managerId, fromLibrary ? second.id : managerId, "Open the returned Widget task before events.push arrives.");
    assert.equal(button(view, "Toggle Widget task team").getAttribute("aria-expanded"), "false");
    assert.equal(view.querySelector(".manager-status")?.textContent, "Starting Manager...");
    assert.equal(created.phase, "draft");
    assert.equal(created.worktreeId, undefined);
    assert.equal(view.querySelector(".session-detail")?.getAttribute("data-quote-session"), created.id);
    assert.match(unsentMessages.getState()[created.id].text, /widget/i);
    assert.ok(!control.requests.some(request => request.method === "conversation.send"));
  });
}

test("closing the Widget library prevents late Widget task navigation", async t => {
  const { control, view, session } = await stage(t);
  const id = "session:closed-library";
  control.handle("session.create", ({ name, managerId }) => ({ ...session, ...startingManager, id, name, managerId }));
  const release = control.hold("session.create");
  await press(view, "Add widget");
  await press(view.querySelector("dialog")!, "+ New Widget Task");
  await press(view, "Close widget library");
  await act(async () => release());
  assert.ok(view.querySelector(".home-content"), "Keep the active view when the Widget library has already closed.");
  assert.equal(unsentMessages.getState()[id], undefined, "Do not populate a dismissed Widget task's draft.");
});

for (const approve of [true, false]) {
  test(`a decision from the ${approve ? "Session" : "Project"} clears both requesting Session cards and the home banner over events.push`, async t => {
    const { control, projectId, session, board, view: home } = await stage(t);
    const { view: chat } = await openWorkspace(t, control, undefined, session.id);
    const secondSession = { ...session, id: "session:second" };
    await act(async () => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: secondSession } } }));
    const { view: secondChat } = await openWorkspace(t, control, undefined, secondSession.id);
    const reads = control.requests.filter(request => request.method === "projectBoard.get");
    assert.deepEqual(reads.at(-1)?.params.input, { projectId, observeOnly: true });
    const card = (view: Element) => view.querySelector('.chat-inner [aria-label="Pending Approval"]');
    const bar = () => home.querySelector('.home-content [aria-label="Pending Approval"]');
    const preview = JSON.stringify({ command: "/opt/coverage", args: ["whole repository", "--all"], workingMode: "L2", envAllowlist: [] });
    const request = { widgetId: "custom:coverage", fingerprint: "a".repeat(64), status: "PendingApproval" as const,
      sessionId: session.id, commandPreview: preview };
    const other = { ...request, sessionId: "session:other", widgetId: "custom:other", commandPreview: "another command" };
    const shared = { ...request, relatedSessionIds: [secondSession.id] };
    const push = () => control.emit({ kind: "projectCollectorApprovalChanged", projectId, widgetId: request.widgetId });
    await act(async () => {
      board.approvals = [request, other];
      push();
    });
    assert.equal(card(chat)?.querySelector("code")?.textContent, preview);
    assert.equal(card(secondChat), null);
    await act(async () => {
      board.approvals = [shared, other];
      push();
    });
    assert.equal(card(secondChat)?.querySelector("code")?.textContent, preview);
    for (const view of [chat, secondChat]) assert.equal(card(view)?.querySelectorAll('[role="group"]').length, 1);
    assert.equal(bar()?.querySelectorAll('[role="group"]').length, 2);
    control.handle("projectBoard.decideApproval", input => {
      assert.deepEqual(input, { projectId, widgetId: request.widgetId, fingerprint: request.fingerprint, expectedRevision: 3, approve });
      board.approvals = [{ ...shared, status: approve ? "Approved" : "Rejected" }, other];
      push();
      return board;
    });
    await press(approve ? card(secondChat)! : bar()!, approve ? "Approve & Run" : "Decline");
    for (const view of [chat, secondChat]) assert.equal(card(view), null);
    assert.deepEqual([...bar()!.querySelectorAll("code")].map(code => code.textContent), ["another command"]);
  });
}

async function chooseTemplate(drawer: Element, content: string) {
  const picker = drawer.querySelector<HTMLInputElement>('input[type="file"]');
  assert.ok(picker, "Expected a widget template file picker");
  assert.equal(picker.accept, ".json,application/json");
  Object.defineProperty(picker, "files", { configurable: true, value: [new File([content], "board.json")] });
  await act(async () => picker.dispatchEvent(new window.Event("change", { bubbles: true })));
}

test("the widget library reports an invalid JSON template without changing the board", async t => {
  const { control, view } = await stage(t);
  await press(view, "Add widget");
  const drawer = view.querySelector("dialog")!;
  await chooseTemplate(drawer, "{");
  assert.match(drawer.querySelector('[role="alert"]')?.textContent ?? "", /valid.*JSON/i);
  assert.ok(!control.requests.some(request => request.method === "projectBoard.importTemplate"));
});

for (const [label, policy] of [["Skip", "skip"], ["Overwrite", "overwrite"], ["Import as Copy", "copy"]] as const) {
  test(`the widget library waits for ${label} and submits the reviewed revision`, async t => {
    const { control, projectId, board, view } = await stage(t);
    const existing = { id: "custom:coverage", title: "Coverage", modes: ["kpi" as const] };
    board.widgets.push(existing);
    await act(async () => control.emit({ kind: "projectBoardChanged", projectId, revision: board.revision }));
    await press(view, "Add widget");
    const drawer = view.querySelector("dialog")!;
    const template = { schemaVersion: 1, widgets: [{ ...existing, title: "New coverage" }] };
    await chooseTemplate(drawer, JSON.stringify(template));
    assert.ok(drawer.querySelector("fieldset")?.textContent?.includes(existing.id));
    const imports = () => control.requests.filter(request => request.method === "projectBoard.importTemplate");
    assert.equal(imports().length, 0);
    control.handle("projectBoard.get", () => ({ ...board, revision: 4 }));
    await act(async () => control.emit({ kind: "projectBoardChanged", projectId, revision: 4 }));
    control.handle("projectBoard.importTemplate", () => ({ ...board, revision: 5 }));
    await press(drawer, label);
    assert.deepEqual(imports().map(request => request.params.input), [
      { projectId, template, expectedRevision: 3, conflictPolicy: policy },
    ]);
  });
}

test("the widget library shows a revision conflict after reloading the board", async t => {
  const { control, board, view } = await stage(t);
  await press(view, "Add widget");
  const release = control.hold("projectBoard.get");
  control.handle("projectBoard.importTemplate", () => { throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 4 }); });
  control.handle("projectBoard.get", () => ({ ...board, revision: 4 }));
  await chooseTemplate(view.querySelector("dialog")!, JSON.stringify({ schemaVersion: 1, widgets: [] }));
  await act(async () => {
    release();
    await control.until(() => view.querySelector("dialog") !== null);
  });
  assert.match(view.querySelector('dialog [role="alert"]')?.textContent ?? "", /changed.*revision 4/i);
});
