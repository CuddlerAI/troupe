import { createContext, useContext, useId, type ComponentPropsWithoutRef, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { ContextMenu } from "./context-menu";
import { Icon } from "./icons";
import { buildTreeMenuItems, type TreeMenuActions, type TreeMenuTarget } from "./tree-context-menu";

export interface OpenTreeMenu {
  id: string;
  trigger: HTMLButtonElement;
  x: number;
  y: number;
  toggleTrigger?: boolean;
}

export const TreeMenus = createContext<{
  open?: OpenTreeMenu;
  setOpen(menu?: OpenTreeMenu): void;
  actions: TreeMenuActions;
  pendingSpawns: string[];
  setPendingSpawns: Dispatch<SetStateAction<string[]>>;
} | null>(null);

export function TreeMenuButton({ target, menuLabel, controls, children, ...props }: ComponentPropsWithoutRef<"button"> & {
  target: TreeMenuTarget; menuLabel?: string; controls?: ReactNode;
}) {
  const { open, setOpen, actions } = useContext(TreeMenus)!;
  const id = useId();
  const active = open?.id === id;
  const moreExpanded = active && Boolean(open?.toggleTrigger);
  function openAt(trigger: HTMLButtonElement, toggleTrigger = false) {
    const { left, bottom } = trigger.getBoundingClientRect();
    setOpen({ id, trigger, x: left, y: bottom, toggleTrigger });
  }
  function contextTriggers(toggleTrigger = false): ComponentPropsWithoutRef<"button"> {
    return {
      "aria-haspopup": "menu",
      onContextMenu(event) {
        event.preventDefault();
        setOpen({ id, trigger: event.currentTarget, x: event.clientX, y: event.clientY, toggleTrigger });
      },
      onKeyDown(event) {
        if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
        event.preventDefault();
        openAt(event.currentTarget, toggleTrigger);
      },
    };
  }
  return <>
    <button {...props} {...contextTriggers()} data-context-active={active || undefined}>
      {children}
    </button>
    {controls}
    {menuLabel && <button type="button" {...contextTriggers(true)} className="tree-more"
      aria-label={menuLabel} title={menuLabel} aria-expanded={moreExpanded}
      onClick={event => {
        if (moreExpanded) {
          setOpen(undefined);
          event.currentTarget.focus({ preventScroll: true });
        } else {
          openAt(event.currentTarget, true);
        }
      }}>
      <Icon name="more" size={14} />
    </button>}
    {active && <ContextMenu x={open.x} y={open.y} trigger={open.trigger} toggleTrigger={open.toggleTrigger} label="Tree context menu"
      items={buildTreeMenuItems(target, actions)} onClose={() => setOpen(undefined)} />}
  </>;
}
