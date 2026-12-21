import type { Layout } from "./generated/contract";

export type Branch = "first" | "second";
export type Path = Branch[];

export const MIN_RATIO = 0.1;

export function leaves(layout: Layout | null | undefined): string[] {
  if (!layout) return [];
  return layout.kind === "leaf" ? [layout.paneId] : [...leaves(layout.first), ...leaves(layout.second)];
}

function change(layout: Layout, path: Path, edit: (split: Extract<Layout, { kind: "split" }>) => Layout): Layout {
  if (layout.kind !== "split") throw Error("Invalid split position in layout tree");
  const [branch, ...rest] = path;
  return branch ? { ...layout, [branch]: change(layout[branch], rest, edit) } : edit(layout);
}

export function resize(layout: Layout, path: Path, ratio: number): Layout {
  const bounded = Math.min(1 - MIN_RATIO, Math.max(MIN_RATIO, ratio));
  return change(layout, path, split => ({ ...split, ratio: Math.round(bounded * 1000) / 1000 }));
}

export function flip(layout: Layout, path: Path): Layout {
  return change(layout, path, split => ({ ...split, direction: split.direction === "horizontal" ? "vertical" : "horizontal" }));
}

export function swap(layout: Layout, path: Path): Layout {
  return change(layout, path, split => ({ ...split, first: split.second, second: split.first, ratio: Math.round((1 - split.ratio) * 1000) / 1000 }));
}
