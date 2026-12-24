import { useCallback, useId, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { useEscapeHandler } from "./escape-stack";
import { Icon } from "./icons";
import { useOverlayPresence } from "./overlay-guard";
import { formatRoleStartup, roleStartupCounts } from "./role-startup";

function describeStartup(count: number) {
  if (count === 0) return "Spawn only when Manager dispatches";
  if (count === 1) return "Ready immediately on Worktree start";
  return count + " parallel instances ready";
}

function placeMenu(trigger: HTMLElement, menu: HTMLElement) {
  const rect = trigger.getBoundingClientRect();
  const above = rect.top - 12;
  const below = window.innerHeight - rect.bottom - 12;
  const upwards = below < menu.scrollHeight + 2 && above > below;
  menu.style.maxHeight = Math.min(window.innerHeight - 16, Math.max(above, below)) + "px";
  const top = upwards ? rect.top - menu.offsetHeight - 4 : rect.bottom + 4;
  menu.style.top = Math.max(8, Math.min(top, window.innerHeight - menu.offsetHeight - 8)) + "px";
  menu.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - menu.offsetWidth - 8)) + "px";
}

export function RoleStartupPicker({ name, count, onChange }: {
  name: string;
  count: number;
  onChange(count: number): void;
}) {
  const id = useId();
  const [trigger, setTrigger] = useState<HTMLButtonElement | null>(null);
  const counts = roleStartupCounts(count);
  const label = name + " startup";

  const close = useCallback(() => {
    setTrigger(null);
    trigger?.focus({ preventScroll: true });
  }, [trigger]);

  useEscapeHandler(!!trigger, close);
  useOverlayPresence(!!trigger);
  const bindMenu = useCallback((list: HTMLDivElement | null) => {
    if (!trigger || !list) return;
    const place = () => placeMenu(trigger, list);
    const outside = (event: Event) => {
      const target = event.target;
      if (!(target instanceof window.Node) || trigger.contains(target) || list.contains(target)) return;
      if (target === trigger.closest("dialog")) event.preventDefault();
      close();
    };

    place();
    list.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    document.addEventListener("pointerdown", outside);
    document.addEventListener("click", outside);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("click", outside);
    };
  }, [trigger, close]);

  function select(value: number) {
    close();
    if (value !== count) onChange(value);
  }

  function navigate(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    let next: number;
    switch (event.key) {
      case "ArrowDown": next = (index + 1) % counts.length; break;
      case "ArrowUp": next = (index + counts.length - 1) % counts.length; break;
      case "Home": next = 0; break;
      case "End": next = counts.length - 1; break;
      case "Enter":
      case " ":
        event.preventDefault();
        select(counts[index]);
        return;
      case "Tab": close(); return;
      default: return;
    }
    event.preventDefault();
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="option"]')[next].focus();
  }

  return <>
    <button type="button" className={count > 0 ? "role-startup prestart" : "role-startup"}
      aria-label={label} aria-describedby={id + "-value"} aria-haspopup="listbox" aria-expanded={!!trigger}
      aria-controls={trigger ? id : undefined}
      onClick={event => trigger ? close() : setTrigger(event.currentTarget)}
      onKeyDown={event => {
        if (["ArrowDown", "ArrowUp", "Enter", " "].includes(event.key)) {
          event.preventDefault();
          setTrigger(event.currentTarget);
        }
      }}>
      <span id={id + "-value"}>{formatRoleStartup(count)}</span>
      <Icon name="chevron-down" size={14} />
    </button>
    {trigger && createPortal(
      <div id={id} className="combo-popover role-startup-menu" role="listbox" ref={bindMenu} aria-label={label}>
        {counts.map((n, index) => <button key={n} value={n} type="button" tabIndex={-1} role="option"
          className={n === count ? "combo-item selected" : "combo-item"}
          aria-selected={n === count} aria-label={formatRoleStartup(n)} aria-describedby={id + "-" + n}
          onKeyDown={event => navigate(event, index)} onClick={() => select(n)}>
          <span>{formatRoleStartup(n)}<span id={id + "-" + n} className="role-startup-hint">{describeStartup(n)}</span></span>
          {n === count && <Icon name="check" size={14} />}
        </button>)}
      </div>,
      trigger.closest("dialog[open]") ?? document.body,
    )}
  </>;
}
