import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { CliProfile, ConversationContent, ConversationEntry, Divider, Machine, Pane, Role, Terminal } from "./generated/contract";
import { MessageEntry } from "./composer-quote";
import { ProfileModelSpec } from "./model-spec";
import type { ControlClient } from "./control-client";
import { UserMessage } from "./history-attachments";
import type { ParsedFileLink } from "./file-link";
import { InlineMention, Markdown } from "./markdown";
import { TerminalLeaf, type Terminals } from "./terminal-view";

import { Chevron, currentAction, ElapsedTime, StepIcon, StepSummary, TraceRail, type StepPart } from "./conversation-steps";
export { FlowSteps } from "./conversation-steps";

type FlowItem = { key: string; entry: ConversationEntry } | { key: string; steps: StepPart[][]; durationMs?: number };
export type ReadManagerTerminal = (address: string, sessionId: string) => Promise<string>;

function byTurn(entries: ConversationEntry[]) {
  const turns = new Map<string, ConversationEntry[]>();
  const results: StepPart[] = [];
  for (const entry of entries) {
    if (entry.content.kind === "subagentResult") {
      results.push(entry.content);
      continue;
    }
    const turn = turns.get(entry.turnId);
    if (turn) turn.push(entry);
    else turns.set(entry.turnId, [entry]);
  }
  return { ordered: [...turns.values()].flat(), results };
}

function later(a: [number, number], b: [number, number]) {
  return a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]);
}

export function unansweredEntries(entries: ConversationEntry[]): Set<string> {
  const key = (entry: ConversationEntry, index: number): [number, number] => [Date.parse(entry.createdAt), index];
  let answered: [number, number] = [-Infinity, -1];
  entries.forEach((entry, index) => {
    if (entry.content.kind === "user" && later(key(entry, index), answered)) answered = key(entry, index);
  });
  return new Set(entries.filter((entry, index) => later(key(entry, index), answered)).map(entry => entry.id));
}

function groupSteps({ ordered, results }: ReturnType<typeof byTurn>): FlowItem[] {
  const items: FlowItem[] = [];
  const subagents = new Map<string, StepPart[]>();
  const commands = new Map<string, StepPart[]>();
  let turnId: string | undefined;
  let run: StepPart[][] | undefined;
  for (const entry of ordered) {
    const { content } = entry;
    const sameTurn = entry.turnId === turnId;
    if (!sameTurn) {
      turnId = entry.turnId;
      commands.clear();
    }
    if (!("stepId" in content)) {
      const previous = items.at(-1);
      if (sameTurn && run && content.kind === "prompt" && content.promptKind === "permission") {
        items.splice(items.length - 1, 0, { key: entry.id, entry });
        continue;
      }
      if (sameTurn && content.kind === "manager" && entry.replyDurationMs != null && previous && "steps" in previous) {
        previous.durationMs = entry.replyDurationMs;
      }
      run = undefined;
      items.push({ key: entry.id, entry });
      continue;
    }
    const step = content.kind === "command" ? commands.get(content.stepId)
      : content.kind === "progress" ? undefined
      : run?.find(([first]) => first.kind === content.kind && first.stepId === content.stepId);
    if (step) {
      step.push(content);
      continue;
    }
    if (!run) {
      run = [];
      items.push({ key: entry.id, steps: run });
    }
    const parts = [content];
    run.push(parts);
    if (content.kind === "command") commands.set(content.stepId, parts);
    if (content.kind === "subagent") subagents.set(content.stepId, parts);
  }
  for (const result of results) subagents.get(result.stepId)?.push(result);
  return items;
}

export function flowItems(entries: ConversationEntry[]): FlowItem[] {
  return groupSteps(byTurn(entries));
}

export function conversationFlow(entries: ConversationEntry[], replying: boolean, replyStartedAt?: string | null) {
  const grouped = byTurn(entries);
  const items = groupSteps(grouped);
  const steps: StepPart[][] = [];
  if (!replying || !entries.length) return { items, steps, compacting: false };
  const start = Date.parse(replyStartedAt ?? "");
  const active = grouped.ordered.filter(({ content, createdAt }) =>
    content.kind !== "command" || !Number.isFinite(start) || Date.parse(content.startedAt ?? createdAt) >= start);
  let turnId: string | undefined;
  for (const entry of active) {
    const { content } = entry;
    if (content.kind === "user" || content.kind === "manager" || content.kind === "prompt" || "stepId" in content) {
      turnId = entry.turnId;
    }
  }
  const turn = active.filter(entry => entry.turnId === turnId);
  const current = turn.filter(entry => !Number.isFinite(start) || Date.parse(entry.createdAt) >= start);
  const answered = current.map(entry => entry.content.kind).lastIndexOf("manager");
  const pending = current.slice(answered + 1);
  const parts = new Set(pending.map(entry => entry.content));
  const history: FlowItem[] = [];
  for (const item of items) {
    if ("entry" in item) {
      history.push(item);
    } else {
      const older = item.steps.filter(step => !parts.has(step[0]));
      steps.push(...item.steps.filter(step => parts.has(step[0])));
      if (older.length) history.push({ ...item, steps: older });
    }
  }
  const lastEntry = turn.at(-1)?.content;
  const last = current.at(-1)?.content ?? (lastEntry?.kind === "user" ? lastEntry : undefined);
  const compacting = (last?.kind === "user" && /^\/compact(?:\s|$)/i.test(last.text.trim()))
    || (last?.kind === "command" && last.running === true && /^(?:compact|context_compaction)$/i.test(last.toolName ?? ""));
  const settled = answered >= 0 && !steps.length && pending.every(entry =>
    entry.content.kind === "command" || entry.content.kind === "forwarded" || entry.content.kind === "worktreeStarted");
  return { items: history, steps, compacting, answered: settled };
}

