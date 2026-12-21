import type { ControlClient } from "./control-client";
import type { InputTarget } from "./generated/contract";

const KEYPRESS_INTERVAL = 2000;
const SEEN_DELAY = 500;

function targetOf(element: Element | null): InputTarget | undefined {
  const target = element?.closest<HTMLElement>("[data-pane-input], [data-manager-input]")?.dataset;
  if (target?.paneInput) return { kind: "pane", paneId: target.paneInput };
  if (target?.managerInput) return { kind: "manager", sessionId: target.managerInput };
}

export function observeClientActivity(client: ControlClient, notify: (message: string) => void) {
  let focusTimer: ReturnType<typeof setTimeout> | undefined;
  const lastKeypress = new Map<string, number>();
  const foreground = () => !document.hidden && document.hasFocus();
  const cancel = () => clearTimeout(focusTimer);
  const reportSeen = () => {
    cancel();
    const target = targetOf(document.activeElement);
    if (!foreground() || target?.kind !== "pane") return;
    focusTimer = setTimeout(() => {
      const current = targetOf(document.activeElement);
      if (foreground() && current?.kind === "pane" && current.paneId === target.paneId)
        void client.call("client.seen", { target, at: new Date().toISOString() }).catch(() => {});
    }, SEEN_DELAY);
  };
  const keypress = () => {
    const target = targetOf(document.activeElement);
    if (!target || client.store.getState().status !== "connected") return;
    if (document.activeElement?.closest("[data-shell-input]")) return;
    const id = target.kind === "pane" ? target.paneId : target.sessionId;
    const now = Date.now();
    for (const [key, timestamp] of lastKeypress) if (now - timestamp >= KEYPRESS_INTERVAL) lastKeypress.delete(key);
    if (lastKeypress.has(id)) return;
    lastKeypress.set(id, now);
    void client.call("client.keypress", { target, at: new Date(now).toISOString() }).catch(() => {});
  };
  const unsubscribe = client.store.subscribe((next, prev) => {
    const focused = foreground() ? targetOf(document.activeElement) : undefined;
    if (next.status === "connected" && next.status !== prev.status) reportSeen();
    for (const notice of next.notices.slice(prev.notices.length)) {
      if (focused?.kind === "pane" && notice.paneId === focused.paneId) {
        if (notice.reason.kind === "turnCompleted") reportSeen();
      } else if (!(focused?.kind === "manager" && !notice.paneId && notice.sessionId === focused.sessionId)) {
        notify(notice.message);
      }
    }
  });
  document.addEventListener("focusin", reportSeen);
  document.addEventListener("focusout", cancel);
  document.addEventListener("visibilitychange", reportSeen);
  document.addEventListener("keydown", keypress, true);
  window.addEventListener("focus", reportSeen);
  window.addEventListener("blur", cancel);
  return () => {
    cancel();
    unsubscribe();
    document.removeEventListener("focusin", reportSeen);
    document.removeEventListener("focusout", cancel);
    document.removeEventListener("visibilitychange", reportSeen);
    document.removeEventListener("keydown", keypress, true);
    window.removeEventListener("focus", reportSeen);
    window.removeEventListener("blur", cancel);
  };
}
