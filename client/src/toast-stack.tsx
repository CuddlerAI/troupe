import { useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { getTopModalDialog, subscribeModalDialogs } from "./modal-dialog";

type Level = "info" | "success" | "error";
export interface Notify {
  (message: string, level?: Level): void;
  (message: string, level: "error", copyText: string): void;
}

type Toast = { id: number; message: string } & (
  | { level: "info" | "success"; expiresAt: number }
  | { level: "error"; copyText?: string }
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

  notify: Notify = (message: string, level: Level = "info", copyText?: string) => {
    if (this.detached) return;
    const id = ++this.nextId;
    const toast: Toast = level === "error"
      ? { id, message, level, copyText }
      : { id, message, level, expiresAt: performance.now() + 3000 };
    this.update([...this.entries, toast]);
  };

  dismiss = (id: number) => this.update(this.entries.filter(entry => entry.id !== id));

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

function ToastStack({ entries, dismiss, className }: { entries: Toast[]; dismiss(id: number): void; className?: string }) {
  const dialog = useSyncExternalStore(subscribeModalDialogs, getTopModalDialog, () => null);
  const stack = <div className={className ? `toast-stack ${className}` : "toast-stack"} role="region" aria-label="Notifications">
    {entries.map(toast => <div className="toast-item" data-level={toast.level} key={toast.id}
      role={toast.level === "error" ? "alert" : "status"}>
      {toast.level === "error" && <Icon name="warning" className="toast-warning" />}
      <div className="toast-content">{toast.message}
        {toast.level === "error" && toast.copyText !== undefined && <textarea aria-label="Text to copy" readOnly rows={2} value={toast.copyText}
          onFocus={event => event.currentTarget.select()} />}
      </div>
      {toast.level === "error" && <button type="button" aria-label="Dismiss notification" onClick={() => dismiss(toast.id)}>
        <Icon name="close" />
      </button>}
    </div>)}
  </div>;
  return dialog ? createPortal(stack, dialog) : stack;
}

export function useToastStack(className?: string) {
  const [store] = useState(() => new ToastStore());
  const entries = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  return { notify: store.notify, toastStack: entries.length > 0 && <ToastStack entries={entries} dismiss={store.dismiss} className={className} /> };
}
