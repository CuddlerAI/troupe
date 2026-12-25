import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { PcbCircuit } from "../src/pcb-circuit";
import type { PcbRole } from "../src/pcb-layout";
import type { BoardEvent } from "../src/generated/contract";
import type { BoardRoleTarget } from "../src/task-board-view";

function mountCircuit(t: TestContext) {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  return { view, root };
}

function signal(kind: BoardEvent["kind"]): BoardEvent {
  return { sessionId: "s", recordedAt: "2026-07-19", rev: "1", kind, title: kind,
    from: "manager", to: "p0", inputs: [], outputs: [] };
}

test("the PCB resolves parallel packets to a crowded Role grid and opens the clicked chip", async t => {
  const { view, root } = mountCircuit(t);
  const roles: PcbRole[] = Array.from({ length: 13 }, (_, index) => ({
    roleId: index < 3 ? "lab" : "role-" + index, roleName: index < 3 ? "Research" : "Role " + index,
    paneId: "p" + index, state: index === 0 ? "blocked" : "working",
  }));
  const dispatch: BoardEvent = {
    sessionId: "s", rev: "14", recordedAt: "2026-07-19", kind: "dispatched",
    title: "Run evaluation", packet: "Eval", from: "m41", to: "p1", inputs: [], outputs: [],
  };
  const handoff: BoardEvent = { ...dispatch, rev: "15", kind: "handoffStarted", title: "Switch CLI", packet: "CLI", from: "p0", to: "p0" };
  const opened: BoardRoleTarget[] = [];
  let chats = 0;
  await act(() => root.render(<PcbCircuit roles={roles} signals={[dispatch, handoff]} managerId="m41" frozen
    onOpenChat={() => chats++} onOpenRole={target => opened.push(target)} />));
  const chip = view.querySelector('[data-chip-id="group:lab"]')!;
  assert.equal(chip.getAttribute("data-state"), "blocked");
  assert.equal(chip.getAttribute("data-animated"), "true");
  assert.equal(view.querySelector('[data-kind="manager"]')!.getAttribute("data-animated"), "false");
  assert.match(chip.textContent!, /2 active · 1 blocked/);
  assert.match(chip.textContent!, /CLI/);
  assert.equal(view.querySelector(".pcb-viewport")?.getAttribute("data-paused"), "true");
  assert.deepEqual([...view.querySelectorAll(".pcb-signal")].map(el => el.getAttribute("data-rev")), ["14", "15"]);
  await act(() => chip.querySelector("button")!.click());
  await act(() => view.querySelector<HTMLButtonElement>('button[aria-label="Open Manager conversation"]')!.click());
  assert.deepEqual(opened, [{ kind: "role-grid", roleId: "lab" }]);
  assert.equal(chats, 1);
});

test("settled PCB signals preserve their traces and chip bubbles without moving packets", async t => {
  const { view, root } = mountCircuit(t);
  const roles: PcbRole[] = [{ roleId: "rd", roleName: "Developer", paneId: "p0", state: "done" }];
  const settled: BoardEvent["kind"][] = ["reportAccepted", "reviewChangesRequested", "reviewApproved", "reviewAccepted", "itemClosed", "delivered", "archived", "abandoned", "reported",
    "handoffCompleted", "handoffFailed", "prUpdated", "unblocked", "itemCreated", "itemUpdated", "itemLinked", "worktreeStarted", "answerSent"];
  for (const kind of settled) {
    const event = { ...signal(kind), packet: "Result" };
    await act(() => root.render(<PcbCircuit roles={roles} signals={[event]} onOpenChat={() => {}} />));
    const trace = view.querySelector(".pcb-signal");
    assert.ok(trace, kind);
    assert.ok(trace.querySelector("path"), kind);
    assert.equal(trace.querySelectorAll(".pcb-packet").length, 0, kind + " must retain a static trace without a moving packet");
    assert.equal(trace.getAttribute("data-settled"), "true", kind);
    assert.equal(view.querySelector('[data-chip-id="pane:p0"] .pcb-bubble text')?.textContent, "Result", kind);
    assert.equal(view.querySelectorAll('[data-animated="true"]').length, 0, kind);
    if (kind === "reviewApproved" || kind === "itemClosed") assert.equal(trace.getAttribute("data-tone"), "green", kind);
  }
});

