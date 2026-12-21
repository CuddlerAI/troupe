export type Tier = "visible" | "hot" | "cold";

export const WEBGL_CONTEXTS = 16;
export const HISTORY_LINES = 3000;
export const HOT_MEMORY_BUDGET = 256 * 1024 * 1024;
export const TERMINAL_MEMORY = 8 * 1024 * 1024;
export const HOT_TERMINALS = Math.floor(HOT_MEMORY_BUDGET / TERMINAL_MEMORY);

export interface Assignment { tiers: Map<string, Tier>; webgl: Set<string> }

export function assignTiers(
  worktrees: { id: string; panes: string[] }[],
  limits = { webgl: WEBGL_CONTEXTS, hot: HOT_TERMINALS },
): Assignment {
  const tiers = new Map<string, Tier>();
  const webgl = new Set<string>();
  let hot = 0;
  let full = false;
  worktrees.forEach((worktree, index) => {
    if (index === 0) {
      for (const pane of worktree.panes) {
        tiers.set(pane, "visible");
        if (webgl.size < limits.webgl) webgl.add(pane);
      }
      return;
    }
    full ||= hot + worktree.panes.length > limits.hot;
    if (!full) hot += worktree.panes.length;
    for (const pane of worktree.panes) if (!tiers.has(pane)) tiers.set(pane, full ? "cold" : "hot");
  });
  return { tiers, webgl };
}
