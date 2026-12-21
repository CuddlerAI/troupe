import { flushSync } from "react-dom";
import { RIGHT_SIDEBAR_TABS, type RightSidebarTabId } from "./right-sidebar-tabs";
import { RightSidebarToggle } from "./sidebar-toggle";

export function RightSidebarBar({ activeTab, hasArchive, mac, onSelect, onToggle }: {
  activeTab: RightSidebarTabId;
  hasArchive: boolean;
  mac: boolean;
  onSelect(id: RightSidebarTabId): void;
  onToggle(): void;
}) {
  const tabs = RIGHT_SIDEBAR_TABS.filter(tab => tab.visible?.(hasArchive) !== false);
  return <header className="right-sidebar-bar">
    <div role="tablist" aria-label="Right sidebar tabs">
      {tabs.map((tab, index) => {
        const selected = tab.id === activeTab;
        const title = tab.shortcutKey ? `${tab.label} (${mac ? "⌘⇧" : "Ctrl+Shift+"}${tab.shortcutKey})` : tab.label;
        return <button key={tab.id} type="button" role="tab" id={`right-sidebar-tab-${tab.id}`}
          aria-controls="right-sidebar-panel" aria-selected={selected} aria-label={tab.label} title={title}
          tabIndex={selected ? 0 : -1} onClick={event => {
            if (tab.id === "terminal") event.currentTarget.blur();
            onSelect(tab.id);
          }}
          onKeyDown={event => {
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            const next = (index + (event.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
            const buttons = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
            flushSync(() => onSelect(tabs[next].id));
            buttons?.[next]?.focus();
          }}>
          <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5"
            strokeLinejoin="round" strokeLinecap="round" aria-hidden="true">
            <path d={tab.iconPath} />
            {tab.dots?.map(dot => <circle key={dot.cx} {...dot} fill="currentColor" stroke="none" />)}
          </svg>
        </button>;
      })}
    </div>
    <RightSidebarToggle open mac={mac} onToggle={onToggle} />
  </header>;
}
