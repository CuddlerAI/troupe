import type { CliHealth, CliProfile, Worktree } from "./generated/contract";

export function frozenCliOrder(worktree: Worktree | undefined, roleId: string | undefined): string[] {
  return worktree?.frozenTeam.team.config.roles.find(member => member.roleId === roleId)?.cliOrder
    ?? worktree?.addedRoles.find(added => added.role.id === roleId)?.member.cliOrder ?? [];
}

export function frozenCliProfiles(worktree: Worktree | undefined): CliProfile[] {
  return worktree ? [...worktree.frozenTeam.cliProfiles, ...worktree.addedRoles.flatMap(added => added.cliProfiles)] : [];
}

export function predictMoveCli(health: CliHealth[], profiles: CliProfile[], order: string[], currentId?: string | null) {
  const start = currentId ? Math.max(0, order.indexOf(currentId)) : 0;
  for (let index = start; index < order.length; index++) {
    const cli = profiles.find(profile => profile.id === order[index])?.config.cli;
    if (!cli) continue;
    const report = health.find(item => item.cli === cli);
    if (report?.versionStatus === "missing" || report?.versionStatus === "belowBaseline") continue;
    if (report?.login === "loggedOut") return { label: `Sign-in required (${cli})`, available: true };
    if (report?.versionStatus !== "supported" || report.login !== "loggedIn")
      return { label: `CLI health unverified (${cli})`, available: true };
    return { label: index === start ? `Ready (${cli})` : `Will hand off to ${cli}`, available: true };
  }
  return { label: "No compatible CLI installed", available: false };
}

export function paneProfiles(worktree: Worktree | undefined, current: CliProfile[]): CliProfile[] {
  const profiles = new Map<string, CliProfile>();
  for (const profile of [...frozenCliProfiles(worktree), ...current]) {
    if (!profiles.has(profile.id)) profiles.set(profile.id, profile);
  }
  return [...profiles.values()];
}
