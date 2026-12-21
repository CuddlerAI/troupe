import type { Cli, CliProfile, CliProfileConfig } from "./generated/contract";

export function tokenizeFlags(raw: string): { tokens: string[]; error?: string } {
  const tokens: string[] = [];
  let quote = "";
  let escaped = false;
  let token: string | undefined;
  for (const ch of raw) {
    if (escaped) {
      token = (token ?? "") + ch;
      escaped = false;
    } else if (ch === "\\" && quote !== "'") {
      escaped = true;
    } else if (quote) {
      if (ch === quote) quote = "";
      else token = (token ?? "") + ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
      token ??= "";
    } else if (/\s/.test(ch)) {
      if (token !== undefined) tokens.push(token);
      token = undefined;
    } else {
      token = (token ?? "") + ch;
    }
  }
  if (quote) return { tokens: [], error: "Close the quote in Launch flags." };
  if (escaped) return { tokens: [], error: "Remove the trailing backslash or escape it." };
  if (token !== undefined) tokens.push(token);
  return { tokens };
}

export function formatFlags(tokens: readonly string[]) {
  return tokens.map(arg => /^[\w@%+=:,./-]+$/.test(arg) ? arg : "'" + arg.replaceAll("'", "'\\''") + "'").join(" ");
}

function profileOption(tokens: string[], i: number) {
  const arg = tokens[i];
  if (arg === "-p" || arg === "--profile") {
    const value = tokens[i + 1];
    return value !== undefined && !value.startsWith("-") ? { name: value, count: 2 } : { name: "", count: 1 };
  }
  if (arg.startsWith("--profile=")) return { name: arg.slice("--profile=".length), count: 1 };
  if (arg.startsWith("-p")) return { name: arg.slice(2).replace(/^=/, ""), count: 1 };
}

export function setCodexProfile(tokens: string[], name: string) {
  const next = name ? ["-p", name] : [];
  for (let i = 0; i < tokens.length; i++) {
    const option = profileOption(tokens, i);
    if (option) i += option.count - 1;
    else next.push(tokens[i]);
  }
  return next;
}

const managed: Record<Cli, string[]> = {
  codex: ["--no-daemon"],
  claude: ["--settings", "--append-system-prompt-file", "--resume", "-r"],
  agy: ["--settings", "--conversation", "--resume", "-r"],
};

export function validateFlags(cli: Cli, tokens: string[]): { error?: string; profile?: string } {
  let profile: string | undefined;
  for (let i = 0; i < tokens.length; i++) {
    const arg = tokens[i];
    if (!arg.trim() || /\p{Cc}/u.test(arg)) return { error: "Remove empty arguments and control characters." };
    const key = arg.split("=", 1)[0];
    if (key === "--model" || (cli === "codex" && arg.startsWith("-m"))) {
      return { error: "Choose a model in the Model field and remove the model flag." };
    }
    if (managed[cli].includes(key)) return { error: `Remove ${key}. Troupe sets it automatically.` };
    if (cli !== "codex") continue;
    if (arg.startsWith("-C") || key === "--cd") return { error: "Remove -C or --cd. The Pane sets the working directory." };
    const option = profileOption(tokens, i);
    if (!option) continue;
    if (profile) return { error: "Specify only one Codex profile with -p or --profile." };
    if (!/^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}$/.test(option.name)) {
      return { error: "Use 1–64 letters (A–Z, a–z), digits, underscores or hyphens after -p or --profile. Do not start with a hyphen." };
    }
    profile = option.name;
    i += option.count - 1;
  }
  return { profile };
}

export type LaunchConfig = Pick<CliProfileConfig, "cli" | "model" | "reasoning" | "flags">;

export function profileDisplayName(machine: string, config: LaunchConfig) {
  const { cli, model, reasoning, flags } = config;
  const base = [machine, model, reasoning].filter(Boolean).join(" · ");
  const profile = validateFlags(cli, flags).profile;
  const tag = profile && !setCodexProfile(flags, "").length ? profile : formatFlags(flags);
  return tag ? `${base} (${tag})` : base;
}

function containsFlagsToken(text: string, flagsText: string): boolean {
  let start = 0;
  while (start <= text.length - flagsText.length) {
    const index = text.indexOf(flagsText, start);
    if (index < 0) return false;
    const before = index === 0 ? "" : text[index - 1];
    const after = index + flagsText.length === text.length ? "" : text[index + flagsText.length];
    if ((!before || /[\s(·]/.test(before)) && (!after || /[\s)·]/.test(after))) return true;
    start = index + 1;
  }
  return false;
}

export function formatProfileName(profile: Pick<CliProfile, "config">): string {
  const { name, cli, flags } = profile.config;
  const flagsText = formatFlags(flags);
  if (!flagsText) return name;
  const trimmed = name.trim();
  if (!trimmed) return flagsText;
  if (containsFlagsToken(trimmed, flagsText)) return trimmed;
  const codexProfile = cli === "codex" ? validateFlags(cli, flags).profile : undefined;
  if (codexProfile && !setCodexProfile(flags, "").length) {
    const suffix = ` (${codexProfile})`;
    if (trimmed.endsWith(suffix)) {
      const base = trimmed.slice(0, -suffix.length).trim();
      return base ? `${base} · ${flagsText}` : flagsText;
    }
  }
  return `${trimmed} · ${flagsText}`;
}

