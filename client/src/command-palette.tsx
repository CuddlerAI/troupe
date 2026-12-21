import { useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { searchCommands, workspaceCommands, type PaletteNavigation } from "./command-palette-options";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";

export type { QuickAction } from "./command-palette-options";

export function CommandPalette({ snapshot, onDismiss, onSelectProject, onSelectTarget, activeView, actions }: PaletteNavigation & {
  snapshot: Snapshot;
  onDismiss(): void;
}) {
  const [query, setQuery] = useState("");
  const [highlighted, setHighlighted] = useState<string>();
  const listId = useId();
  const list = useRef<HTMLDivElement>(null);
  const commands = useMemo(() => workspaceCommands(snapshot, { actions, activeView, onSelectProject, onSelectTarget }),
    [snapshot, actions, activeView, onSelectProject, onSelectTarget]);
  const groups = useMemo(() => searchCommands(commands, query), [commands, query]);
  const options = groups.flatMap(group => group.options);
  const index = Math.max(0, options.findIndex(option => option.id === highlighted));
  const active = options[index];
  const optionId = (id: string) => listId + "-" + encodeURIComponent(id);

  function choose(select: () => void) {
    onDismiss();
    select();
  }

  function navigate(event: KeyboardEvent<HTMLInputElement>) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (!active || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    let next: number;
    switch (event.key) {
      case "ArrowDown": next = (index + 1) % options.length; break;
      case "ArrowUp": next = (index - 1 + options.length) % options.length; break;
      case "Home": next = 0; break;
      case "End": next = options.length - 1; break;
      case "Enter":
        event.preventDefault();
        choose(active.select);
        return;
      default: return;
    }
    event.preventDefault();
    setHighlighted(options[next].id);
    document.getElementById(optionId(options[next].id))?.scrollIntoView({ block: "nearest" });
  }

  return <ModalDialog className="command-palette" aria-label="Command palette" initialFocus="[role=combobox]" dismissOnBackdrop onDismiss={onDismiss}>
    <div className="palette-search">
      <Icon name="search" size={18} />
      <input type="text" role="combobox" aria-label="Search workspace" aria-autocomplete="list" autoComplete="off"
        aria-expanded={true} aria-controls={listId} aria-activedescendant={active && optionId(active.id)}
        placeholder="Search projects, tasks, roles and actions" value={query} onKeyDown={navigate}
        onChange={event => {
          setQuery(event.target.value);
          setHighlighted(undefined);
          if (list.current) list.current.scrollTop = 0;
        }} />
      <button type="button" className="palette-escape" aria-label="Close command palette" onClick={onDismiss}>Esc</button>
    </div>
    <div className="palette-results" role="listbox" aria-label="Search results" id={listId} ref={list}>
      {groups.map(group => <div key={group.label} role="group" aria-label={group.label} className="palette-group">
        <h3 aria-hidden="true">{group.label}</h3>
        {group.options.map(option => <div role="option" id={optionId(option.id)} key={option.id} aria-selected={option.id === active?.id}
          className="palette-option" onMouseDown={event => event.preventDefault()} onClick={() => choose(option.select)}
          onPointerMove={() => setHighlighted(option.id)}>
          <span className="palette-option-name" title={option.name}>{option.name}</span>
          {option.detail && <span className="palette-option-detail" title={option.detail}>{option.detail}</span>}
          {option.badge && <span className="palette-option-badge">{option.badge}</span>}
        </div>)}
      </div>)}
    </div>
    {!active && <p className="palette-empty" role="status">No matches found.</p>}
    <div className="palette-keys"><span><kbd>Up</kbd><kbd>Down</kbd> Navigate</span><span><kbd>Enter</kbd> Open</span></div>
  </ModalDialog>;
}
