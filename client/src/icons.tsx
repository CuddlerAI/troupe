const paths = {
  folder: "M3 6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z",
  "folder-open": "M3 18V6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2M3 18l2-7h17l-2 7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z",
  "folder-plus": "M3 6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z M12 10v6m-3-3h6",
  "git-branch": "M6 3v12m0 0a3 3 0 1 0 0 6 3 3 0 1 0 0-6ZM18 9a3 3 0 1 0 0-6 3 3 0 1 0 0 6Zm0 0c0 8-9 2-10 7",
  "corner-down-right": "M5 4v8a3 3 0 0 0 3 3h12m-5-5 5 5-5 5",
  trash: "M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7",
  edit: "m4 16 12-12a2 2 0 0 1 3 0l1 1a2 2 0 0 1 0 3L8 20l-5 1Zm10-10 4 4",
  laptop: "M4 16V6a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v10M2 16h20l-1 3H3Z",
  search: "M16 10a6 6 0 1 1-12 0 6 6 0 1 1 12 0Z M14.5 14.5 20 20",
  keyboard: "M4 5h16a1.5 1.5 0 0 1 1.5 1.5v11A1.5 1.5 0 0 1 20 19H4a1.5 1.5 0 0 1-1.5-1.5v-11A1.5 1.5 0 0 1 4 5Z M6 9h1m3 0h1m3 0h1m3 0h.5M6 12h1m3 0h1m3 0h1m3 0h.5M8 15h8",
  moon: "M20.5 14a8.5 8.5 0 0 1-10.6-10.5A9 9 0 1 0 20.5 14Z",
  close: "M6 6l12 12M18 6 6 18",
  warning: "M10.3 4.4a2 2 0 0 1 3.4 0l8 13.7a2 2 0 0 1-1.7 3H4a2 2 0 0 1-1.7-3z M12 9v4m0 3.5v.1",
  settings: "M10 3h4l.6 2.7 2 .9 2.4-1.4 2 3.5-2 1.8v3l2 1.8-2 3.5-2.4-1.4-2 .9L14 21h-4l-.6-2.7-2-.9L5 18.8l-2-3.5 2-1.8v-3l-2-1.8 2-3.5 2.4 1.4 2-.9Z M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z",
  instances: "M8 8h12v12H8z M16 4H4v12",
  grid: "M4.5 4.5h5v5h-5z M14.5 4.5h5v5h-5z M4.5 14.5h5v5h-5z M14.5 14.5h5v5h-5z",
  layers: "M12 3 2 8l10 5 10-5Z M2 12l10 5 10-5 M2 16l10 5 10-5",
  grouped: "M3 5h7 M7 9h14 M3 15h7 M7 19h14",
  list: "M3 5h1M8 5h13 M3 12h1M8 12h13 M3 19h1M8 19h13",
  archive: "M3 4h18v4H3Z M5 8v12h14V8 M10 12h4",
  clock: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0Z M12 7v5l3 2",
  refresh: "M20 5v5h-5M20 10a8 8 0 1 0-.9 7",
  "arrow-left": "M20 12H4m7-7-7 7 7 7",
  "arrow-right": "M4 12h16m-7-7 7 7-7 7",
  "arrow-up": "M12 20V4m-7 7 7-7 7 7",
  "queue-up": "M12 16V4m-6 6 6-6 6 6M6 20h12",
  "arrow-down": "M12 4v16m-7-7 7 7 7-7",
  download: "M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5",
  "caret-up": "m5 15 7-7 7 7Z",
  "caret-down": "m5 9 7 7 7-7Z",
  "caret-left": "m15 5-7 7 7 7Z",
  "caret-right": "m9 5 7 7-7 7Z",
  "chevrons-up-down": "m7 15 5 5 5-5M7 9l5-5 5 5",
  copy: "M11 9h7a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-7a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2ZM5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1",
  sliders: "M4 7h3m4 0h9M4 17h9m4 0h3M11 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0ZM17 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z",
  check: "m4 12 5 5L20 6",
  "check-circle": "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0Z M8 12l3 3 5-6",
  "circle-dashed": "M20.9 10.6A9 9 0 0 1 20.9 13.4 M19.3 17.3A9 9 0 0 1 17.3 19.3 M13.4 20.9A9 9 0 0 1 10.6 20.9 M6.7 19.3A9 9 0 0 1 4.7 17.3 M3.1 13.4A9 9 0 0 1 3.1 10.6 M4.7 6.7A9 9 0 0 1 6.7 4.7 M10.6 3.1A9 9 0 0 1 13.4 3.1 M17.3 4.7A9 9 0 0 1 19.3 6.7",
  stop: "M5 5h14v14H5z",
  spinner: "M12 3a9 9 0 1 1-9 9",
  minus: "M5 12h14",
  more: "M5 12h.5m6.25 0h.5m6.25 0h.5",
  plus: "M5 12h14M12 5v14",
  "arrow-up-right": "M5 19 19 5M7 5h12v12",
  dot: "M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z",
  "chevron-left": "m15 6-6 6 6 6",
  "chevron-right": "m9 6 6 6-6 6",
  "chevron-up": "M6 15l6-6 6 6",
  "chevron-down": "M6 9l6 6 6-6",
};

export type IconName = keyof typeof paths | "stop-solid" | "running";

interface IconProps {
  name: IconName;
  size?: 14 | 16 | 18;
  label?: string;
  className?: string;
}

function syncRunningHalo(halo: SVGCircleElement | null) {
  for (const animation of halo?.getAnimations?.() ?? []) {
    if ("animationName" in animation && animation.animationName === "task-running-breathe" && animation.startTime !== 0) {
      animation.startTime = 0;
    }
  }
}

export function Icon({ name, size = 16, label, className }: IconProps) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" className={className ? `troupe-icon ${className}` : "troupe-icon"}
    focusable="false" aria-hidden={label ? undefined : true} role={label ? "img" : undefined} aria-label={label}>
    {name === "stop-solid"
      ? <rect x="4.5" y="4.5" width="15" height="15" rx="3.5" fill="currentColor" stroke="none" />
      : name === "running" ? <>
        <circle className="running-halo" cx="12" cy="12" r="8.2" fill="currentColor" fillOpacity={0.14}
          stroke="currentColor" strokeWidth={1.35} vectorEffect="non-scaling-stroke"
          ref={syncRunningHalo} onAnimationStart={event => syncRunningHalo(event.currentTarget)} />
        <circle cx="12" cy="12" r="3.4" fill="currentColor" stroke="none" />
      </>
      : <path d={paths[name]} vectorEffect="non-scaling-stroke" />}
  </svg>;
}
