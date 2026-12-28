import type { Cli, ConversationSuggestions, FileSuggestion, SkillSuggestionSource } from "./generated/contract";

interface TriggerToken<Kind extends string> {
  kind: Kind;
  query: string;
  rangeStart: number;
  rangeEnd: number;
  atPromptStart: boolean;
}

export type ComposerTrigger = TriggerToken<"slash"> | TriggerToken<"skill"> | TriggerToken<"file">;

export interface Suggestion {
  kind: "command" | "skill";
  name: string;
  description: string;
  source: "builtIn" | SkillSuggestionSource;
  packName?: string;
}

export function detectComposerTrigger(text: string, start: number, end: number): ComposerTrigger | null {
  if (start !== end || !Number.isInteger(start) || start < 0 || start > text.length) return null;
  const token = /(?:^|\s)([/$@][^\s]*)$/u.exec(text.slice(0, start))?.[1];
  if (!token) return null;
  const rest = /^\S*/u.exec(text.slice(start))![0];
  const body = token.slice(1) + rest;
  const kind = token.startsWith("@") ? "file" : token.startsWith("/") ? "slash" : "skill";
  if (kind !== "file" && (/[/\\]/u.test(body) || (kind === "skill" && /^\d/u.test(body)))) return null;
  const rangeStart = start - token.length;
  return { kind, query: token.slice(1), rangeStart, rangeEnd: start, atPromptStart: !text.slice(0, rangeStart).trim() };
}

function subsequence(text: string, query: string) {
  let offset = 0;
  for (const letter of query) {
    const found = text.indexOf(letter, offset);
    if (found < 0) return false;
    offset = found + letter.length;
  }
  return true;
}

function wordBoundaryMatch(raw: string, lower: string, query: string): boolean {
  const boundaries = raw.matchAll(/(?<=[^\p{L}\p{N}])|(?<=\p{Ll})(?=\p{Lu})/gu);
  for (const boundary of boundaries) {
    if (lower.startsWith(query, boundary.index)) return true;
  }
  return false;
}

export function searchRelevance(
  suggestion: Pick<Suggestion, "name" | "description" | "packName">,
  query: string,
) {
  const name = suggestion.name.toLowerCase();
  if (name === query) return 0;
  if (name.startsWith(query)) return 1;
  if (wordBoundaryMatch(suggestion.name, name, query)) return 2;
  if (name.includes(query)) return 3;
  const rawPack = suggestion.packName?.trim() ?? "";
  const pack = rawPack.toLowerCase();
  if (pack) {
    if (pack === query) return 4;
    if (pack.startsWith(query)) return 5;
    if (wordBoundaryMatch(rawPack, pack, query)) return 6;
    if (pack.includes(query)) return 7;
  }
  const description = suggestion.description.toLowerCase();
  if (description.includes(query)) return 8;
  if (subsequence(name, query)) return 9;
  if (pack && subsequence(pack, query)) return 10;
  if (subsequence(description, query)) return 11;
  return Infinity;
}

function ranked(group: Suggestion[], query: string) {
  if (!query) return group;
  return group.map(suggestion => ({ suggestion, score: searchRelevance(suggestion, query) }))
    .filter(match => Number.isFinite(match.score))
    .sort((a, b) => a.score - b.score)
    .map(match => match.suggestion);
}

export function orderedSuggestionGroups(
  trigger: Extract<ComposerTrigger, { kind: "slash" | "skill" }>, suggestions: ConversationSuggestions,
  configAction?: "init" | "update",
): { label: "Commands" | "Skills"; rows: Suggestion[] }[] {
  const commands: Suggestion[] = trigger.kind === "slash" && trigger.atPromptStart
    ? suggestions.commands.map(command => ({ ...command, kind: "command", source: "builtIn" }))
    : [];
  const offerConfig = trigger.atPromptStart && configAction;
  const skills: Suggestion[] = suggestions.skills.filter(skill => !offerConfig || skill.name !== "troupe-config").map(skill => {
    const packName = skill.source === "pack" ? skill.packName?.trim() : undefined;
    return {
      kind: "skill",
      name: skill.name,
      description: skill.description,
      source: skill.source,
      ...(packName ? { packName } : {}),
    };
  });
  if (offerConfig) {
    skills.push({
      kind: "skill", source: "builtIn", name: `troupe-config ${configAction}`,
      description: configAction === "init" ? "Prepare an initial .troupe/ pull request." : "Prepare a pull request for .troupe/ changes.",
    });
  }
  const query = trigger.query.toLowerCase();
  const groups = [
    { label: "Commands" as const, rows: ranked(commands, query) },
    { label: "Skills" as const, rows: ranked(skills, query) },
  ].filter(group => group.rows.length > 0);
  return query ? groups.sort((a, b) => searchRelevance(a.rows[0], query) - searchRelevance(b.rows[0], query)) : groups;
}

export function insertionPrefix(kind: Suggestion["kind"], cli?: Cli | null): "/" | "$" {
  return kind === "skill" && cli === "codex" ? "$" : "/";
}

export function formatFileMention(path: string) {
  return "@" + (/[\s"]/u.test(path) ? JSON.stringify(path) : path);
}

export function insertSuggestion(text: string, trigger: ComposerTrigger, suggestion: Suggestion | FileSuggestion, cli?: Cli | null): { text: string; caret: number } {
  const token = "path" in suggestion
    ? formatFileMention(suggestion.path)
    : insertionPrefix(suggestion.kind, cli) + suggestion.name;
  const before = text.slice(0, trigger.rangeStart) + token;
  const after = text.slice(trigger.rangeEnd);
  return { text: before + (after.startsWith(" ") ? "" : " ") + after, caret: before.length + 1 };
}
