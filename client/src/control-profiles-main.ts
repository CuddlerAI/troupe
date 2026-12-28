import { createHash, randomUUID } from "node:crypto";
import { readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir, hostname } from "node:os";
import { join } from "node:path";
import { checkFields, checkProxyJump, checkSshHost, checkSshPort, checkSshUser, resolveControlTarget,
  validateProfileInput, type ControlProfile, type ControlState, type ControlTarget, type LocalSshHost } from "./control-profiles";

interface ProfileFile {
  version: 1;
  activeProfileId: string | null;
  profiles: ControlProfile[];
}

function restoreDestination(value: unknown): unknown {
  if (typeof value !== "string") return value;
  return value.replace(/^\[([a-f0-9.]*:[a-f0-9:.]+)\]$/i, "$1");
}

function parseFile(text: string): ProfileFile {
  const { version, activeProfileId, profiles } = checkFields(JSON.parse(text), ["version", "activeProfileId", "profiles"]);
  if (version !== 1 || !Array.isArray(profiles)) throw Error("Invalid control profiles file");
  const ids = new Set<string>();
  const saved: ControlProfile[] = profiles.map(entry => {
    const { lastConnectedAt, ...fields } = checkFields(entry,
      ["id", "name", "host", "user", "port", "proxyJump", "expectedControlHostName", "lastConnectedAt"]);
    const host = restoreDestination(fields.host);
    const profile = validateProfileInput({ ...fields, host, name: fields.name === fields.host ? host : fields.name,
      expectedControlHostName: restoreDestination(fields.expectedControlHostName) });
    if (!profile.id || ids.has(profile.id)) throw Error("Invalid profile ID");
    ids.add(profile.id);
    if (lastConnectedAt !== undefined && (typeof lastConnectedAt !== "string" ||
        new Date(lastConnectedAt).toISOString() !== lastConnectedAt)) throw Error("Invalid connection time");
    return { ...profile, id: profile.id, ...(lastConnectedAt !== undefined && { lastConnectedAt }) };
  });
  const legacy = saved.find(profile => profile.id === "local");
  if (legacy) {
    let id = "ssh-local";
    let suffix = 0;
    while (ids.has(id)) id = "ssh-local-" + ++suffix;
    legacy.id = id;
    if (activeProfileId === "local") return { version: 1, profiles: saved, activeProfileId: id };
  }
  if (activeProfileId !== "local" && activeProfileId !== null && (typeof activeProfileId !== "string" || !ids.has(activeProfileId))) throw Error("Invalid active control profile");
  return { version: 1, profiles: saved, activeProfileId };
}

export class ControlProfiles {
  private file: ProfileFile = { version: 1, activeProfileId: null, profiles: [] };
  private readonly path: string;
  private warning?: string;

  constructor(userData: string, private readonly env: NodeJS.ProcessEnv = process.env) {
    this.path = join(userData, "control-profiles.json");
    try {
      this.file = parseFile(readFileSync(this.path, "utf8"));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") this.warning = "Saved connections could not be read. Save a connection to restore the file.";
    }
  }

  getState(): ControlState {
    const { profiles, activeProfileId } = this.file;
    const active: ControlTarget | undefined = activeProfileId === "local"
      ? { kind: "local", id: "local", name: "This machine", host: hostname() }
      : profiles.find(profile => profile.id === activeProfileId);
    let connection: ReturnType<typeof resolveControlTarget>;
    let warning = this.warning;
    try {
      connection = resolveControlTarget(this.env, active);
    } catch {
      connection = { target: null, override: "TROUPE_CONTROL_HOST" };
      warning = "TROUPE_CONTROL_HOST is invalid. Correct the SSH destination and restart Troupe.";
    }
    const { target, override } = connection;
    const scope = createHash("sha256").update(target?.kind === "local" ? "local" : JSON.stringify([override, this.env.TROUPE_CONTROL_COMMAND,
      target?.id, target?.host, target?.user, target?.port, target?.proxyJump])).digest("hex");
    return { profiles, activeProfileId, target, override, scope, warning };
  }