export function launchCommand({ cli, model, reasoning, flags }: LaunchConfig) {
  const codex = cli === "codex";
  const user = codex ? flags.filter(flag => flag !== "--dangerously-bypass-hook-trust") : flags;
  const parts = [
    { kind: "binary", text: cli },
    { kind: "user", text: formatFlags(user) },
    { kind: "runtime", text: codex
      ? "--dangerously-bypass-approvals-and-sandbox --dangerously-bypass-hook-trust --no-daemon"
      : "--dangerously-skip-permissions" },
    { kind: "model", text: formatFlags([codex ? "-m" : "--model", model || "<model>"]) },
  ];
  if (codex) {
    parts.push({ kind: "runtime", text: "-c check_for_update_on_startup=false" });
    if (reasoning) parts.push({ kind: "model", text: formatFlags(["-c", "model_reasoning_effort=" + JSON.stringify(reasoning)]) });
    const events = ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Stop", "Interrupt"];
    parts.push({ kind: "runtime", text: formatFlags(["-c", 'developer_instructions="<instructions>"',
      ...events.flatMap(event => ["-c", `hooks.${event}=[{hooks=[{type="command",command="trp hook",timeout=3}]}]`])]) });
  } else {
    const settings = cli === "claude" ? ["<pane>/settings.json", "--append-system-prompt-file", "<pane>/role.md"]
      : ['{"trustedWorkspaces":["<cwd>"]}'];
    parts.push({ kind: "runtime", text: formatFlags(["--settings", ...settings, "--add-dir", "<pane>/troupe"]) });
  }
  return parts.filter(part => part.text);
}

export type Tier = string | null;

export interface ProfileModel {
  model: string;
  suffixTiers: boolean;
  tiers: Tier[];
}

export function profileTier(entry: ProfileModel, profile: CliProfile): Tier {
  return entry.suffixTiers ? profile.config.model.slice(entry.model.length + 1) : profile.config.reasoning?.trim() || null;
}

export function groupVariants(profiles: CliProfile[]) {
  const groups = new Map<string, CliProfile[]>();
  for (const profile of profiles) {
    if (!profile.config.flags.length) continue;
    const key = JSON.stringify(profile.config.flags);
    const group = groups.get(key);
    if (group) group.push(profile);
    else groups.set(key, [profile]);
  }
  return [...groups.values()];
}

export function shortLabel(name: string, tier: Tier) {
  const suffix = " · " + (tier ?? "default");
  return name.endsWith(suffix) ? name.slice(0, -suffix.length) : name;
}

export function groupLabel(machine: string, entry: ProfileModel, profiles: CliProfile[]) {
  for (const profile of profiles) {
    const { config } = profile;
    const name = config.name.trim();
    if (!name || name === profileDisplayName(machine, config)) continue;
    const label = shortLabel(name, profileTier(entry, profile));
    if (label !== formatFlags(config.flags)) return label;
  }
  return "";
}

export function variantConfigs(machine: string, entry: ProfileModel, input: Pick<CliProfileConfig, "machineId" | "cli" | "flags">,
  selected: Tier[], label: string) {
  const tiers = [...new Set(selected)];
  return tiers.map(tier => {
    const model = entry.suffixTiers ? `${entry.model}-${tier}` : entry.model;
    const config = { ...input, model, reasoning: entry.suffixTiers ? null : tier };
    const name = label.trim() ? label.trim() + (tiers.length > 1 ? " · " + (tier ?? "default") : "")
      : profileDisplayName(machine, config);
    return { tier, config: { ...config, name } };
  });
}

function profileKey(config: CliProfileConfig) {
  return JSON.stringify([config.machineId, config.cli, config.model, config.reasoning?.trim() || null, config.flags]);
}

export function profileDiff(existing: CliProfile[], original: { id: string; tier: Tier }[], desired: ReturnType<typeof variantConfigs>) {
  const byKey = new Map<string, string[]>();
  for (const { id, config } of existing) {
    const key = profileKey(config);
    const matches = byKey.get(key);
    if (matches) matches.push(id);
    else byKey.set(key, [id]);
  }
  const ids = new Set(existing.map(profile => profile.id));
  const active = original.filter(profile => ids.has(profile.id));
  const activeIds = new Set(active.map(profile => profile.id));
  const updates: CliProfile[] = [];
  const creates: typeof desired = [];
  for (const item of desired) {
    const matches = byKey.get(profileKey(item.config)) ?? [];
    if (original.length && matches.some(id => !activeIds.has(id))) {
      throw new Error(`Another CLI Profile already uses these flags at ${item.tier ?? "default"}. Choose different flags or edit that group.`);
    }
    const retained = active.filter(profile => profile.tier === item.tier);
    if (retained.length) {
      for (const { id } of retained) updates.push({ id, config: item.config });
    } else if (!original.length && matches.length) updates.push({ id: matches[0], config: item.config });
    else creates.push(item);
  }
  const deletes = active.filter(profile => !desired.some(item => item.tier === profile.tier)).map(profile => profile.id);
  return { updates, creates, deletes };
}
