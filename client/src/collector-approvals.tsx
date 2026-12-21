import { useImperativeHandle, useMemo, useRef, useSyncExternalStore, type Ref } from "react";
import type { ControlClient } from "./control-client";
import type { ProjectBoardState } from "./generated/contract";
import { ProjectBoardStore } from "./project-board-store";
import { useToastStack, type Notify } from "./toast-stack";

function ApprovalToasts({ ref }: { ref: Ref<Notify> }) {
  const { notify, toastStack } = useToastStack("collector-approval-toasts");
  useImperativeHandle(ref, () => notify, [notify]);
  return toastStack;
}

export function CollectorApprovals({ board, store, saving, hasError, sessionId }: {
  board: ProjectBoardState;
  store: ProjectBoardStore;
  saving: boolean;
  hasError: boolean;
  sessionId?: string;
}) {
  const notify = useRef<Notify>(null);
  async function decide(widgetId: string, fingerprint: string, approve: boolean) {
    if (await store.decideApproval(widgetId, fingerprint, approve, board.revision)) {
      notify.current?.(approve ? "Approved collector" : "Declined collector", "success");
    }
  }

  const pending = board.approvals.filter(approval => approval.status === "PendingApproval" &&
    (sessionId === undefined || approval.sessionId === sessionId || approval.relatedSessionIds?.includes(sessionId)));
  return <>
    {!hasError && <ApprovalToasts ref={notify} />}
    {pending.length > 0 && <section className="collector-approvals" aria-label="Pending Approval">
      <h2>Pending Approval</h2>
      {pending.map(({ widgetId, commandPreview, fingerprint }) => {
        const title = board.widgets.find(widget => widget.id === widgetId)?.title ?? widgetId;
        return <div role="group" aria-label={title} key={widgetId}>
          <strong>{title}</strong>
          <code dir="ltr">{commandPreview}</code>
          <button type="button" className="btn btn-xs btn-primary" disabled={saving}
            onClick={() => void decide(widgetId, fingerprint, true)}>Approve &amp; Run</button>
          <button type="button" className="btn btn-xs" disabled={saving}
            onClick={() => void decide(widgetId, fingerprint, false)}>Decline</button>
        </div>;
      })}
    </section>}
  </>;
}

export function SessionCollectorApprovals({ client, projectId, sessionId }: { client: ControlClient; projectId: string; sessionId: string }) {
  const store = useMemo(() => new ProjectBoardStore(client, projectId, true), [client, projectId]);
  const { board, saving, loading, error } = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  return <>
    {board && <CollectorApprovals board={board} store={store} saving={saving} hasError={Boolean(error)} sessionId={sessionId} />}
    {error && <div role="alert" className="inline-alert">{error}
      {!board && <button type="button" className="btn btn-xs" disabled={loading} onClick={() => void store.refresh()}>Retry</button>}
    </div>}
  </>;
}
