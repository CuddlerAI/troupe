import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { localDateTime } from "../src/conversation-flow";
import type { ConversationEntry } from "../src/generated/contract";
import { SessionWorkspace } from "../src/session-workspace";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { pane, scenario } from "./terminal-scenario";

function paneTerminals() {
  const attached: PaneTarget[] = [];
  const saved = new Map<string, string>();
  const view: Terminals = {
    pool: new TerminalPool({ screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }), attach: target => {
      attached.push(target);
      return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
    } }),
    mount: terminal => { terminal.fitted(80, 24); return () => {}; },
    focus() {},
    storage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => { saved.set(key, value); } },
  };
  return { view, attached, saved };
}

function Workspace({ client, terminals }: { client: ControlClient; terminals?: Terminals }) {
  const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <SessionWorkspace initialSessionId="session:demo" client={client} {...state} unsentMessages={{}} readTerminal={async () => ""} readManagerTerminal={async () => ""}
    terminals={terminals} />;
}

async function show(t: TestContext, control: ReturnType<typeof scenario>["control"], id: string, terminals?: Terminals) {
  const client = new ControlClient(control.open, id, 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<Workspace client={client} terminals={terminals} />));
  const until = (condition: () => boolean, cause = () => {}) => act(async () => { cause(); await control.until(condition); });
  const cards = () => [...container.querySelectorAll('[aria-label="Manager conversation"] .manager-answered')];
  const read = (card: Element) => ({
    title: card.querySelector("strong")!.textContent, role: card.querySelector("header span")!.textContent,
    time: card.querySelector("time")!.textContent, dateTime: card.querySelector("time")!.getAttribute("datetime"),
    prompt: card.querySelector(":scope > p")!.textContent, option: card.querySelector("code")!.textContent,
    button: [card.querySelector("button")!.textContent, card.querySelector("button")!.disabled],
  });
  const click = (button: Element) => act(async () => { button.dispatchEvent(new page.MouseEvent("click", { bubbles: true }) as unknown as Event); });
  return { client, container, until, cards, read, click };
}

