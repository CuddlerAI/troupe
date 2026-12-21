import type { Role } from "./generated/contract";

export function roleAccessLabel(role?: Role) {
  return role?.config.writesCode === false ? "Read-only" : "Code";
}

export function RoleAccess({ role, dotOnly = false }: { role: Role; dotOnly?: boolean }) {
  const label = roleAccessLabel(role);
  return <span className="template-access" data-code={label === "Code"} title={dotOnly ? label : undefined}>{!dotOnly && label}</span>;
}
