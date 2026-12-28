import { useEffect, useMemo, useState } from "react";
import type { ControlClient } from "./control-client";
import type { ConversationSuggestions, Session, SkillSuggestion, Snapshot } from "./generated/contract";
import { findMachine } from "./machine-label";
import { isGitProject } from "./workspace-sidebar";

export type { ConversationSuggestions } from "./generated/contract";

export interface LocalConversationSuggestions extends ConversationSuggestions {
  configAction?: "init" | "update";
}

const commandNames = {
  claude: ["compact", "clear", "context", "review", "init", "cost", "help"],
  codex: ["compact", "clear", "review", "init", "status", "diff", "help"],
  agy: ["compact", "plan", "grill-me", "boost", "goal", "learn", "teamwork", "browser", "schedule"],
} as const;

const descriptions = {
  compact: "Summarize the conversation to free up context.",
  clear: "Clear the current conversation.",
  context: "Show current context usage.",
  review: "Review code changes.",
  cost: "Show session costs and token usage.",
  help: "Show available commands.",
  status: "Show session status and usage.",
  diff: "Show changes in the working tree.",
  plan: "Plan the work before making changes.",
  "grill-me": "Ask clarifying questions about an idea.",
  boost: "Enable boost mode.",
  goal: "Set a goal for the agent.",
  learn: "Capture lessons from the conversation.",
  teamwork: "Coordinate work across agents.",
  browser: "Work with a browser.",
  schedule: "Schedule a task.",
};

export function localConversationSuggestions(snapshot: Snapshot, session: Session, managerModelId?: string,
  controlMachineId?: string | null): LocalConversationSuggestions {
  const cli = snapshot.cliProfiles.find(profile => profile.id === managerModelId)?.config.cli ?? session.cliSessions.at(-1)?.cli;
  const commands = cli ? commandNames[cli].map(name => ({
    name, description: name === "init" ? `Create project instructions for ${cli === "codex" ? "Codex" : "Claude"}.` : descriptions[name],
  })) : [];
  const manager = snapshot.managers.find(item => item.id === session.managerId);
  const project = snapshot.projects.find(item => item.id === manager?.projectId);
  const worktree = snapshot.worktrees.find(item => item.id === session.worktreeId);
  const machineId = session.managerTerminal?.machineId ?? session.managerMachineId ?? worktree?.primaryMachineId ?? project?.config.primaryMachineId;
  const machine = machineId ? findMachine(snapshot.machines, machineId) : undefined;
  const profile = snapshot.machineProfiles.find(item => item.id === machine?.config.profileId);
  const allSkills = !machine && !!machineId && machineId === controlMachineId;
  const skills = new Map<string, SkillSuggestion>();
  for (const pack of snapshot.skillPacks) {
    const packName = pack.config.name.trim();
    const selected = new Set(profile?.config.skills.filter(item => item.packId === pack.id).map(item => item.skill));
    for (const skill of pack.skills) {
      if (skill.enabled && skill.conflict == null && (allSkills || selected.has(skill.name))) {
        skills.set(skill.name, {
          name: skill.name,
          description: "",
          source: "pack",
          ...(packName ? { packName } : {}),
        });
      }
    }
  }
  const result: LocalConversationSuggestions = { cli, commands, skills: [...skills.values()].sort((a, b) => a.name.localeCompare(b.name)) };
  if (project && isGitProject(project) && snapshot.builtInGuides?.some(guide => guide.topic === "troupe-config")) {
    result.configAction = project.repoConfigMode === "repo" ? "update" : "init";
  }
  return result;
}

function mergeSuggestions(local: ConversationSuggestions, remote: ConversationSuggestions): ConversationSuggestions {
  const commands = new Map(remote.commands.map(command => [command.name, command]));
  const localPackNames = new Map<string, string>();
  const remotePackNames = new Map<string, string>();
  const byName = new Map<string, SkillSuggestion[]>();
  const addSkill = (skill: SkillSuggestion, packNames: Map<string, string>) => {
    if (skill.source === "pack") {
      const packName = skill.packName?.trim();
      if (packName && !packNames.has(skill.name)) packNames.set(skill.name, packName);
    }
    const matches = byName.get(skill.name);
    if (matches) matches.push(skill);
    else byName.set(skill.name, [skill]);
  };
  for (const skill of remote.skills) addSkill(skill, remotePackNames);
  for (const skill of local.skills) {
    if (skill.source === "pack") addSkill(skill, localPackNames);
  }
  const precedence = { project: 3, pack: 2, user: 1 };
  const skills = [...byName.values()].map(matches => {
    matches.sort((a, b) => precedence[b.source] - precedence[a.source] || a.description.localeCompare(b.description));
    const description = matches.find(skill => skill.description.trim())?.description ?? "";
    const best = matches[0];
    const packName = best.source === "pack"
      ? (localPackNames.get(best.name) ?? remotePackNames.get(best.name))
      : undefined;
    return {
      name: best.name,
      description,
      source: best.source,
      ...(packName ? { packName } : {}),
    };
  });
  return { cli: remote.cli ?? local.cli, commands: [...commands.values()], skills };
}

interface Discovery {
  client: ControlClient;
  sessionId: string;
  managerModelId?: string;
  cli: ConversationSuggestions["cli"];
  suggestions?: ConversationSuggestions;
  loadedAt?: number;
  pending?: Promise<void>;
}

const refreshInterval = 15_000;

export function useConversationSuggestions(client: ControlClient, sessionId: string, managerModelId: string | undefined,
  local: ConversationSuggestions, open: boolean) {
  const discovery = useMemo<Discovery>(() => ({ client, sessionId, managerModelId, cli: local.cli }),
    [client, sessionId, managerModelId, local.cli]);
  const request = useMemo(() => {
    const fresh = discovery.loadedAt != null && Date.now() - discovery.loadedAt < refreshInterval;
    return open && !fresh ? { sessionId: discovery.sessionId } : null;
  }, [discovery, open]);
  const [completed, setCompleted] = useState<typeof request>(null);
  useEffect(() => {
    if (!request) return;
    let active = true;
    discovery.pending ??= discovery.client.call("conversation.suggestions", request).then(result => {
      discovery.suggestions = result;
      discovery.loadedAt = Date.now();
    }, () => {}).finally(() => { discovery.pending = undefined; });
    void discovery.pending.then(() => { if (active) setCompleted(request); });
    return () => { active = false; };
  }, [discovery, request]);
  const remote = discovery.suggestions;
  const suggestions = useMemo(() => remote ? mergeSuggestions(local, remote) : local, [local, remote]);
  return { suggestions, loading: request != null && completed !== request };
}
