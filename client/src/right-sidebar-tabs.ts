export type RightSidebarTabId = "roles" | "terminal" | "browser" | "explorer" | "archive";
export type RightSidebarShortcut = RightSidebarTabId | "toggle";

interface RightSidebarTab {
  id: RightSidebarTabId;
  label: string;
  iconPath: string;
  dots?: readonly { cx: number; cy: number; r: number }[];
  shortcutKey?: string;
  visible?(hasArchive: boolean): boolean;
}

export const RIGHT_SIDEBAR_TABS: readonly RightSidebarTab[] = [
  {
    id: "roles", label: "Roles", shortcutKey: "R",
    dots: [{ cx: 7.7, cy: 10.2, r: 0.95 }, { cx: 12.3, cy: 10.2, r: 0.95 }],
    iconPath: "M10 3v2.5 M5.8 5.5h8.4A2.3 2.3 0 0 1 16.5 7.8v5.4a2.3 2.3 0 0 1-2.3 2.3H5.8a2.3 2.3 0 0 1-2.3-2.3V7.8a2.3 2.3 0 0 1 2.3-2.3Z M2 9.5v2M18 9.5v2 M8.3 13h3.4",
  },
  {
    id: "terminal", label: "Terminal", shortcutKey: "T",
    iconPath: "M5 3.5h10a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2Z M6 7l3 3-3 3 M10.5 13h3",
  },
  {
    id: "browser", label: "Browser", shortcutKey: "B",
    iconPath: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0Z M3 10h14 M10 3c4 4 4 10 0 14-4-4-4-10 0-14Z",
  },
  {
    id: "explorer", label: "Explorer", shortcutKey: "E",
    iconPath: "M8 2.5h5l3.5 3.5v7a1.5 1.5 0 0 1-1.5 1.5H8A1.5 1.5 0 0 1 6.5 13V4A1.5 1.5 0 0 1 8 2.5Z M12.5 2.5v4h4 M3.5 6.5v9.5a1.5 1.5 0 0 0 1.5 1.5h8",
  },
  {
    id: "archive", label: "Archive", visible: hasArchive => hasArchive,
    iconPath: "M2.5 3.5h15v4h-15z M4 7.5v8a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1v-8 M8 10.5h4",
  },
];

export function rightSidebarShortcut(key: string, code: string, alt: boolean, shift: boolean): RightSidebarShortcut | undefined {
  if (alt && !shift && (code === "KeyB" || key.toUpperCase() === "B")) return "toggle";
  if (shift && !alt) return RIGHT_SIDEBAR_TABS.find(tab => tab.shortcutKey === key.toUpperCase())?.id;
}
