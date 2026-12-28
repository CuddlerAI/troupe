import type { Project, Role } from "./generated/contract";
import type { ControlClient } from "./control-client";
import { editMessage, sendMessage } from "./conversation-drafts";
import { RpcError } from "./rpc";

export function openRepoConfigTask(client: ControlClient, sessionId: string, action: "init" | "update", openSession: (id: string) => void) {
  editMessage(sessionId, `$troupe-config ${action}`);
  openSession(sessionId);
  void sendMessage(client, sessionId);
}

export function repoRoleSyntheticId(projectId: string, slug: string) {
  return `role:repo:${projectId.replaceAll(":", "_")}:${slug}`;
}

export function repoRoleForMember(project: Project, roleId: string) {
  return project.repoRoles?.find(role =>
    role.roleId === roleId || repoRoleSyntheticId(project.id, role.role) === roleId,
  );
}

export function repoConfigPathWarnings(err: unknown): string[] | null {
  if (!(err instanceof RpcError) || err.code !== -32602 || !err.data || typeof err.data !== "object") return null;
  const warnings = (err.data as { warnings?: unknown }).warnings;
  return Array.isArray(warnings) && warnings.length > 0 && warnings.every(item => typeof item === "string")
    ? warnings as string[] : null;
}

const general = "Project settings → General";
const settings = {
  "rules.md": { kind: "rules", name: "Project rules", location: general },
  "project.json": { kind: "commands", name: "Prepare / Cleanup command", location: general },
  "manager.md": { kind: "manager", name: "Manager handbook", location: "Project settings" },
  "dashboard.json": { kind: "widgets", name: "Board widgets", location: "Project Home" },
} as const;

export type RepoSetting = typeof settings[keyof typeof settings] |
  { kind: "role"; name: string; location: "Roles"; slug: string; roleId: string };

export interface RepoPathGroup {
  file: string;
  setting: RepoSetting;
  paths: string[];
}

export interface RepoConfigEdit {
  setting: RepoSetting;
  onSaved(): void;
}

function repoSetting(file: string, roles: Role[]): RepoSetting | undefined {
  if (Object.hasOwn(settings, file)) return settings[file as keyof typeof settings];
  const slug = /^roles\/(.+)\.md$/.exec(file)?.[1];
  if (!slug) return;
  const role = roles.find(item => item.id.replace(/^role:/, "").toLowerCase() === slug);
  return { kind: "role", slug, roleId: role?.id ?? `role:${slug}`, name: `${role?.config.name ?? slug} role rules`, location: "Roles" };
}

export function repoPathGroups(warnings: string[], roles: Role[]): RepoPathGroup[] | undefined {
  const pathsByFile = new Map<string, Set<string>>();
  for (const warning of warnings) {
    const match = /^Check local absolute path (.+) in \.troupe\/(.+)$/.exec(warning);
    if (!match) return;
    const [, path, file] = match;
    const paths = pathsByFile.get(file) ?? new Set<string>();
    pathsByFile.set(file, paths.add(path));
  }
  const groups: RepoPathGroup[] = [];
  for (const [file, paths] of pathsByFile) {
    const setting = repoSetting(file, roles);
    if (!setting) return;
    groups.push({ file, setting, paths: [...paths] });
  }
  return groups;
}

export function repoCredentialSource(message: string, roles: Role[]) {
  const file = /Remove credentials from \.troupe\/(.+)$/.exec(message)?.[1];
  return file ? repoSetting(file, roles) : undefined;
}
