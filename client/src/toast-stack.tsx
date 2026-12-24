import { useCallback, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { getTopModalDialog, subscribeModalDialogs } from "./modal-dialog";

type Level = "info" | "success" | "error";

export interface ErrorToastActions {
  copyPath?: string;
  onRetry?: () => void;
  onSettings?: () => void;
}

export interface Notify {
  (message: string, level?: Level): void;
  (message: string, level: "error", copyText?: string, actions?: ErrorToastActions): void;
}

type Toast = { id: number; message: string } & (
  | { level: "info" | "success"; expiresAt: number }
  | ({ level: "error"; copyText?: string } & ErrorToastActions)
);

class ToastStore {
  private entries: Toast[] = [];
  private nextId = 0;
  private listeners = new Set<() => void>();
  private timer?: ReturnType<typeof setTimeout>;
  private detached = false;

  getSnapshot = () => this.entries;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    if (this.listeners.size === 1) {
      this.detached = false;
      this.scheduleExpiry();
    }
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0) {
        this.detached = true;
        clearTimeout(this.timer);
      }
    };
  };

  notify: Notify = (message: string, level: Level = "info", copyText?: string, actions?: ErrorToastActions) => {
    if (this.detached) return;
    const id = ++this.nextId;
    const toast: Toast = level === "error"
      ? {
          id,
          message,
          level,
          copyText,
          ...actions,
        }
      : { id, message, level, expiresAt: performance.now() + 3000 };
    this.update([...this.entries, toast]);
  };

  dismiss = (id: number) => this.update(this.entries.filter(entry => entry.id !== id));

  showCopyFallback = (id: number, copyText: string) => {
    this.update(this.entries.map(entry => (entry.id === id && entry.level === "error" ? { ...entry, copyText } : entry)));
  };

  private update(entries: Toast[]) {
    this.entries = entries;
    this.scheduleExpiry();
    for (const listener of this.listeners) listener();
  }

  private scheduleExpiry() {
    clearTimeout(this.timer);
    const next = this.entries.find(entry => entry.level !== "error");
    if (!next || !this.listeners.size) return;
    this.timer = setTimeout(() => {
      const now = Math.max(next.expiresAt, performance.now());
      this.update(this.entries.filter(entry => entry.level === "error" || entry.expiresAt > now));
    }, Math.max(0, Math.ceil(next.expiresAt - performance.now())));
  }
}

function ToastStack({
  entries,
  dismiss,
  notify,
  showCopyFallback,
  className,
}: {
  entries: Toast[];
  dismiss(id: number): void;
  notify: Notify;
  showCopyFallback(id: number, text: string): void;
  className?: string;
}) {
  const dialog = useSyncExternalStore(subscribeModalDialogs, getTopModalDialog, () => null);
  async function copyPathFromToast(id: number, path: string) {
    try {
      await navigator.clipboard.writeText(path);
      notify("Path copied.", "success");
    } catch {
      showCopyFallback(id, path);
    }
  }
  const stack = <div className={className ? `toast-stack ${className}` : "toast-stack"} role="region" aria-label="Notifications">
    {entries.map(toast => <div className="toast-item" data-level={toast.level} key={toast.id}
      role={toast.level === "error" ? "alert" : "status"}>
      {toast.level === "error" && <Icon name="warning" className="toast-warning" />}
      <div className="toast-content">
        <div>{toast.message}</div>
        {toast.level === "error" && toast.copyPath !== undefined && <div className="toast-path mono">{toast.copyPath}</div>}
        {toast.level === "error" && (toast.onRetry || toast.onSettings || toast.copyPath !== undefined) && <div className="toast-actions">
          {toast.onSettings && <button type="button" className="toast-action" onClick={() => { dismiss(toast.id); toast.onSettings!(); }}>
            <Icon name="settings" size={14} />Open Settings
          </button>}
          {toast.onRetry && <button type="button" className="toast-action" onClick={() => { dismiss(toast.id); toast.onRetry!(); }}>
            <Icon name="refresh" size={14} />Retry
          </button>}
          {toast.copyPath !== undefined && <button type="button" className="toast-action" onClick={() => void copyPathFromToast(toast.id, toast.copyPath!)}>
            <Icon name="copy" size={14} />Copy path
          </button>}
        </div>}
        {toast.level === "error" && toast.copyText !== undefined && <textarea aria-label="Text to copy" readOnly rows={2} value={toast.copyText}
          onFocus={event => event.currentTarget.select()} />}
      </div>
      {toast.level === "error" && <button type="button" className="toast-dismiss" aria-label="Dismiss notification" onClick={() => dismiss(toast.id)}>
        <Icon name="close" />
      </button>}
    </div>)}
  </div>;
  return dialog ? createPortal(stack, dialog) : stack;
}

export function useToastStack(className?: string, connect?: (notify: Notify) => (() => void) | undefined) {
  const [store] = useState(() => new ToastStore());
  const subscribe = useCallback((listener: () => void) => {
    const unsubscribe = store.subscribe(listener);
    const disconnect = connect?.(store.notify);
    return () => { disconnect?.(); unsubscribe(); };
  }, [store, connect]);
  const entries = useSyncExternalStore(subscribe, store.getSnapshot, store.getSnapshot);
  return {
    notify: store.notify,
    toastStack: entries.length > 0 && <ToastStack
      entries={entries}
      dismiss={store.dismiss}
      notify={store.notify}
      showCopyFallback={store.showCopyFallback}
      className={className}
    />,
  };
}
