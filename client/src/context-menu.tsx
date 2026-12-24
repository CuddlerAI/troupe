import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { useEscapeHandler } from "./escape-stack";
import { useOverlayPresence } from "./overlay-guard";

export interface ContextMenuItem {
  id: string;
  label: string;
  disabled?: boolean;
  danger?: boolean;
  submenu?: ContextMenuItem[];
  onSelect?(): void | Promise<void>;
}

export type ContextMenuEntry = ContextMenuItem | { id: string; separator: true } | { id: string; header: string };

interface ContextMenuProps {
  x: number;
  y: number;
  items: ContextMenuEntry[];
  onClose(): void;
  trigger: HTMLElement;
  toggleTrigger?: boolean;
  label?: string;
}

function fit(start: number, reverse: number, size: number, limit: number) {
  const preferred = start + size <= limit - 4 ? start : reverse - size;
  return Math.max(4, Math.min(preferred, limit - size - 4));
}

interface SubmenuOpening {
  button: HTMLButtonElement;
  focusFirst: boolean;
}

function focusFirstItem(menu: HTMLDivElement) {
  const first = menu.querySelector<HTMLButtonElement>("button:not([disabled])");
  (first ?? menu).focus({ preventScroll: true });
}

function MenuLevel({ items, x, y, label, opening, onClose, onBack }: Omit<ContextMenuProps, "trigger" | "toggleTrigger"> & {
  opening?: SubmenuOpening;
  onBack?(): void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState<SubmenuOpening | null>(null);
  const child = items.find((item): item is ContextMenuItem => item.id === open?.button.value && "label" in item && !item.disabled);

  useLayoutEffect(() => {
    const element = menu.current!;
    const size = element.getBoundingClientRect();
    const anchor = opening?.button.getBoundingClientRect();
    element.style.left = fit(anchor?.right ?? x, anchor?.left ?? x, size.width, window.innerWidth) + "px";
    element.style.top = fit(anchor?.top ?? y, anchor?.bottom ?? y, size.height, window.innerHeight) + "px";

    const focused = document.activeElement;
    if (focused === document.body || (element.contains(focused) && focused?.matches(":disabled"))) {
      focusFirstItem(element);
    }
  });

  useLayoutEffect(() => {
    if (!opening || opening.focusFirst) focusFirstItem(menu.current!);
  }, [opening]);

  function select(item: ContextMenuItem, button: HTMLButtonElement) {
    if (item.disabled) return;
    if (item.submenu?.length) {
      setOpen({ button, focusFirst: true });
      return;
    }
    onClose();
    void item.onSelect?.();
  }

  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    const choices = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not([disabled])")];
    const current = choices.findIndex(button => button === event.target);
    const button = choices[current];
    const item = items.find((entry): entry is ContextMenuItem => entry.id === button?.value && "label" in entry);
    let index: number;
    switch (event.key) {
      case "ArrowDown": index = (current + 1) % choices.length; break;
      case "ArrowUp": index = (current - 1 + choices.length) % choices.length; break;
      case "Home": index = 0; break;
      case "End": index = choices.length - 1; break;
      case "ArrowRight":
        event.preventDefault();
        if (item?.submenu?.length) select(item, button);
        return;
      case "ArrowLeft":
        event.preventDefault();
        if (open) {
          setOpen(null);
          open.button.focus({ preventScroll: true });
        } else {
          onBack?.();
        }
        return;
      case "Enter":
      case " ":
        event.preventDefault();
        if (item) select(item, button);
        return;
      case "Tab":
        onClose();
        return;
      default: return;
    }
    event.preventDefault();
    setOpen(null);
    choices[index]?.focus();
  }

  return <>
    <div ref={menu} className="context-menu" role="menu" aria-label={label} tabIndex={-1}
      onKeyDown={navigate}>
      {items.map(item => "separator" in item
        ? <div key={item.id} className="context-menu-separator" role="separator" />
        : "header" in item ? <div key={item.id} className="context-menu-header" role="presentation">{item.header}</div>
        : <button key={item.id} value={item.id} type="button" role="menuitem" tabIndex={-1}
            className={item.danger ? "context-menu-item danger" : "context-menu-item"} disabled={item.disabled} aria-disabled={!!item.disabled}
            aria-haspopup={item.submenu?.length ? "menu" : undefined}
            aria-expanded={item.submenu?.length ? child?.id === item.id : undefined}
            onMouseEnter={event => {
              if (item.disabled) return;
              event.currentTarget.focus({ preventScroll: true });
              setOpen(item.submenu?.length ? { button: event.currentTarget, focusFirst: false } : null);
            }}
            onClick={event => select(item, event.currentTarget)}>
            {item.label}{!!item.submenu?.length && <Icon name="caret-right" size={14} />}
          </button>)}
    </div>
    {child?.submenu?.length && open && <MenuLevel key={child.id} opening={open} x={x} y={y}
      items={child.submenu} onClose={onClose} label={child.label}
      onBack={() => { setOpen(null); open.button.focus({ preventScroll: true }); }} />}
  </>;
}

export function ContextMenu({ x, y, items, onClose, trigger, toggleTrigger = false, label = "Context menu" }: ContextMenuProps) {
  const root = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  function dismiss() {
    onClose();
    trigger.focus({ preventScroll: true });
  }
  useEscapeHandler(true, dismiss);
  useOverlayPresence(true);

  useEffect(() => {
    const origin = trigger.getBoundingClientRect();
    const closeMenu = () => close.current();
    function outside(event: Event) {
      const target = event.target as Node;
      if (toggleTrigger && trigger.contains(target)) return;
      if (!root.current?.contains(target)) closeMenu();
    }
    function scroll(event: Event) {
      if (!(event.target as Node).contains(trigger)) return;
      const bounds = trigger.getBoundingClientRect();
      if (bounds.left !== origin.left || bounds.top !== origin.top) closeMenu();
    }
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("click", outside, true);
    document.addEventListener("scroll", scroll, true);
    window.addEventListener("blur", closeMenu);
    window.addEventListener("resize", closeMenu);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("click", outside, true);
      document.removeEventListener("scroll", scroll, true);
      window.removeEventListener("blur", closeMenu);
      window.removeEventListener("resize", closeMenu);
    };
  }, [trigger, toggleTrigger]);

  return createPortal(<div ref={root} className="context-menu-portal">
    <MenuLevel x={x} y={y} items={items} onClose={dismiss} label={label} />
  </div>, trigger.closest("dialog[open]") ?? document.body);
}
