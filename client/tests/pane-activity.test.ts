import assert from "node:assert/strict";
import test from "node:test";
import type { Activity, Pane, PaneState } from "../src/generated/contract";
import { aggregatePaneActivity } from "../src/pane-activity";
import { pane } from "./terminal-scenario";

test("Role activity uses blocked > working > done > idle regardless of instance order", () => {
  const activities: Activity[] = [
    { kind: "idle" }, { kind: "done" }, { kind: "working" },
    { kind: "blocked", reason: "question", message: "Confirm the change", actions: [] },
  ];
  const panes: Pane[] = [];
  assert.equal(aggregatePaneActivity(panes), "idle");
  for (const activity of activities) {
    panes.push({ ...pane(activity.kind, activity.kind, null), state: { kind: "known", activity } });
    assert.equal(aggregatePaneActivity(panes), activity.kind);
    assert.equal(aggregatePaneActivity([...panes].reverse()), activity.kind);
  }
});

test("Unknown, switching and closed Panes contribute idle to Role activity", () => {
  const states: PaneState[] = [
    { kind: "unknown", reason: "offline", lastLines: [], lastKnown: { kind: "blocked", reason: "question", message: "", actions: [] } },
    { kind: "switching", cause: "manual", from: "cli-profile:one", to: "cli-profile:two" },
    { kind: "closed" },
  ];
  const done: Pane = { ...pane("done", "done", null), state: { kind: "known", activity: { kind: "done" } } };
  for (const state of states) {
    const other = { ...pane(state.kind, state.kind, null), state };
    assert.equal(aggregatePaneActivity([other]), "idle", state.kind);
    assert.equal(aggregatePaneActivity([other, done]), "done", state.kind);
    assert.equal(aggregatePaneActivity([done, other]), "done", state.kind);
  }
});
