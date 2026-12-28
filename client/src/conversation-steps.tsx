import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Icon, type IconName } from "./icons";
import type { ConversationContent, ToolKind } from "./generated/contract";

export type StepPart = Extract<ConversationContent, { stepId: string }>;
type Command = Extract<StepPart, { kind: "command" }>;
type Kind = ToolKind | "thought";

const tools: Record<Kind, { active: string; past: string; icon: IconName }> = {
  thought: { active: "Thinking", past: "Thought", icon: "lightbulb" },
  read: { active: "Reading", past: "Read", icon: "file" },
  edit: { active: "Editing", past: "Edited", icon: "edit" },
  search: { active: "Searching for", past: "Ran", icon: "search" },
  command: { active: "Running", past: "Ran", icon: "terminal" },
  web: { active: "Browsing", past: "Browsed", icon: "globe" },
  subagent: { active: "Delegating", past: "Delegated", icon: "users" },
  plan: { active: "Planning", past: "Updated", icon: "list" },
  mcp: { active: "Calling", past: "Made", icon: "plug" },
  other: { active: "Using", past: "Used", icon: "settings" },
};

export function StepIcon({ kind }: { kind: Kind }) {
  return <Icon className="step-icon" name={tools[kind].icon} size={16} />;
}

export function Chevron() {
  return <Icon className="step-chevron" name="chevron-right" size={14} />;
}

function latest(step: StepPart[]) {
  return step.at(-1)!;
}

const legacyKinds: Record<string, ToolKind> = {
  Read: "read", read_file: "read", view_file: "read", list_dir: "read",
  Edit: "edit", Write: "edit", apply_patch: "edit", write_to_file: "edit",
  Grep: "search", Glob: "search", grep_search: "search", find_by_name: "search",
  WebFetch: "web", WebSearch: "web", search_web: "web", read_url_content: "web",
  Agent: "subagent", Task: "subagent", spawn_agent: "subagent",
  TodoWrite: "plan", update_plan: "plan", EnterPlanMode: "plan",
};

function kindOf(part: Command): ToolKind {
  if (part.toolKind) return part.toolKind;
  const name = part.toolName ?? part.command.trim().split(/\s+/, 1)[0];
  if (/^mcp[._]/i.test(name)) return "mcp";
  return Object.hasOwn(legacyKinds, name) ? legacyKinds[name] : "command";
}

function briefTarget(command: Command) {
  const kind = kindOf(command);
  let target = (command.target?.trim() || command.command.trim()).split("\n", 1)[0];
  if (!command.target && kind !== "command") {
    const separator = target.indexOf(" ");
    if (separator !== -1) target = target.slice(separator + 1).trimStart();
  }
  if ((kind === "read" || kind === "edit") && /^(?:\/|[a-z]:[\\/])/i.test(target)) {
    const segments = target.split(/[\\/]/).filter(Boolean);
    if (segments.length > 3) return "…/" + segments.slice(-3).join("/");
  }
  return target;
}

function stateOf(part: Command) {
  if (part.notExecuted) return "Not executed";
  if (part.failed) return "Failed";
  if (part.interrupted) return "Interrupted";
  if (part.background) return "Running in background";
  return part.running ? "Running" : "";
}

export function currentAction(steps: StepPart[][]) {
  const parts = steps.map(latest);
  const running = parts.filter((part): part is Command => part.kind === "command" && part.running === true).at(-1);
  if (running) {
    const kind = kindOf(running);
    return { kind, label: [tools[kind].active, briefTarget(running)].filter(Boolean).join(" "), active: running };
  }
  const pending = parts.filter(part => part.kind === "subagent").at(-1);
  if (pending) {
    const target = pending.text.trim().split("\n", 1)[0];
    return { kind: "subagent" as const, label: target ? "Delegating " + target : "Running subagent", active: pending };
  }
  const last = parts.at(-1);
  return { kind: "thought" as const, label: last?.kind === "progress" ? "Updating progress" : "Thinking",
    active: last?.kind === "thought" || last?.kind === "progress" ? last : undefined };
}

function toolTimes(part: Command) {
  const start = Date.parse(part.startedAt ?? ""), finish = Date.parse(part.finishedAt ?? "");
  return Number.isFinite(start) && Number.isFinite(finish) && finish >= start ? { start, finish } : undefined;
}

