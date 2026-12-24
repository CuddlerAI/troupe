import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { TaskBoardView, type TaskBoardViewProps } from "../src/task-board-view";
import { sessionScenario } from "./session-scenario";

async function mountDraft(t: TestContext) {
  const scenario = sessionScenario();
  scenario.update({ phase: "draft" });
  const client = new ControlClient(scenario.control.open, "desk", 120_000);
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); client.stop(); }));
  const snapshot = client.store.getState().snapshot;
  const project = snapshot.projects[0];
  const props: TaskBoardViewProps = {
    client, snapshot: { ...snapshot, machines: [] }, session: snapshot.sessions[0],
    project: { ...project, config: { ...project.config, primaryMachineId: "machine:unregistered" }, hostingAccess: "loginRequired" },
    entries: [], canSendPrompt: true, onOpenChat() {}, onOpenArchive() {}, onOpenRole() {}, onOpenLink() {},
    onReloadBoard() {}, onLoadOlderEvents() {},
  };
  const render = (changes: Partial<TaskBoardViewProps> = {}) => act(() => root.render(<TaskBoardView {...props} {...changes} />));
  return { view, props, render };
}

test("Draft readiness distinguishes an unverified Machine from hosting access and a plain folder", async t => {
  const { view, props, render } = await mountDraft(t);
  await render();
  const readiness = view.querySelector('[aria-label="Pre-start readiness"]')!;
  assert.match(readiness.textContent!, /unknown/i);
  assert.match(readiness.textContent!, /sign.in/i);
  assert.doesNotMatch(readiness.textContent!, /\bReady\b/);
  await render({ project: { ...props.project!, directoryKind: "plain" } });
  assert.match(readiness.textContent!, /plain folder/i);
  assert.doesNotMatch(readiness.textContent!, /sign.in/i);
});

test("Draft readiness rejects legacy and foreign Teams even if the selected ID matches", async t => {
  const { view, props, render } = await mountDraft(t);
  for (const projectId of [null, "project:other"]) {
    const snapshot = { ...props.snapshot, teams: props.snapshot.teams.map(team => ({ ...team, projectId })) };
    await render({ snapshot, project: { ...props.project!, directoryKind: "plain" } });
    const readiness = view.querySelector('[aria-label="Pre-start readiness"]')!;
    assert.match(readiness.textContent!, /Team unavailable/);
    assert.doesNotMatch(readiness.textContent!, /Engineering team|Ready/);
  }
});

test("the Draft keyboard shortcut sends through Manager and retains a failed prompt for retry", async t => {
  const { view, render } = await mountDraft(t);
  const sent: string[] = [];
  await render({ onSendQuickPrompt: async message => {
    sent.push(message);
    if (sent.length === 1) throw Error("Manager unavailable");
  } });
  const input = view.querySelector<HTMLInputElement>('input[aria-label="Quick message to Manager"]')!;
  await act(() => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input, "  Start evaluation  ");
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  async function send() {
    await act(async () => { input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true })); });
  }
  await send();
  assert.deepEqual(sent, ["Start evaluation"]);
  assert.equal(view.querySelector('[role="alert"]')?.textContent, "Manager unavailable");
  assert.equal(input.value, "  Start evaluation  ");
  await send();
  assert.deepEqual(sent, ["Start evaluation", "Start evaluation"]);
  assert.equal(input.value, "");
});
