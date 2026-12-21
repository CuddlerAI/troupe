import { hasCommandModifier } from "./shortcut-keys";
import type { WorkspaceStorage } from "./control-storage";

export interface StashedPrompt {
  text: string;
  savedAt: number;
}

const stashKey = "troupe.promptStash";

function isStashedPrompt(entry: unknown): entry is StashedPrompt {
  return typeof entry === "object" && entry !== null &&
    "text" in entry && typeof entry.text === "string" && !!entry.text.trim() &&
    "savedAt" in entry && typeof entry.savedAt === "number" && Number.isFinite(entry.savedAt);
}

export function readStash(storage?: WorkspaceStorage): StashedPrompt[] {
  const area: WorkspaceStorage = storage ?? window.localStorage;
  const raw = area.getItemOrThrow ? area.getItemOrThrow(stashKey) : area.getItem(stashKey);
  if (raw === null) return [];
  let entries: unknown;
  try { entries = JSON.parse(raw); } catch { return []; }
  if (!Array.isArray(entries)) return [];
  const seen = new Set<string>();
  return entries.filter(isStashedPrompt).sort((a, b) => b.savedAt - a.savedAt).filter(entry => {
    if (seen.has(entry.text)) return false;
    seen.add(entry.text);
    return true;
  }).slice(0, 100);
}

export function updateStash(storage: WorkspaceStorage | undefined, remove?: string, add?: string) {
  const entries = readStash(storage).filter(entry => entry.text !== remove && entry.text !== add);
  if (add?.trim()) entries.unshift({ text: add, savedAt: Date.now() });
  const next = entries.slice(0, 100);
  const saved = (storage ?? window.localStorage).setItem(stashKey, JSON.stringify(next));
  if (saved === false) throw Error("Prompt stash storage is unavailable.");
  return next;
}

export function isStashShortcut(event: KeyboardEvent, mac?: boolean) {
  return event.key.toLowerCase() === "s" && !event.shiftKey && !event.altKey &&
    hasCommandModifier(event, mac);
}