function Output({ part }: { part: Extract<StepPart, { head: string }> }) {
  const empty = part.kind === "command" && (part.interrupted || part.notExecuted || part.background || part.running);
  return <>{(part.head || !empty) && <pre>{part.head || "(no output)"}</pre>}
    {part.truncated && <><p className="conversation-omitted">Omitted ~{Math.max(1, Math.round(part.omittedBytes / 1024))} KB</p><pre>{part.tail}</pre></>}</>;
}

function StepRow({ command }: { command: Command }) {
  const [open, setOpen] = useState(false);
  const detail = useId();
  const kind = kindOf(command);
  const state = stateOf(command);
  const times = toolTimes(command);
  const target = briefTarget(command);
  let label = tools[kind].past;
  if (command.running) label = tools[kind].active;
  else if (kind === "search") label = "Searched for";
  else if (kind === "mcp") label = "Called";
  return <li className="conversation-step"><button type="button" aria-expanded={open} aria-controls={detail} onClick={() => setOpen(!open)}>
    <StepIcon kind={kind} /><span className="step-label">{label}{target && <> <code title={target}>{target}</code></>}</span>
    {times && <span className="step-duration">{duration(times.finish - times.start)}</span>}
    {command.running && !times && Number.isFinite(Date.parse(command.startedAt ?? "")) &&
      <span className="step-duration"><ElapsedTime startedAt={command.startedAt} /></span>}
    {state && <span className="step-state" data-state={state}>{state}</span>}<Chevron />
  </button>{open && <div className="step-detail" id={detail}>
    <pre>{command.command}</pre>{command.target && !command.command.includes(command.target) && <pre>{command.target}</pre>}
    <Output part={command} />
  </div>}</li>;
}

function StepList({ commands, id, live }: { commands: Command[]; id: string; live: boolean }) {
  const panel = useRef<HTMLOListElement>(null);
  const follow = useRef<boolean | null>(null);
  useLayoutEffect(() => {
    const list = panel.current;
    if (!list) return;
    follow.current ??= live || list.scrollHeight - list.clientHeight <= 16;
    if (follow.current) list.scrollTop = list.scrollHeight;
  }, [commands, live]);
  return <ol className="step-list" id={id} aria-label="Conversation steps" ref={panel} onScroll={event => {
    const list = event.currentTarget;
    follow.current = list.scrollHeight - list.clientHeight - list.scrollTop <= 16;
  }}>{commands.map(command => <StepRow key={command.stepId} command={command} />)}</ol>;
}

export function duration(milliseconds: number) {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  if (seconds < 60) return seconds + "s";
  const minutes = Math.floor(seconds / 60);
  return minutes < 60 ? minutes + "m " + String(seconds % 60).padStart(2, "0") + "s" : Math.floor(minutes / 60) + "h " + String(minutes % 60).padStart(2, "0") + "m";
}

export function ElapsedTime({ startedAt }: { startedAt?: string | null }) {
  const [now, setNow] = useState(Date.now);
  const [fallback] = useState(Date.now);
  const start = Date.parse(startedAt ?? "");
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(tick);
  }, []);
  return <>{duration(now - (Number.isFinite(start) ? start : fallback))}</>;
}

function countLabel(count: number, noun: string) {
  return count + " " + noun + (count === 1 ? "" : "s");
}

function CommandBadges({ commands }: { commands: Command[] }) {
  let failed = 0, interrupted = 0;
  for (const command of commands) {
    const state = stateOf(command);
    if (state === "Failed" || state === "Not executed") failed++;
    else if (state === "Interrupted") interrupted++;
  }
  return <>{failed > 0 && <span className="step-state" data-state="Failed">{failed} failed</span>}
    {interrupted > 0 && <span className="step-state" data-state="Interrupted">{interrupted} interrupted</span>}</>;
}