test("ongoing PCB signals animate the Manager even when all Roles are idle", async t => {
  const { view, root } = mountCircuit(t);
  const roles: PcbRole[] = [{ roleId: "rd", roleName: "Developer", paneId: "p0", state: "idle" }];
  const ongoing: BoardEvent["kind"][] = ["dispatchPending", "dispatched", "handoffStarted", "reworkRequested", "blocked",
    "dispatchUncertain", "answerUncertain"];
  for (const kind of ongoing) {
    await act(() => root.render(<PcbCircuit roles={roles} signals={[signal(kind)]} onOpenChat={() => {}} />));
    assert.equal(view.querySelectorAll('.pcb-signal[data-settled="false"] .pcb-packet').length, 1, kind);
    const animated = [...view.querySelectorAll('[data-animated="true"]')].map(chip => chip.getAttribute("data-chip-id"));
    assert.deepEqual(animated, ["manager"], kind);
  }
});

test("only working, switching or blocked Roles and their Manager animate without a new signal", async t => {
  const { view, root } = mountCircuit(t);
  const states: PcbRole["state"][] = ["working", "switching", "blocked", "done", "idle", "standby", "offline", "closed", "unknown"];
  const roles = states.map(state => ({ roleId: state, roleName: state, paneId: state, state }));
  await act(() => root.render(<PcbCircuit roles={roles} signals={[]} onOpenChat={() => {}} />));
  const animated = [...view.querySelectorAll('[data-animated="true"]')].map(chip => chip.getAttribute("data-chip-id"));
  assert.deepEqual(animated, ["manager", "pane:working", "pane:switching", "pane:blocked"]);
  const viewport = view.querySelector(".pcb-viewport")!;
  assert.equal(viewport.getAttribute("data-paused"), "false");
  t.mock.getter(document, "hidden", () => true);
  await act(() => { document.dispatchEvent(new window.Event("visibilitychange")); });
  assert.equal(viewport.getAttribute("data-paused"), "true");
});

test("an ongoing Handoff on a closed Pane leaves the Manager and an idle Role cluster static", async t => {
  const { view, root } = mountCircuit(t);
  const roles: PcbRole[] = Array.from({ length: 13 }, (_, index) => ({
    roleId: "rd", roleName: "RD", paneId: "p" + index, state: "idle",
  }));
  const orphan = { ...signal("handoffStarted"), from: "closed", to: "closed" };
  await act(() => root.render(<PcbCircuit roles={roles} signals={[orphan]} onOpenChat={() => {}} />));
  assert.equal(view.querySelector('[data-chip-id="group:rd"]')?.getAttribute("data-animated"), "false");
  assert.equal(view.querySelector('[data-kind="manager"]')?.getAttribute("data-animated"), "false");
  assert.equal(view.querySelectorAll(".pcb-packet").length, 0);
});

test("PCB separates report receipt, review verdicts and legacy signals", async t => {
  const { view, root } = mountCircuit(t);
  const roles: PcbRole[] = [{ roleId: "role:reviewer", roleName: "Reviewer", paneId: "p0", state: "done" }];
  for (const [kind, label, tone] of [
    ["reportAccepted", "Report received", "cyan"], ["reviewChangesRequested", "Changes requested", "amber"],
    ["reviewApproved", "Review passed", "green"], ["reviewAccepted", "Accepted (legacy)", "neutral"],
  ] as const) {
    await act(() => root.render(<PcbCircuit roles={roles} signals={[signal(kind)]} onOpenChat={() => {}} />));
    assert.equal(view.querySelector(".pcb-signal")?.getAttribute("data-tone"), tone);
    assert.equal(view.querySelector('[data-chip-id="pane:p0"] .pcb-bubble text')?.textContent, label);
  }
});