const pad = (value: number) => String(value).padStart(2, "0");
const local = (iso: string) => {
  const at = new Date(iso);
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`;
};

const answered = (id: string, paneId: string, createdAt: string, prompt: string, option: string): ConversationEntry =>
  ({ id, turnId: id, sessionId: "session:demo", createdAt, content: { kind: "managerAnswered", paneId, prompt, option } });

test("A delegated answer appears once with Role, prompt, keys and time matching the event and opens the Role Pane in the right split", async t => {
  const { control, begin } = scenario();
  const rd = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: rd } } });
  const terminals = paneTerminals();
  const { client, container, until, cards, read, click } = await show(t, control, "desktop", terminals.view);
  begin(client);
  await until(() => !!client.store.getState().snapshot.worktrees[0]?.layout);
  const entry = answered("entry:answer:1", "pane:rd", "2026-11-29T08:05:07.000Z", "Allow write to a.txt?\n  1. Yes\n  2. No", "2 enter");
  await until(() => cards().length === 1, () => control.emit({ kind: "conversationAppended", entry }));

  const { content } = entry;
  assert.ok(content.kind === "managerAnswered");
  assert.deepEqual(client.store.getState().conversations["session:demo"].find(item => item.id === entry.id), entry);
  assert.deepEqual(read(cards()[0]), { title: "Manager answered", role: "rd (RD frontend)", time: local(entry.createdAt),
    dateTime: "2026-11-29T08:05:07.000Z", prompt: "Allow write to a.txt?\n  1. Yes\n  2. No", option: "2 enter", button: ["Open terminal", false] });
  assert.equal(localDateTime(entry.createdAt), local(entry.createdAt));

  await click(cards()[0].querySelector("button")!);
  await until(() => !!container.querySelector('.right-split[aria-label="Pane rd"]'));
  assert.deepEqual(terminals.attached.map(target => target.paneId), ["pane:rd"]);
});

test("History restores delegated answers after reconnect with Pane ID and disabled navigation until synced", async t => {
  const { control, begin } = scenario();
  const first = await show(t, control, "desktop-a", paneTerminals().view);
  begin(first.client);
  await first.until(() => !!first.client.store.getState().snapshot.worktrees[0]?.layout);
  const entries = [answered("entry:answer:1", "pane:rd", "2026-11-29T08:05:07.000Z", "Bash: rm -rf build?", "y"),
    answered("entry:answer:2", "pane:gone", "2026-11-29T08:06:00.000Z", "Continue?", "enter")];
  await first.until(() => first.cards().length === 2, () => entries.forEach(entry => control.emit({ kind: "conversationAppended", entry })));
  control.expireHistory();

  const later = await show(t, control, "desktop-b");
  await later.until(() => later.cards().length === 2);
  assert.deepEqual(later.cards().map(later.read), [
    { title: "Manager answered", role: "rd", time: local(entries[0].createdAt), dateTime: entries[0].createdAt,
      prompt: "Bash: rm -rf build?", option: "y", button: ["Open terminal", true] },
    { title: "Manager answered", role: "pane:gone", time: local(entries[1].createdAt), dateTime: entries[1].createdAt,
      prompt: "Continue?", option: "enter", button: ["Open terminal", true] },
  ]);
  assert.deepEqual(first.cards().map(card => first.read(card).button), [["Open terminal", false], ["Open terminal", true]]);
});

test("Answer cards name Roles added or replaced during execution", async t => {
  const { control, begin } = scenario();
  const { client, until, cards, read } = await show(t, control, "desktop", paneTerminals().view);
  begin(client);
  await until(() => !!client.store.getState().snapshot.worktrees[0]?.layout);
  const worktree = client.store.getState().snapshot.worktrees[0];
  const role = { id: "role:qa", config: { name: "QA", instructions: "" } };
  const member = { ...worktree.frozenTeam.team.config.roles[0], roleId: role.id, count: 1 };
  const qa = { ...pane("pane:qa", "qa", "primary/t9"), role: { roleId: role.id, agent: "qa" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "worktree",
    value: { ...worktree, addedRoles: [{ role, member, cliProfiles: [] }],
      layout: { kind: "split", direction: "horizontal", ratio: 0.5, first: worktree.layout!, second: { kind: "leaf", paneId: qa.id } } } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: qa } } });
  const entry = answered("entry:answer:qa", "pane:qa", "2026-11-29T09:00:00.000Z", "Run tests?", "enter");
  await until(() => cards().length === 1 && read(cards()[0]).role !== "pane:qa", () => control.emit({ kind: "conversationAppended", entry }));
  assert.deepEqual(read(cards()[0]), { title: "Manager answered", role: "qa (QA)", time: local(entry.createdAt),
    dateTime: entry.createdAt, prompt: "Run tests?", option: "enter", button: ["Open terminal", false] });
});

test("Replaced Pane answer cards disable navigation and keep the right split closed", async t => {
  const { control, begin } = scenario();
  const old = { ...pane("pane:old", "rd-old", null), role: { roleId: "role:rd", agent: "rd-old" }, state: { kind: "closed" as const } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: old } } });
  const terminals = paneTerminals();
  const { client, container, until, cards, read, click } = await show(t, control, "desktop", terminals.view);
  begin(client);
  await until(() => !!client.store.getState().snapshot.worktrees[0]?.layout);
  const entry = answered("entry:answer:old", "pane:old", "2026-11-29T08:05:07.000Z", "Continue?", "enter");
  await until(() => cards().length === 1, () => control.emit({ kind: "conversationAppended", entry }));
  assert.deepEqual(read(cards()[0]).button, ["Open terminal", true]);
  await click(cards()[0].querySelector("button")!);
  assert.equal(container.querySelectorAll(".right-split").length, 0);
});
