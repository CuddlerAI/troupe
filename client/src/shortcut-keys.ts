export type WorkspaceDialog = "palette" | "shortcuts";

export function workspaceDialogShortcut(key: string, alt: boolean, shift: boolean): WorkspaceDialog | undefined {
  if (alt || shift) return;
  if (key.toLowerCase() === "k") return "palette";
  if (key === "/") return "shortcuts";
}

export function isViewShortcut(event: Pick<KeyboardEvent, "key" | "code" | "altKey" | "shiftKey">) {
  return !event.altKey && !event.shiftKey && (event.code === "Backslash" || event.key === "\\");
}

export function isMacPlatform(platform?: string): boolean {
  return platform === undefined ? /Mac/i.test(globalThis.window?.navigator.platform ?? "") : platform === "darwin";
}

export function hasCommandModifier(event: Pick<KeyboardEvent, "metaKey" | "ctrlKey">, mac = isMacPlatform()) {
  return mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
}

export function shortcutLabels(mac: boolean) {
  const command = mac ? "⌘" : "Ctrl+";
  const alt = mac ? "⌥" : "Alt+";
  const shift = mac ? "⇧" : "Shift+";
  return { command, alt, shift, steer: command + "↵", editQueued: alt + "↑" };
}

export type FindShortcut = "open" | "next" | "previous";

export function findShortcut(event: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey">, mac: boolean): FindShortcut | undefined {
  if (event.altKey) return;
  const key = event.key.toLowerCase();
  if (hasCommandModifier(event, mac)) {
    if (key === "f" && !event.shiftKey) return "open";
    if (key !== "g") return;
  } else if (key !== "f3" || event.ctrlKey || event.metaKey) return;
  return event.shiftKey ? "previous" : "next";
}