const dividers: Record<Divider, string> = { handoff: "CLI handoff", compaction: "Context compacted", reconnect: "Reconnected", newSession: "New session" };

function Options({ options, send }: { options: string[]; send?: (text: string) => void }) {
  return <div className="conversation-options">{options.map((option, index) =>
    <button type="button" key={index} disabled={!send} onClick={() => send?.(option)}>{option}</button>)}</div>;
}

export function FlowMessage({
  content,
  client,
  sessionId,
  entryId,
  createdAt,
  onEdit,
  editor,
  send,
  openTerminal,
  managerMeta,
  panes = [],
  onOpenPane,
  onOpenFileLink,
}: {
  content: ConversationContent;
  client: ControlClient;
  sessionId: string;
  entryId?: string;
  createdAt?: string;
  onEdit?: () => void;
  editor?: ReactNode;
  send?: (text: string) => void;
  openTerminal?: () => void;
  managerMeta?: { profileId?: string | null; profiles: CliProfile[]; machines: Machine[]; controlMachineId: string | null; machineId?: string | null };
  panes?: Pane[];
  onOpenPane?: (paneId: string) => void;
  onOpenFileLink?: (link: ParsedFileLink) => void;
}) {
  const openMention = onOpenPane && ((pane: Pane) => onOpenPane(pane.id));
  switch (content.kind) {
    case "user": {
      const text = content.text.trim() ? content.text : (content.attachments ?? []).map(file => file.name).join("\n");
      return <MessageEntry id={entryId} author="User" text={text} createdAt={createdAt} onEdit={onEdit} editor={editor}>
        <UserMessage text={content.text} attachments={content.attachments} quote={content.quote} client={client} sessionId={sessionId} />
      </MessageEntry>;
    }
    case "manager":
      return <MessageEntry id={entryId} author="Manager" text={content.text} createdAt={createdAt}><div className="msg-manager-block">
        <div className="msg-manager-meta">
          <span className="role-avatar manager" aria-hidden="true">M</span>
          <strong className="msg-manager-name">Manager</strong>
          {managerMeta && <ProfileModelSpec
            profileId={managerMeta.profileId}
            profiles={managerMeta.profiles}
            machines={managerMeta.machines}
            controlMachineId={managerMeta.controlMachineId}
            fallbackMachineId={managerMeta.machineId}
          />}
        </div>
        <div className="msg-manager-text manager-reply" data-quote-text><Markdown text={content.text} panes={panes} onOpenPane={openMention} onOpenFileLink={onOpenFileLink} /></div>
        {content.options.length > 0 && <Options options={content.options} send={send} />}
      </div></MessageEntry>;
    case "roleReport": {
      const pane = panes.find(p => p.id === content.paneId);
      return <MessageEntry id={entryId} author={pane?.name || content.paneId} text={content.text} createdAt={createdAt}><aside className="conversation-card">
        <strong>Report from </strong>
        {pane && onOpenPane
          ? <InlineMention label={pane.name} onOpen={() => onOpenPane(pane.id)} />
          : <span className="mono">{pane?.name ?? content.paneId}</span>}
        <div data-quote-text><Markdown text={content.text} panes={panes} onOpenPane={openMention} onOpenFileLink={onOpenFileLink} /></div>
      </aside></MessageEntry>;
    }
    case "hcNotice":
      return <aside className="conversation-card"><strong>hc notice</strong> {content.text}</aside>;
    case "forwarded":
      return <aside className="conversation-card"><strong>Forwarded</strong> {content.text}</aside>;
    case "prompt":
      return <aside className="conversation-prompt">
        <strong>{content.promptKind === "permission" ? "Permission required" : "Question"}</strong>
        <Markdown text={content.text} panes={panes} onOpenPane={openMention} onOpenFileLink={onOpenFileLink} />
        {content.action.kind === "sendText" ? <Options options={content.options} send={send} /> : <>
          {content.options.length > 0 && <ul>{content.options.map((option, index) => <li key={index}>{option}</li>)}</ul>}
          <button type="button" className="btn btn-sm" disabled={!openTerminal} onClick={openTerminal}>Open terminal</button></>}
      </aside>;
    case "divider":
      return <div className="conversation-divider" role="separator">{dividers[content.reason]}</div>;
    case "unrecognized":
      return <p className="conversation-unrecognized">{content.message}</p>;
    default:
      return null;
  }
}

