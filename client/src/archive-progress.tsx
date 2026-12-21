import type { Notify } from "./toast-stack";
import { useLayoutEffect, useRef, useState } from "react";
import { archiveSteps } from "./archive-steps";
import type { ControlClient } from "./control-client";
import { useEscapeHandler } from "./escape-stack";
import type { ArchiveHolder, ArchiveProgress, ArchiveStopHolder, Worktree } from "./generated/contract";
import { useMachineLabel } from "./machine-label";

interface Feedback {
  pending: "retry" | "stop" | null;
  attempt: number;
  checkedAt: string | null;
  error: string;
}

const initialFeedback: Feedback = { pending: null, attempt: 0, checkedAt: null, error: "" };

function sameArchiveProgress(next: ArchiveProgress, previous?: ArchiveProgress) {
  if (next === previous) return true;
  switch (next.status) {
    case "notStarted":
      return previous?.status === "notStarted";
    case "running":
      return previous?.status === "running" && next.step === previous.step;
    case "blocked": {
      if (previous?.status !== "blocked") return false;
      const holders = next.holders ?? [], before = previous.holders ?? [];
      return next.step === previous.step && next.reason === previous.reason
        && (next.waitingMachineId ?? null) === (previous.waitingMachineId ?? null)
        && holders.length === before.length && holders.every((holder, index) => {
          const other = before[index];
          return holder.machineId === other.machineId && holder.pid === other.pid && holder.cwd === other.cwd
            && (holder.command ?? null) === (other.command ?? null) && (holder.started ?? null) === (other.started ?? null);
        });
    }
    case "completed":
      return previous?.status === "completed" && next.pending.length === previous.pending.length
        && next.pending.every((item, index) => {
          const other = previous.pending[index];
          return item.machineId === other.machineId && item.description === other.description && (item.reason ?? null) === (other.reason ?? null);
        });
  }
}