  private write(file: ProfileFile): void {
    const temp = this.path + "." + randomUUID() + ".tmp";
    try {
      writeFileSync(temp, JSON.stringify(file), { mode: 0o600, flag: "wx" });
      renameSync(temp, this.path);
    } catch {
      rmSync(temp, { force: true });
      throw Error("Could not save control connections.");
    }
    this.file = file;
    this.warning = undefined;
  }

  requireWritable(): void {
    if (this.env.TROUPE_CONTROL_COMMAND || this.env.TROUPE_CONTROL_HOST) throw Error("An environment variable controls this connection.");
  }

  private getProfile(id: unknown): ControlProfile {
    const profile = this.file.profiles.find(profile => profile.id === id);
    if (!profile) throw Error("Unknown control profile");
    return profile;
  }

  saveProfile(raw: unknown): ControlState {
    this.requireWritable();
    const input = validateProfileInput(raw);
    const old = input.id ? this.getProfile(input.id) : undefined;
    const updated: ControlProfile = { ...input, id: input.id ?? randomUUID() };
    if (old?.lastConnectedAt && old.host === input.host && old.port === input.port &&
        old.user === input.user && old.proxyJump === input.proxyJump) updated.lastConnectedAt = old.lastConnectedAt;
    const profiles = old
      ? this.file.profiles.map(profile => profile.id === old.id ? updated : profile)
      : [...this.file.profiles, updated];
    this.write({ version: 1, profiles, activeProfileId: updated.id });
    return this.getState();
  }

  selectLocal(): ControlState {
    this.requireWritable();
    this.write({ ...this.file, activeProfileId: "local" });
    return this.getState();
  }

  selectProfile(id: unknown): ControlState {
    this.requireWritable();
    const { id: activeProfileId } = this.getProfile(id);
    this.write({ ...this.file, activeProfileId });
    return this.getState();
  }

  deleteProfile(id: unknown): ControlState {
    this.requireWritable();
    this.getProfile(id);
    const profiles = this.file.profiles.filter(profile => profile.id !== id);
    this.write({ version: 1, profiles, activeProfileId: this.file.activeProfileId === id ? null : this.file.activeProfileId });
    return this.getState();
  }

  markConnected(): void {
    if (!this.file.activeProfileId || this.file.activeProfileId === "local" || this.env.TROUPE_CONTROL_HOST || this.env.TROUPE_CONTROL_COMMAND) return;
    const profiles = this.file.profiles.map(profile => profile.id === this.file.activeProfileId
      ? { ...profile, lastConnectedAt: new Date().toISOString() } : profile);
    try {
      this.write({ ...this.file, profiles });
    } catch {
      this.warning = "Could not save the last connection time.";
    }
  }
}

export function readLocalSshHosts(path = join(homedir(), ".ssh", "config")): LocalSshHost[] {
  let content: string;
  try {
    content = readFileSync(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
    throw Error("Could not read the local SSH configuration.");
  }

  const hosts = new Map<string, LocalSshHost>();
  let active: LocalSshHost[] = [];
  for (const line of content.split(/\r?\n/)) {
    const directive = /^\s*([a-z]+)(?:\s*=\s*|\s+)(.*)$/i.exec(line);
    if (!directive) continue;
    const key = directive[1].toLowerCase();
    if (key === "match") { active = []; continue; }
    if (!["host", "hostname", "user", "port", "proxyjump"].includes(key)) continue;
    const tokens = directive[2].split("#")[0].trim().split(/\s+/).map(token => token.replace(/^"([^"]+)"$/, "$1"));
    if (key === "host") {
      active = [];
      for (const alias of tokens) {
        try { checkSshHost(alias); } catch { continue; }
        const host = hosts.get(alias) ?? { host: alias };
        hosts.set(alias, host);
        active.push(host);
      }
      continue;
    }
    if (tokens.length !== 1) continue;
    const value = tokens[0];
    try {
      for (const host of active) {
        if (key === "hostname") host.hostname ??= checkSshHost(value);
        if (key === "user") host.user ??= checkSshUser(value);
        if (key === "port" && /^\d+$/.test(value)) host.port ??= checkSshPort(Number(value));
        if (key === "proxyjump") host.proxyJump ??= checkProxyJump(value);
      }
    } catch {
      continue;
    }
  }
  return [...hosts.values()];
}
