import { useEffect, useState } from "react";
import type { WindowChrome } from "./window-chrome";

export function useTrafficLights(chrome?: WindowChrome) {
  const [fullScreen, setFullScreen] = useState(false);
  useEffect(() => {
    if (chrome?.platform !== "darwin") return;
    let acceptInitialState = true;
    const unsubscribe = chrome.onFullScreenChange(value => {
      acceptInitialState = false;
      setFullScreen(value);
    });
    void chrome.isFullScreen().then(value => {
      if (acceptInitialState) setFullScreen(value);
    }).catch(() => {});
    return () => {
      acceptInitialState = false;
      unsubscribe();
    };
  }, [chrome]);
  return chrome?.platform === "darwin" && !fullScreen;
}

export function SidebarToggle({ collapsed, mac, onToggle }: { collapsed: boolean; mac: boolean; onToggle(): void }) {
  const label = collapsed ? "Show sidebar" : "Hide sidebar";
  return <SidebarButton open={!collapsed} right={false} label={label} shortcut={mac ? "⌘B" : "Ctrl+B"} onToggle={onToggle} />;
}

export function RightSidebarToggle({ open, mac, onToggle }: { open: boolean; mac: boolean; onToggle(): void }) {
  const label = open ? "Hide right sidebar" : "Show right sidebar";
  return <SidebarButton open={open} right label={label} shortcut={mac ? "⌘⌥B" : "Ctrl+Alt+B"} onToggle={onToggle} />;
}

function SidebarButton({ open, right, label, shortcut, onToggle }: {
  open: boolean; right: boolean; label: string; shortcut: string; onToggle(): void;
}) {
  return <button type="button" className="sidebar-toggle" aria-label={label} title={`${label} (${shortcut})`}
    aria-expanded={open} onClick={onToggle}>
    <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <rect x="2" y="3" width="16" height="14" rx="3" />
      <g transform={right ? "translate(20 0) scale(-1 1)" : undefined}>
        {right && open && <path d="M8 3H5a3 3 0 0 0-3 3v8a3 3 0 0 0 3 3h3Z" fill="currentColor" fillOpacity=".3" stroke="none" />}
        <path d="M8 3v14" />
      </g>
    </svg>
  </button>;
}