export function StepSummary({ steps }: { steps: StepPart[][] }) {
  const parts = steps.map(latest);
  const commands = parts.filter(part => part.kind === "command");
  const thoughts = parts.filter(part => part.kind === "thought").length;
  const updates = parts.filter(part => part.kind === "progress").length;
  const agents = parts.filter(part => part.kind === "subagent" || part.kind === "subagentResult").length;
  const summary = [
    thoughts && (thoughts === 1 ? "Thought" : countLabel(thoughts, "thought")),
    updates && countLabel(updates, "update"),
    commands.length && "Ran " + countLabel(commands.length, "command"),
    agents && countLabel(agents, "subagent"),
  ].filter(Boolean).join(" · ");
  return <><span className="step-summary">{summary}</span><CommandBadges commands={commands} /></>;
}

function CommandSummary({ commands }: { commands: Command[] }) {
  let start = Infinity, finish = -Infinity;
  for (const command of commands) {
    const times = toolTimes(command);
    if (times) {
      start = Math.min(start, times.start);
      finish = Math.max(finish, times.finish);
    }
  }
  const running = commands.find(command => command.running && Number.isFinite(Date.parse(command.startedAt ?? "")));
  return <><StepIcon kind="command" />Ran {countLabel(commands.length, "command")}
    {running ? <span className="step-duration"><ElapsedTime startedAt={running.startedAt} /></span>
      : finish >= start && <span className="step-duration">{duration(finish - start)}</span>}
    <CommandBadges commands={commands} /></>;
}

function TraceNode({ group, active, live }: { group: StepPart[][]; active: boolean; live: boolean }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const first = group[0][0];
  const last = latest(group[0]);
  const commands = group.map(latest).filter(part => part.kind === "command");
  const report = last.kind === "subagentResult" ? last : undefined;
  return <li className="trace-node" data-kind={first.kind}>
    <span className={active ? "trace-dot reply-pulse" : "trace-dot"} aria-hidden="true" />
    {first.kind === "progress" ? <div className="trace-update">
      <span>Progress update</span>
      {group[0].map((part, index) => part.kind === "progress" && <p key={index}>{part.text}</p>)}
    </div> : <>
      <button type="button" aria-controls={id} aria-expanded={open} onClick={() => setOpen(!open)}>
        {first.kind === "thought" && <><StepIcon kind="thought" />Thought</>}
        {first.kind === "command" && <CommandSummary commands={commands} />}
        {first.kind === "subagent" && <><StepIcon kind="subagent" />
          <span className="step-label">Subagent <strong title={first.text}>{first.text.split("\n", 1)[0]}</strong></span>
          {report?.durationMs != null && <span className="step-duration">{duration(report.durationMs)}</span>}
          {report ? <span className="badge badge-violet">View report</span> : live && <span className="badge badge-blue">Running</span>}
        </>}
        <Chevron />
      </button>
      {open && (first.kind === "command" ? <StepList commands={commands} live={live} id={id} /> :
        <div className="step-detail" id={id}>
          {group[0].map((part, index) => "text" in part && <p key={index}>{part.text}</p>)}
          {report && <Output part={report} />}
        </div>)}
    </>}
  </li>;
}

export function TraceRail({ steps, id, live = false }: { steps: StepPart[][]; id: string; live?: boolean }) {
  const groups: StepPart[][][] = [];
  for (const step of steps) {
    const previous = groups.at(-1);
    if (step[0].kind === "command" && previous?.[0][0].kind === "command") previous.push(step);
    else groups.push([step]);
  }
  const active = live && currentAction(steps).active;
  return <ol className="trace-rail" id={id} aria-label="Manager work trace">
    {groups.map((group, index) => <TraceNode key={group[0][0].kind === "progress" ? "progress:" + index : group[0][0].kind + ":" + group[0][0].stepId} group={group} live={live}
      active={group.some(step => latest(step) === active)} />)}
  </ol>;
}

export function FlowSteps({ steps, durationMs }: { steps: StepPart[][]; durationMs?: number }) {
  const [open, setOpen] = useState(false);
  const panel = useId();
  return <div className="conversation-steps"><button type="button" aria-expanded={open} aria-controls={panel} onClick={() => setOpen(!open)}>
    <Icon name="layers" size={14} />
    {durationMs != null && <><strong>Worked for {duration(durationMs)}</strong>{" · "}</>}
    <StepSummary steps={steps} />
    <Chevron /></button>{open && <TraceRail steps={steps} id={panel} />}</div>;
}
