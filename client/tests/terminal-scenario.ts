import type { ControlClient } from "../src/control-client";
import type { Layout, Pane, Worktree } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";

export function pane(id: string, name: string, terminal: string | null): Pane {
  return { id, name, shortId: id.slice(5), sessionId: "session:demo", worktreeId: "wt:demo", machineId: "machine:primary",
    terminal: terminal ? { machineId: "machine:primary", hcTerminalId: terminal } : null, automaticModel: true,
    handoffHistory: [], state: { kind: "unknown", reason: "startup", lastLines: [] } };
}

export function scenario() {
  const base = sessionScenario();
  base.start();
  const { control } = base;
  const publish = (value: Worktree) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "worktree", value } } });
  const layout: Layout = { kind: "split", direction: "horizontal", ratio: 0.5,
    first: { kind: "leaf", paneId: "pane:rd" }, second: { kind: "leaf", paneId: "pane:rd2" } };
  let worktree: Worktree | undefined;
  control.handle("worktree.update", ({ config }) => {
    worktree = { ...worktree!, layout: config.layout };
    publish(worktree);
    return worktree;
  });
  control.handle("worktree.withdraw", () => {
    worktree = { ...worktree!, archiveProgress: { status: "completed", pending: [] } };
    publish(worktree);
    return worktree;
  });
  for (const value of [pane("pane:rd", "rd", "primary/t3"), pane("pane:rd2", "rd2", null)])
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value } } });
  return { ...base, layout, begin(client: ControlClient) {
    worktree = { ...client.store.getState().snapshot.worktrees[0], layout };
    publish(worktree);
  } };
}