export function ArchiveProgressView({ client, worktree, abandoning, onNotify }: {
  client: ControlClient;
  worktree: Worktree;
  abandoning: boolean;
  onNotify: Notify;
}) {
  const progress = worktree.archiveProgress;
  const [feedback, setFeedback] = useState(initialFeedback);
  const [confirmation, setConfirmation] = useState<ArchiveProgress | null>(null);
  const machineName = useMachineLabel(client, client.store.getState().snapshot.machines);
  const holders = progress.status === "blocked" && progress.step === "checkDirectories"
    ? (progress.holders ?? []).filter((holder): holder is ArchiveHolder & ArchiveStopHolder => !!holder.started?.trim())
    : [];
  const confirming = confirmation !== null && sameArchiveProgress(progress, confirmation);
  useEscapeHandler(confirming, () => setConfirmation(null));
  const cancel = useRef<(() => void) | null>(null);
  const reset = progress.status === "completed" || progress.status === "notStarted" ? progress.status : null;
  useLayoutEffect(() => {
    setFeedback(initialFeedback);
    setConfirmation(null);
    return () => cancel.current?.();
  }, [client, worktree.id]);
  useLayoutEffect(() => {
    if (!confirmation) return;
    if (!sameArchiveProgress(progress, confirmation)) {
      setConfirmation(null);
      return;
    }
    return client.store.subscribe(state => {
      const current = state.snapshot.worktrees.find(item => item.id === worktree.id);
      if (!current || !sameArchiveProgress(current.archiveProgress, confirmation)) setConfirmation(null);
    });
  }, [client, worktree.id, progress, confirmation]);
  useLayoutEffect(() => {
    if (reset) {
      cancel.current?.();
      setFeedback(initialFeedback);
    }
  }, [reset]);

  async function retry(stopHolders?: ArchiveStopHolder[]) {
    if (cancel.current) return;
    if (!stopHolders) setConfirmation(null);
    const pending = stopHolders ? "stop" : "retry";
    setFeedback(current => ({ ...current, pending, error: "" }));
    const startSeq = BigInt(client.store.getState().sequence ?? "0");
    let sawRunning = false;
    let latestProgress: ArchiveProgress | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;

    function settle(blocked = false, error = "") {
      if (cancel.current !== stop) return;
      stop();
      setConfirmation(null);
      if (blocked) {
        const checkedAt = new Date().toTimeString().slice(0, 8);
        setFeedback(current => ({ pending: null, attempt: current.attempt + 1, checkedAt, error: "" }));
        onNotify("Archive is still paused — see blocker above", "error");
      } else {
        setFeedback(current => ({ ...current, pending: null, error }));
      }
    }

    function observe(next: ArchiveProgress) {
      if (next.status === "running") sawRunning = true;
      else if (sawRunning || next.status === "completed") settle(next.status === "blocked");
    }

    const unsubscribe = client.store.subscribe((state, previous) => {
      const target = state.snapshot.worktrees.find(item => item.id === worktree.id);
      if (state.status !== "connected" || !target || state.snapshot.sessions.some(item => item.id === worktree.sessionId && item.phase === "archived")) {
        settle();
        return;
      }
      if (BigInt(state.sequence ?? "0") <= startSeq) return;
      const before = previous.snapshot.worktrees.find(item => item.id === worktree.id);
      if (sameArchiveProgress(target.archiveProgress, before?.archiveProgress)) return;
      latestProgress = target.archiveProgress;
      observe(latestProgress);
    });
    function stop() {
      unsubscribe();
      clearTimeout(timer);
      cancel.current = null;
    }
    cancel.current = stop;

    try {
      const input = stopHolders ? { id: worktree.id, stopHolders } : { id: worktree.id };
      const updated = await client.call(abandoning ? "worktree.abandon" : "worktree.archive", input);
      if (cancel.current !== stop) return;
      if (updated.archiveProgress.status === "running") {
        sawRunning = true;
        timer = setTimeout(() => settle(), 15_000);
        if (latestProgress) observe(latestProgress);
      } else {
        settle(updated.archiveProgress.status === "blocked");
      }
    } catch (error) {
      settle(false, error instanceof Error ? error.message : String(error));
    }
  }

  if (progress.status === "completed" || (progress.status === "notStarted" && !abandoning)) return null;
  const blocked = progress.status === "blocked";
  return <div className={blocked ? "archive-progress is-blocked" : "archive-progress"} aria-label="Archive">
    <div className="archive-progress-summary">
      <div className="archive-progress-copy">
        {progress.status === "notStarted" && <p>Abandoning task</p>}
        {progress.status === "running" && <p>Archiving · {archiveSteps[progress.step]}</p>}
        {blocked && <p role="status">Archive paused at "{archiveSteps[progress.step]}": {progress.reason}</p>}
        {blocked && feedback.checkedAt && <p key={feedback.attempt} className="archive-receipt">
          Still paused · Checked {feedback.checkedAt} (attempt {feedback.attempt})</p>}
        {feedback.error && <p role="alert">{feedback.error}</p>}
      </div>
      {blocked && <div className="archive-progress-actions">
        <button type="button" className="btn btn-primary btn-sm" disabled={!!feedback.pending} onClick={() => void retry()}>
          {feedback.pending === "retry" ? "Retrying..." : "Retry archive"}
        </button>
        {holders.length > 0 && <button type="button" className="btn btn-sm archive-stop" aria-expanded={confirming}
          disabled={!!feedback.pending} onClick={() => setConfirmation(confirming ? null : progress)}>
          {feedback.pending === "stop" && !confirming ? "Stopping..." : "Stop processes & retry"}
        </button>}
      </div>}
    </div>
    {confirming && <section className="archive-stop-confirm" aria-label="Confirm process stop">
      <p>Stop {holders.length} {holders.length === 1 ? "process" : "processes"} holding these folders and retry?</p>
      <ul aria-label="Processes holding folders" tabIndex={0}>
        {holders.map(holder => <li key={`${holder.machineId}/${holder.pid}`}>
          <strong>PID {holder.pid}</strong>{holder.command && <> · {holder.command}</>}
          <div>{machineName(holder.machineId)} · {holder.cwd}</div>
        </li>)}
      </ul>
      <div className="archive-progress-actions">
        <button type="button" className="btn btn-sm archive-stop" disabled={!!feedback.pending}
          onClick={() => void retry(holders.map(({ machineId, pid, started }) => ({ machineId, pid, started })))}>
          {feedback.pending === "stop" ? "Stopping..." : "Confirm stop & retry"}
        </button>
        <button type="button" className="btn btn-ghost btn-sm" disabled={!!feedback.pending} onClick={() => setConfirmation(null)}>Cancel</button>
      </div>
    </section>}
  </div>;
}
