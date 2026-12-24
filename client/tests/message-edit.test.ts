import assert from "node:assert/strict";
import test from "node:test";
import type { CliProfile, ConversationEntry, Machine, Session } from "../src/generated/contract";
import { canEditMessage, canResend, messageTime, retainedAttachments, rewindHint } from "../src/message-edit";
import { sessionScenario } from "./session-scenario";

const profile: CliProfile = { id: "cli-profile:dev", config: { cli: "codex", name: "Dev", model: "gpt-5.4", flags: [] } };
const machine: Machine = {
  id: "machine:primary", hcMachineId: "alias", config: { name: "Studio", canSleep: false }, address: { kind: "ssh", host: "studio" },
  connection: "online", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
};
const ready = { connected: true, frozen: false, switchingModel: false, busy: false };
const session = sessionScenario().update({ currentProfileId: profile.id, managerState: { kind: "known", activity: { kind: "idle" } } });

function editable(patch: Partial<Session>, options = ready, machines = [machine], cliProfiles = [profile]) {
  return canEditMessage({ ...session, ...patch }, { machines, cliProfiles }, machine.id, "machine:control", options);
}

test("format the local send time across local midnight with full title and no invalid dates", () => {
  const today = new Date(2026, 11, 22, 23, 59);
  const sent = new Date(2026, 11, 22, 19, 55, 22).toISOString();
  const time = messageTime(sent, today);
  assert.equal(time?.label, "7:55 PM");
  assert.match(time!.title, /December 22, 2026.*7:55:22 PM/);
  assert.equal(messageTime(sent, new Date(2026, 11, 23))?.label, "Dec 22, 7:55 PM");
  assert.equal(messageTime("invalid", today), undefined);
});

test("hide edit until the Manager is ready, allow retry after failed replacement with a stopped terminal", () => {
  assert.ok(editable({}));
  assert.ok(editable({ currentProfileId: null, manualProfileId: profile.id }));
  assert.ok(editable({ managerTerminal: null, conversationState: { kind: "stopped" },
    managerState: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Launch failed", actions: ["resume"] } } }));
  const blocked: Partial<Session>[] = [
    { phase: "archived" }, { phase: "abandoning" }, { managerTerminal: null }, { currentProfileId: null },
    { conversationState: { kind: "replying" } }, { conversationState: { kind: "terminalFallback", reason: "Parser unavailable" } },
    { managerState: { kind: "unknown", reason: "startup", lastLines: [] } },
    { managerState: { kind: "unknown", reason: "offline", lastLines: [] } },
    { managerState: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Sign in", actions: [] } } },
    { managerState: { kind: "closed" } },
    { managerState: { kind: "switching", cause: "manual", from: profile.id, to: "other" } },
    { transferProgress: { stage: "startTarget", sourceMachineId: machine.id, targetMachineId: "machine:other" } },
  ];
  for (const patch of blocked) assert.equal(editable(patch), false, JSON.stringify(patch));
  for (const key of Object.keys(ready) as (keyof typeof ready)[]) {
    assert.equal(editable({}, { ...ready, [key]: !ready[key] }), false, key);
  }
});

test("resolve profile Machine aliases and require an available route and CLI login", () => {
  const terminal = { hcTerminalId: "studio/m1", machineId: "machine:alias" };
  assert.ok(editable({ managerTerminal: terminal }));
  assert.equal(editable({ managerTerminal: { ...terminal, machineId: "machine:elsewhere" } }), false);
  assert.equal(editable({}, ready, []), false);
  assert.equal(editable({}, ready, [machine], []), false);
  assert.equal(editable({}, ready, [{ ...machine, connection: "offline" }]), false);
  assert.equal(editable({}, ready, [{ ...machine, setup: { kind: "probing" } }]), false);
  assert.equal(editable({}, ready, [{ ...machine, cliHealth: [{ cli: "codex", login: "loggedOut", versionStatus: "supported" }] }]), false);
  const local = "machine:control";
  assert.ok(editable({ managerTerminal: { ...terminal, machineId: local } }, ready, [],
    [{ ...profile, config: { ...profile.config, machineId: local } }]));
});

test("rewind hint counts subsequent user turns and queued messages separately", () => {
  const entries: ConversationEntry[] = ["first", "answer", "second", "last"].map(id => ({
    id, sessionId: session.id, turnId: id, createdAt: new Date(0).toISOString(),
    content: id === "answer" ? { kind: "manager", text: "OK", options: [] } : { kind: "user", text: id },
  }));
  assert.equal(rewindHint(entries, "first", 0), "Rewinds 2 subsequent turns");
  assert.equal(rewindHint(entries, "second", 1), "Rewinds 1 subsequent turn · clears 1 queued");
  assert.equal(rewindHint(entries, "last", 0), undefined);
  assert.equal(rewindHint(entries, "last", 1), "Clears 1 queued message");
  assert.equal(rewindHint(entries, "last", 2), "Clears 2 queued messages");
});

test("remove attachments by ID without changing history or blocking file-only messages", () => {
  const files = ["a", "b"].map(id => ({ id, name: "notes", kind: "file" as const, mimeType: "text/plain", sizeBytes: 1, remotePath: "/" + id }));
  const kept = retainedAttachments(files, "a");
  assert.deepEqual(kept, [files[1]]);
  assert.equal(files.length, 2);
  assert.ok(canResend("", kept));
  assert.ok(canResend("Edited", []));
  assert.equal(canResend(" \n\t", retainedAttachments(kept, "b")), false);
});
