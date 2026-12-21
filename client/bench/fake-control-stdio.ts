import { appendFileSync, readFileSync } from "node:fs";
import type { Layout, Pane, Worktree } from "../src/generated/contract";
import { sessionScenario } from "../tests/session-scenario";

const [seedPath, logPath] = process.argv.slice(2);
const seed: { id: string; name: string; terminal: string }[] = JSON.parse(readFileSync(seedPath, "utf8"));
const scenario = sessionScenario();
const { control } = scenario;
let worktree: Worktree | undefined;
const emit = control.emit.bind(control);
control.emit = event => {
  if (event.kind === "domainChanged" && event.change.operation === "upsert" && event.change.entity.resource === "worktree")
    worktree = event.change.entity.value;
  emit(event);
};
scenario.start();

function layout(ids: string[]): Layout {
  if (ids.length === 1) return { kind: "leaf", paneId: ids[0] };
  const half = Math.floor(ids.length / 2);
  return { kind: "split", direction: ids.length > 2 ? "vertical" : "horizontal", ratio: 0.5, first: layout(ids.slice(0, half)), second: layout(ids.slice(half)) };
}

for (const { id, name, terminal } of seed) {
  const value: Pane = { id, name, shortId: id.slice(5), sessionId: worktree!.sessionId, worktreeId: worktree!.id, machineId: "machine:primary",
    terminal: { machineId: "machine:primary", hcTerminalId: terminal }, automaticModel: true, handoffHistory: [],
    state: { kind: "known", activity: { kind: "idle" } } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value } } });
}
const publish = (value: Worktree) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "worktree", value } } });
publish({ ...worktree!, activity: { kind: "idle" }, layout: layout(seed.map(pane => pane.id)) });
control.handle("worktree.update", ({ config }) => {
  appendFileSync(logPath, JSON.stringify({ method: "worktree.update", layout: config.layout }) + "\n");
  publish({ ...worktree!, layout: config.layout });
  return worktree!;
});

const pipe = control.open(bytes => process.stdout.write(bytes), () => process.exit(0));
process.stdin.on("data", (chunk: Buffer) => pipe.write(chunk));
process.stdin.on("end", () => process.exit(0));
