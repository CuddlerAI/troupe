import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { ComposerPanel } from "./composer-panel";
import { useComposerFileSearch } from "./composer-file-search";
import type { ControlClient } from "./control-client";
import { editMessage } from "./conversation-drafts";
import { useConversationSuggestions, type LocalConversationSuggestions } from "./conversation-suggestion-data";
import type { FileSuggestion } from "./generated/contract";
import { Icon } from "./icons";
import { detectComposerTrigger, insertSuggestion, insertionPrefix, orderedSuggestionGroups, type ComposerTrigger, type Suggestion } from "./composer-suggestions";

const sourceLabels = { builtIn: "Built-in", project: "Project", pack: "Pack", user: "User" };
const emptySuggestions: LocalConversationSuggestions = { commands: [], skills: [] };
type CompletionRow = Suggestion | FileSuggestion;

export function useComposerCompletion(client: ControlClient, sessionId: string, managerModelId: string | undefined,
  text: string, enabled: boolean, local = emptySuggestions) {
  const input = useRef<HTMLTextAreaElement>(null);
  const composing = useRef(false);
  const [inComposition, setInComposition] = useState(false);
  const selectionAfterEdit = useRef<{ start: number; end: number } | null>(null);
  const [selection, setSelection] = useState<{ start: number; end: number } | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState<Pick<ComposerTrigger, "rangeStart" | "kind"> | null>(null);
  const id = useId();
  const candidate = useMemo(() => enabled && selection ? detectComposerTrigger(text, selection.start, selection.end) : null,
    [text, selection, enabled]);
  const suspended = (inComposition && candidate?.kind === "file")
    || (dismissed && candidate?.kind === dismissed.kind && candidate.rangeStart === dismissed.rangeStart);
  const trigger = suspended ? null : candidate;
  useLayoutEffect(() => {
    if (!dismissed || !selection) return;
    const { rangeStart, kind } = dismissed;
    const inWord = selection.end === selection.start && selection.start > rangeStart
      && text[rangeStart] === (kind === "file" ? "@" : kind === "slash" ? "/" : "$") && !/\s/.test(text.slice(rangeStart, selection.start));
    if (!inWord) setDismissed(null);
  }, [dismissed, text, selection]);
  const filesOpen = trigger?.kind === "file";
  const files = useComposerFileSearch(client, sessionId, filesOpen ? trigger.query : null);
  const { suggestions, loading } = useConversationSuggestions(client, sessionId, managerModelId, local, !!trigger && !filesOpen);
  const groups: { label: string; rows: CompletionRow[] }[] = useMemo(() => {
    if (filesOpen) return files.files.length ? [{ label: "Files", rows: files.files }] : [];
    return trigger ? orderedSuggestionGroups(trigger, suggestions, local.configAction) : [];
  }, [filesOpen, files.files, trigger, suggestions, local.configAction]);
  const rows = groups.flatMap(group => group.rows);
  const rowKey = (row: CompletionRow) => row.kind + ":" + ("path" in row ? row.path : row.name);
  const activeIndex = Math.max(0, rows.findIndex(row => rowKey(row) === selected));
  const active = rows[activeIndex];
  const optionId = (row: CompletionRow) => id + "-" + encodeURIComponent(rowKey(row));
  const activeId = active ? optionId(active) : undefined;

  useLayoutEffect(() => { setSelected(null); }, [trigger?.rangeStart, trigger?.kind, trigger?.query]);
  useLayoutEffect(() => {
    if (!selectionAfterEdit.current || !input.current) return;
    const { start, end } = selectionAfterEdit.current;
    selectionAfterEdit.current = null;
    input.current.focus();
    input.current.setSelectionRange(start, end);
  });
  function syncSelection(node: HTMLTextAreaElement) {
    if (node !== node.ownerDocument.activeElement) return;
    const start = node.selectionStart, end = node.selectionEnd;
    setSelection(previous => previous?.start === start && previous.end === end ? previous : { start, end });
  }
  function onCaretMove(event: { currentTarget: HTMLTextAreaElement }) {
    syncSelection(event.currentTarget);
  }
  function applyEdit(text: string, start = text.length, end = start) {
    selectionAfterEdit.current = { start, end };
    setSelection({ start, end });
    editMessage(sessionId, text);
  }
  function choose(row: CompletionRow) {
    if (!trigger || composing.current) return;
    const result = insertSuggestion(text, trigger, row, suggestions.cli);
    applyEdit(result.text, result.caret);
  }
  function dismiss() {
    if (trigger) setDismissed({ kind: trigger.kind, rangeStart: trigger.rangeStart });
  }
  function handleKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return true;
    if (!trigger) return false;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      dismiss();
      return true;
    }
    if (active && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      setSelected(rowKey(rows[(activeIndex + delta + rows.length) % rows.length]));
      return true;
    }
    if (!event.shiftKey && (event.key === "Enter" || (event.key === "Tab" && active))) {
      event.preventDefault();
      if (active) choose(active);
      return true;
    }
    return false;
  }
  function group(label: string, options: CompletionRow[]) {
    return <div key={label} role="group" aria-label={label}>
      <div className="suggestion-group-heading" aria-hidden="true">{label}</div>
      {options.map(row => {
        const packName = !("path" in row) && row.source === "pack" ? row.packName?.trim() : "";
        const token = "path" in row ? row.path : insertionPrefix(row.kind, suggestions.cli) + row.name;
        return <div role="option" key={rowKey(row)} id={optionId(row)} title={"path" in row ? row.path : undefined}
          aria-selected={row === active} onMouseMove={() => setSelected(rowKey(row))} onClick={() => choose(row)}>
          {"path" in row ? <div className="suggestion-title">
            <span className="suggestion-source">{row.kind === "directory" ? "Directory" : "File"}</span>
            <strong dir="rtl"><bdi dir="ltr">{row.path}</bdi></strong>
          </div> : <>
            <div className="suggestion-title suggestion-title-command">
              <strong title={token}>{token}</strong>
              {packName ? (
                <span className="suggestion-source-pack" title={`Skill Pack: ${packName}`}>
                  <Icon name="package" size={14} />
                  <span className="suggestion-source-pack-name">{packName}</span>
                </span>
              ) : (
                <span className="suggestion-source">{sourceLabels[row.source]}</span>
              )}
            </div>
            {row.description.trim() && <div className="suggestion-description">{row.description}</div>}
          </>}
        </div>;
      })}
    </div>;
  }
  const status = filesOpen ? files.loading ? "Searching workspace files..." : files.failed ? "File search unavailable." : "No matching files or directories"
    : loading ? "Loading skills..." : "No matching commands or skills";
  const panel = trigger && <ComposerPanel label={filesOpen ? "Workspace files" : "Composer suggestions"} id={id} activeId={activeId} input={input}>
    {groups.map(({ label, rows }) => group(label, rows))}
    {!rows.length && <p role="status" className="suggestion-empty">{status}</p>}
  </ComposerPanel>;
  return { dismiss, applyEdit, syncSelection, composing, panel, handleKey, field: {
    ref: input,
    "aria-autocomplete": "list" as const,
    "aria-controls": trigger ? id : undefined,
    "aria-activedescendant": activeId,
    onFocus: onCaretMove,
    onSelect: onCaretMove,
    onClick: onCaretMove,
    onKeyUp: onCaretMove,
    onCompositionStart: () => { composing.current = true; setInComposition(true); },
    onCompositionEnd: () => { composing.current = false; setInComposition(false); },
    onBlur: () => { composing.current = false; setInComposition(false); setSelection(null); },
  } };
}
