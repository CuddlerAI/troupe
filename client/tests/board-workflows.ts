import type { BoardEvent, BoardItem, BoardReference } from "../src/generated/contract";

const recordedAt = "2026-12-08T10:00:00Z";
export const developmentPr = "https://github.com/example/app/pull/42";

function workflow(sessionId: string, rows: Array<Partial<BoardEvent> & Pick<BoardEvent, "kind" | "title">>): BoardEvent[] {
  return rows.map((row, i) => ({ sessionId, rev: String(i + 1), recordedAt, inputs: [], outputs: [], ...row }));
}

function ref(kind: BoardReference["kind"], label: string, value: string): BoardReference {
  return { kind, label, value, source: "pane:rd", available: true };
}

export function developmentWorkflow(sessionId = "session:demo", managerId = "manager:1") {
  const item: BoardItem = {
    sessionId, itemId: "ENG-42", title: "Fix the retry path", state: "planned", position: 1, version: 1,
    links: [], meta: { description: "Retry a failed upload." }, createdAt: recordedAt, updatedAt: recordedAt,
  };
  const assign = { itemId: item.itemId, dispatchId: "dispatch:build", from: managerId, to: "pane:rd" };
  const report = { ...assign, from: "pane:rd", to: managerId };
  const active: BoardItem = { ...item, state: "inProgress", version: 2 };
  const linked: BoardItem = { ...active, version: 3,
    links: [{ kind: "pr", provider: "github.com", externalId: "42", label: "PR #42", url: developmentPr }] };
  return workflow(sessionId, [
    { kind: "itemCreated", title: item.title, itemId: item.itemId, itemAfter: item },
    { ...assign, kind: "dispatched", title: "Implement retries", itemAfter: active },
    { ...report, kind: "reported", title: "Ready for review", outputs: [ref("artifactRef", "Implementation", "rd.md")] },
    { ...assign, kind: "reworkRequested", title: "Rework requested", detail: "Keep the original request ID" },
    { ...assign, kind: "dispatched", title: "Preserve request identity", dispatchId: "dispatch:fix", previousDispatchId: assign.dispatchId },
    { ...report, kind: "reported", title: "Retry preserves the ID", dispatchId: "dispatch:fix" },
    { ...assign, kind: "reviewAccepted", title: "Review accepted", dispatchId: "dispatch:fix" },
    { kind: "prUpdated", title: "PR merged", itemId: item.itemId, itemAfter: linked, packet: "rd/retry", detail: "merged",
      outputs: [ref("pr", "rd/retry", developmentPr)] },
    { kind: "itemClosed", title: "Retry fix complete", itemId: item.itemId, itemAfter: { ...linked, version: 4, state: "done" } },
  ]);
}

export function mlWorkflow(sessionId = "session:demo") {
  const train = { from: "manager:1", to: "pane:train", dispatchId: "dispatch:train" };
  const train2 = { ...train, dispatchId: "dispatch:train2", previousDispatchId: train.dispatchId };
  return workflow(sessionId, [
    { ...train, kind: "dispatched", title: "Train baseline" },
    { kind: "reported", title: "Baseline metrics", from: train.to, to: train.from, dispatchId: train.dispatchId,
      outputs: [ref("artifactRef", "Baseline evaluation", "runs/a/eval.json")] },
    { ...train, kind: "reworkRequested", title: "Repeat with calibration" },
    { ...train2, kind: "dispatched", title: "Calibrated experiment", inputs: [ref("textSummary", "Learning rate", "LR=1e-4")] },
    { ...train2, kind: "reported", title: "Evaluation complete", from: train.to, to: train.from,
      outputs: [ref("artifactRef", "Calibration evaluation", "runs/b/eval.json"), ref("textSummary", "Validation metric", "F1=0.92")] },
    { ...train2, kind: "reviewAccepted", title: "Metrics accepted" },
  ]);
}

export function researchWorkflow(sessionId = "session:demo") {
  const assignment = { from: "manager:1", to: "pane:expert1", dispatchId: "dispatch:docs" };
  const survey = { from: "manager:1", to: "pane:expert2", dispatchId: "dispatch:survey" };
  return workflow(sessionId, [
    { ...assignment, kind: "dispatched", title: "Read the primary sources" },
    { ...survey, kind: "dispatched", title: "Survey prior work" },
    { ...assignment, kind: "reported", title: "Source notes", from: assignment.to, to: assignment.from },
    { ...survey, kind: "reported", title: "Survey notes", from: survey.to, to: survey.from },
  ]);
}
