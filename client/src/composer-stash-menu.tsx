import { useId, useLayoutEffect, useState, type KeyboardEvent, type RefObject } from "react";
import { Icon } from "./icons";
import type { WorkspaceStorage } from "./control-storage";
import { ComposerPanel } from "./composer-panel";
import { isStashShortcut, readStash, updateStash, type StashedPrompt } from "./composer-stash";

export function useComposerStash(storage: WorkspaceStorage | undefined, input: RefObject<HTMLTextAreaElement | null>,
  text: string, enabled: boolean, mac: boolean | undefined, applyEdit: (value: string) => void, dismissCompletion: () => void) {
  const id = useId();
  const [entries, setEntries] = useState<StashedPrompt[]>([]);
  const [expanded, setExpanded] = useState(false);
  const [index, setIndex] = useState(0);
  const [error, setError] = useState("");
  const active = Math.min(index, entries.length - 1);
  const open = enabled && expanded && active >= 0;
  const optionId = (i: number) => id + "-" + i;
  useLayoutEffect(() => {
    const refresh = () => {
      try { setEntries(readStash(storage)); } catch { setEntries([]); }
    };
    refresh();
    setExpanded(false);
    setIndex(0);
    setError("");
    window.addEventListener("storage", refresh);
    return () => window.removeEventListener("storage", refresh);
  }, [storage]);
  function change(remove?: string, add?: string) {
    try {
      const next = updateStash(storage, remove, add);
      setEntries(next);
      if (!next.length) setExpanded(false);
      setError("");
      return true;
    } catch {
      setError("Could not save the prompt stash. Check local storage and try again.");
      return false;
    }
  }
  function restore(prompt: string) {
    if (!change(prompt, text === prompt ? undefined : text)) return;
    setExpanded(false);
    applyEdit(prompt);
  }
  function toggle() {
    dismissCompletion();
    input.current?.focus();
    setIndex(0);
    setExpanded(!open);
  }
  function handleKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!enabled || document.activeElement !== input.current) return false;
    const shortcut = isStashShortcut(event.nativeEvent, mac);
    if (shortcut) {
      event.preventDefault();
      if (event.repeat) return true;
      if (text.trim()) {
        if (change(undefined, text)) {
          setExpanded(false);
          applyEdit("");
        }
      } else if (entries.length === 1) restore(entries[0].text);
      else if (entries.length > 1) toggle();
      return true;
    }
    if (!open) return false;
    const key = event.key;
    if (key === "Escape") setExpanded(false);
    else if (key === "ArrowDown" || key === "ArrowUp") setIndex((active + entries.length + (key === "ArrowDown" ? 1 : -1)) % entries.length);
    else if (key === "Enter") restore(entries[active].text);
    else if (key === "Delete" || key === "Backspace") change(entries[active].text);
    else return false;
    event.preventDefault();
    event.stopPropagation();
    return true;
  }
  const panel = open && <ComposerPanel label="Prompt stash" id={id} activeId={optionId(active)} input={input}>
    {entries.map((entry, i) => <div key={entry.text} className="stash-row">
      <div role="option" id={optionId(i)} aria-selected={active === i} onMouseMove={() => setIndex(i)}
        onClick={() => restore(entry.text)}>{entry.text}</div>
      <button type="button" tabIndex={-1} aria-label="Delete stashed prompt" onClick={() => change(entry.text)}><Icon name="close" size={14} /></button>
    </div>)}
  </ComposerPanel>;
  const badge = entries.length > 0 && <button type="button" className="stash-badge" aria-expanded={open} aria-haspopup="listbox"
    aria-controls={open ? id : undefined} disabled={!enabled} onMouseDown={event => event.preventDefault()}
    onClick={toggle}>Stash ({entries.length})</button>;
  return { open, panel, badge, handleKey, close: () => setExpanded(false), error, clearError: () => setError(""),
    field: open ? { "aria-controls": id, "aria-activedescendant": optionId(active) } : {} };
}
