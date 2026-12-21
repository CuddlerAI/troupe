import { useEffect, useMemo, useState } from "react";
import { buildCatchUpSummary, withPaneSignIns, type CatchUpItem, type CatchUpSummary } from "./catch-up";
import type { CatchUpMode } from "./catch-up-bar";
import type { ControlClient } from "./control-client";
import type { Snapshot } from "./generated/contract";

interface CatchUpRound {
  summary: CatchUpSummary;
  mode: CatchUpMode;
  reviewed: ReadonlySet<string>;
}

function hasItems(summary: CatchUpSummary, snapshot: Snapshot) {
  const live = withPaneSignIns(summary, snapshot);
  return live.readyToArchive.length > 0 || live.offline.length > 0 || live.waiting.length > 0;
}

export function useCatchUp(client: ControlClient, snapshot: Snapshot) {
  const [round, setRound] = useState<CatchUpRound | null>(null);

  useEffect(() => {
    let disconnectedAt: number | undefined;

    type State = ReturnType<typeof client.store.getState>;
    function observe(state: State, previous?: State) {
      if (state.status !== "connected") {
        if (previous?.status === "connected") disconnectedAt = Date.now();
        return;
      }

      if (previous?.status === "connected" && previous.snapshot === state.snapshot) return;
      if (previous?.status === "connected" || (disconnectedAt !== undefined && Date.now() - disconnectedAt <= 30_000)) {
        setRound(current => current && hasItems(current.summary, state.snapshot) ? current : null);
        return;
      }
      const summary = buildCatchUpSummary(state.snapshot, state.controlMachineId);
      setRound(hasItems(summary, state.snapshot) ? { summary, mode: "collapsed", reviewed: new Set() } : null);
    }

    observe(client.store.getState());
    return client.store.subscribe(observe);
  }, [client]);

  function setMode(mode: CatchUpMode) {
    setRound(current => current && { ...current, mode });
  }

  function markReviewed(id: string) {
    setRound(current => current && { ...current, reviewed: new Set(current.reviewed).add(id) });
  }

  const baseline = round?.summary;
  const summary = useMemo(() => baseline && withPaneSignIns(baseline, snapshot), [baseline, snapshot]);
  const hasPending = round?.mode === "dismissed" && summary && Object.values(summary).some(
    (items: CatchUpItem[]) => items.some(item => !round.reviewed.has(item.id)),
  );
  return { round: round && summary ? { ...round, summary } : null, setMode, markReviewed, reopen: hasPending ? () => setMode("expanded") : undefined };
}