export function localDateTime(iso: string) {
  const at = new Date(iso);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`;
}

export function ManagerAnswered({ content, createdAt, pane, roles, archived, open }: {
  content: Extract<ConversationContent, { kind: "managerAnswered" }>; createdAt: string; pane?: Pane; roles: Role[]; archived: boolean; open?: () => void;
}) {
  const role = roles.find(candidate => candidate.id === pane?.role?.roleId)?.config.name;
  const who = !pane ? content.paneId : role ? `${pane.name} (${role})` : pane.name;
  return <aside className="conversation-card manager-answered" aria-label="Manager answered">
    <header><strong>Manager answered</strong><span>{who}</span><time dateTime={createdAt}>{localDateTime(createdAt)}</time></header>
    <p>{content.prompt}</p>
    <p>Sent <code>{content.option}</code></p>
    {!archived && <button type="button" className="btn btn-xs" disabled={!open} onClick={open}>Open terminal</button>}
  </aside>;
}

export function watchTerminal(read: () => Promise<string>, show: (screen: string) => void, pauseMs = 1000) {
  let watching = true;
  void (async () => {
    while (watching) {
      const screen = await read().catch(error => `Failed to read Manager terminal: ${error instanceof Error ? error.message : String(error)}`);
      if (!watching) return;
      show(screen || "Terminal output is empty");
      await new Promise(resolve => setTimeout(resolve, pauseMs));
    }
  })();
  return () => { watching = false; };
}

function TerminalPreview({ terminal, sessionId, read }: { terminal: string; sessionId: string; read: ReadManagerTerminal }) {
  const screen = useRef<HTMLPreElement>(null);
  useEffect(() => {
    const view = screen.current!;
    view.textContent = "Reading Manager terminal...";
    return watchTerminal(() => read(terminal, sessionId), text => {
      view.textContent = text;
      view.scrollTop = view.scrollHeight;
    });
  }, [terminal, sessionId, read]);
  return <pre ref={screen} className="terminal-preview" aria-label="Manager terminal preview" />;
}

function ManagerScreen({ terminal, sessionId, machines, terminals }: {
  terminal: Terminal; sessionId: string; machines: Machine[]; terminals: Terminals;
}) {
  const hcMachineId = machines.find(machine => machine.id === terminal.machineId)?.hcMachineId ?? null;
  useLayoutEffect(() => {
    terminals.pool.show(`manager:${sessionId}`, [{ paneId: sessionId, hcMachineId, hcTerminalId: terminal.hcTerminalId, label: "troupe-session" }]);
    return () => terminals.pool.keep(new Set());
  }, [terminals, sessionId, hcMachineId, terminal.hcTerminalId]);
  return <TerminalLeaf terminals={terminals} id={sessionId} title="Manager terminal screen" />;
}

export function ManagerTerminal({ terminal, sessionId, machines, terminals, notice, close }: {
  terminal: Terminal; sessionId: string; machines: Machine[]; terminals?: Terminals; notice?: string; close?: () => void;
}) {
  return <section className="manager-terminal" aria-label="Manager terminal">
    <header>{notice ? <p role="status">{notice}</p> : <strong>Manager terminal</strong>}
      {close && <button type="button" className="btn btn-sm" onClick={close}>Back to chat</button>}</header>
    {terminals && <ManagerScreen terminal={terminal} sessionId={sessionId} machines={machines} terminals={terminals} />}
  </section>;
}

export function ReplyProgress({ terminal, sessionId, read, steps, compacting, replyStartedAt }: {
  terminal?: string | null;
  sessionId: string;
  read: ReadManagerTerminal;
  steps: StepPart[][];
  compacting: boolean;
  replyStartedAt?: string | null;
}) {
  const [open, setOpen] = useState(false);
  const [preview, setPreview] = useState(false);
  const [fallbackStart] = useState(() => new Date().toISOString());
  const id = useId(), previewId = useId();
  const action = currentAction(steps);
  return <section className="reply-progress" aria-label="Manager activity">
    <div className="reply-status"><span className="reply-pulse" aria-hidden="true" />
      {compacting ? <span role="status">Compacting context...</span> :
        <span role="timer">Working for <ElapsedTime startedAt={replyStartedAt ?? fallbackStart} /></span>}
      {terminal && <button type="button" className="reply-terminal" aria-expanded={preview} aria-controls={previewId} onClick={() => setPreview(!preview)}>
        <StepIcon kind="command" /> Terminal</button>}
    </div>
    <button type="button" className="reply-action" aria-label="Toggle current steps" aria-expanded={open && steps.length > 0}
      aria-controls={id} disabled={!steps.length} onClick={() => setOpen(!open)}>
      <span className="reply-action-line"><StepIcon kind={action.kind} /><span className="step-label" aria-live="polite">{action.label}</span>{steps.length > 0 && <Chevron />}</span>
      {steps.length > 0 && <span className="reply-summary"><StepSummary steps={steps} /></span>}</button>
    {open && steps.length > 0 && <TraceRail steps={steps} id={id} live />}
    {preview && terminal && <div id={previewId}><TerminalPreview terminal={terminal} sessionId={sessionId} read={read} /></div>}
  </section>;
}
