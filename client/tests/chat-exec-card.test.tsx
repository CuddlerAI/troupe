import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { ChatExecCard } from "../src/chat-exec-card";
import type { Activity, ArchiveProgress, BoardEventKind, Pane, Session } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

const working: Activity = { kind: "working" };
const blocked: Activity = { kind: "blocked", reason: "question", message: "Waiting", actions: [] };
const rd = { ...pane("pane:rd", "rd", null), role: { agent: "rd", roleId: "role:rd" } };

function checkCard(live: boolean, phase: Session["phase"], options: {
  activity?: Activity; panes?: Pane[]; latestKind?: BoardEventKind; archiveProgress?: ArchiveProgress;
} = {}) {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ phase });
  const worktree = scenario.updateWorktree({
    activity: options.activity ?? { kind: "done" }, archiveProgress: options.archiveProgress ?? { status: "notStarted" },
  });
  const summaryRecord = options.latestKind && { rev: "1", summary: {
    latestKind: options.latestKind, latestTitle: options.latestKind, doneCount: 0, totalCount: 1,
  } };
  const props = { session, worktree, summaryRecord, panes: options.panes, teamSummary: "", canWithdraw: false,
    onOpenBoard() {}, onWithdraw() {} };
  const view = document.createElement("div");
  view.innerHTML = renderToStaticMarkup(<ChatExecCard {...props} />);
  assert.equal(view.querySelectorAll(".chat-exec-card-main .composer-spinner").length, Number(live));
  assert.equal(view.querySelectorAll(".cec-pbar").length, 0);
  assert.equal(view.querySelector(".chat-exec-card-main")?.textContent?.trim(), "Worktree startedView board");
}

for (const phase of ["executing", "delivered"] as const) {
  test(`ChatExecCard stays still in a settled ${phase} Session, including a stale dispatch`, () => {
    checkCard(false, phase);
    checkCard(false, phase, { latestKind: "reported" });
    checkCard(false, phase, { latestKind: "dispatched", panes: [
      { ...rd, state: { kind: "closed" } }, { ...rd, role: null, state: { kind: "known", activity: working } },
    ] });
  });
  test(`ChatExecCard animates active Roles, Worktree activity and pending events in a ${phase} Session`, () => {
    const states: Pane["state"][] = [{ kind: "known", activity: working }, { kind: "known", activity: blocked },
      { kind: "switching", from: "a", to: "b", cause: "rateLimit" }];
    for (const state of states) checkCard(true, phase, { panes: [{ ...rd, state }], latestKind: "dispatched" });
    for (const activity of [working, blocked]) checkCard(true, phase, { activity, latestKind: "dispatched" });
    checkCard(true, phase, { panes: [{ ...rd, state: { kind: "known", activity: working } }] });
    checkCard(true, phase, { activity: working });
    for (const latestKind of ["dispatchPending", "handoffStarted", "reworkRequested", "blocked", "dispatchUncertain", "answerUncertain"] as const) {
      checkCard(true, phase, { latestKind });
    }
  });
}

test("ChatExecCard freezes active work in draft, abandoning, archived and archiving Sessions", () => {
  for (const phase of ["draft", "abandoning", "archived"] as const) checkCard(false, phase, { activity: working, latestKind: "blocked" });
  checkCard(false, "delivered", { activity: working, latestKind: "blocked", archiveProgress: { status: "running", step: "preflight" } });
});
