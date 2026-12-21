import type { CliProfile, ModelPreference, Role } from "./generated/contract";

type MatchStatus = "exact" | "closest" | "fallback" | "unmatched";
type ModelMatch = { profileId: string | null; status: MatchStatus };

export function matchOrgModelPreferences(
  preferences: readonly ModelPreference[], cliProfiles: readonly CliProfile[], controlMachineId: string | null,
): ModelMatch[] {
  const preferredMachine = (profile: CliProfile) =>
    !profile.config.machineId || profile.config.machineId === controlMachineId;
  const preferred = (profiles: CliProfile[]) => profiles.find(preferredMachine) ?? profiles[0];
  return preferences.map(pref => {
    const sameCli = cliProfiles.filter(profile => profile.config.cli === pref.cli);
    const sameModel = sameCli.filter(profile => profile.config.model === pref.model);
    const exact = preferred(sameModel.filter(profile => (profile.config.reasoning ?? null) === (pref.reasoning ?? null)));
    if (exact) return { profileId: exact.id, status: "exact" };
    const closest = preferred(sameModel);
    if (closest) return { profileId: closest.id, status: "closest" };
    const fallback = preferred(sameCli);
    if (fallback) return { profileId: fallback.id, status: "fallback" };
    return { profileId: null, status: "unmatched" };
  });
}

export function orgRoleNameKey(name: string) {
  return name.trim().replace(/[A-Z]/g, letter => letter.toLowerCase());
}

export function findOrgRoleConflict(name: string, roles: readonly Role[]) {
  const key = orgRoleNameKey(name);
  return roles.find(role => orgRoleNameKey(role.config.name) === key);
}
