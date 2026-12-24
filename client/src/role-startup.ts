export function formatRoleStartup(count: number): string {
  return count === 0 ? "On-demand" : `Pre-start ×${count}`;
}

export function formatRoleCountBadge(count: number): string {
  return `×${count}`;
}

export function roleStartupCounts(current: number): number[] {
  const counts = [0, 1, 2, 3, 4, 5];
  if (current > 5) counts.push(current);
  return counts;
}
