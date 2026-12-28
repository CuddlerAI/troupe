import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { ControlClient } from "../src/control-client";
import { ConnectionStatus } from "../src/connection-status";
import {
  CONTRACT_VERSION,
  type Machine,
  type Pane,
  type SkillConflictInspectResult,
  type SkillConflictResolveResult,
  type SkillConflictRestoreResult,
  type SkillPack,
  type SkillPackPreview,
  type SkillPackUpdatePreview,
} from "../src/generated/contract";
import { LONG_OPERATIONS } from "../src/rpc-session";
import { RpcFrames } from "../src/stdio";
import { FakeControl } from "./fake-control";
import { sessionScenario } from "./session-scenario";

test("the desktop shows connected after binding, checking the version and subscribing", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.match(renderToStaticMarkup(<ConnectionStatus {...client.store.getState()} onNotify={assert.fail} />), />Connected</);
  assert.deepEqual(control.requests.map(r => r.method), ["client.hello", "control.info", "events.resume"]);
  assert.deepEqual(control.requests[0].params.input, { clientId: "desktop-1" });
});

test("binding reads the control host name from each handshake", async t => {
  const control = new FakeControl();
  control.controlHostName = "gpu-box-01";
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().controlHostName, "gpu-box-01");

  control.controlHostName = undefined;
  control.disconnect();
  await control.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().controlHostName, null);
});

test("Each events.resume updates the local control plane ID, replacing stale IDs after reconnect", async t => {
  const control = new FakeControl();
  const first = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  const second = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
  control.controlMachineId = first;
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().controlMachineId, first);
  const reconnect = async (value: string | undefined) => {
    control.controlMachineId = value;
    control.disconnect();
    await control.until(() => client.store.getState().status === "connected");
  };
  await reconnect(undefined);
  assert.equal(client.store.getState().controlMachineId, null);
  await reconnect(second);
  assert.equal(client.store.getState().controlMachineId, second);
});

for (const [change, from, to] of [
  ["learns the ID", undefined, "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34"],
  ["changes the ID", "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34", "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795"],
] as const) {
  test(`With events every five seconds the control plane ${change} and the client applies controlMachineChanged without idle probing or reconnecting`, async t => {
    const control = new FakeControl();
    control.controlMachineId = from;
    const client = new ControlClient(control.open, "desktop-1", 5);
    t.after(() => client.stop());
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const flush = () => new Promise<void>(done => setImmediate(done));
    client.start();
    await flush();
    assert.equal(client.store.getState().status, "connected");
    assert.equal(client.store.getState().controlMachineId, from ?? null);
    for (let second = 5; second <= 60; second += 5) {
      t.mock.timers.tick(5_000);
      control.emit({ kind: "notification", reason: { kind: "exit" }, message: `Second ${second}` });
      if (second === 20) {
        control.controlMachineId = to;
        control.emit({ kind: "controlMachineChanged", controlMachineId: to });
      }
      await flush();
    }
    assert.equal(client.store.getState().controlMachineId, to);
    assert.equal(control.requests.filter(r => r.method === "control.info").length, 1);
    assert.equal(client.store.getState().status, "connected");
  });
}

test("reconnect applies every missed event using the last applied sequence", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  control.emit({ kind: "notification", reason: { kind: "blocked" }, message: "one" });
  await control.until(() => client.store.getState().sequence === "1");
  control.disconnect();
  assert.equal(client.store.getState().status, "offline");
  control.emit({ kind: "notification", reason: { kind: "exit" }, message: "two" });
  control.emit({ kind: "notification", reason: { kind: "archive" }, message: "three" });
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(control.requests.at(-1)?.params.input, { lastSequence: "1" });
  assert.deepEqual(client.store.getState().notices.map(n => n.message), ["one", "two", "three"]);
  assert.equal(client.store.getState().sequence, "3");
});

test("a board change advances the global sequence and the next domain event still applies", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const snapshot = client.store.getState().snapshot;
  control.emit({ kind: "boardChanged", sessionId: "session:work", rev: "42",
    summary: { latestTitle: "Review complete", doneCount: 1, totalCount: 1 } });
  await control.until(() => client.store.getState().sequence === "1");
  assert.equal(client.store.getState().snapshot, snapshot);
  control.emit({ kind: "controlMachineChanged", controlMachineId: "machine:local" });
  await control.until(() => client.store.getState().sequence === "2");
  assert.equal(client.store.getState().controlMachineId, "machine:local");
  assert.equal(client.store.getState().status, "connected");
});

test("skillPackImportsChanged updates snapshot.skillPackImports live", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(client.store.getState().snapshot.skillPackImports, []);
  const job = {
    id: "skill-import:1",
    name: "skills",
    source: { kind: "git" as const, url: "https://github.com/org/skills.git" },
    stage: "fetching" as const,
    startedAt: "2026-12-23T00:00:00Z",
  };
  control.emit({ kind: "skillPackImportsChanged", imports: [job] });
  await control.until(() => client.store.getState().sequence === "1");
  assert.deepEqual(client.store.getState().snapshot.skillPackImports, [job]);
  control.emit({ kind: "skillPackImportsChanged", imports: [] });
  await control.until(() => client.store.getState().sequence === "2");
  assert.deepEqual(client.store.getState().snapshot.skillPackImports, []);
});

test("an expired cursor replaces stale resources with the complete paged snapshot", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  const archive = (sessionId: string, summary: string) => control.emit({ kind: "domainChanged", change: {
    operation: "upsert", entity: { resource: "archive", value: {
      sessionId, outcome: "merged", files: [], leftovers: [], pending: [], prs: [], screens: [], summary: [summary],
    } },
  } });
  archive("session:old", "old");
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  control.disconnect();
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "archive", sessionId: "session:old" } } });
  const summary = "€€".repeat(25_000);
  archive("session:new", summary);
  control.expireHistory();
  control.pageBytes = 65_537;
  await control.until(() => client.store.getState().status === "connected");
  const state = client.store.getState();
  assert.deepEqual(state.snapshot.archives.map(a => [a.sessionId, a.summary]), [["session:new", [summary]]]);
  assert.equal(state.sequence, "3");
  assert.equal(control.requests.filter(r => r.method === "events.resumePage").length, 3);
});

test("a version mismatch displays both contracts and ends the binding before subscription", async t => {
  const control = new FakeControl();
  control.contractVersion = "9.0.0";
  const client = new ControlClient(control.open, "desk", 1);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "offline");
  const view = renderToStaticMarkup(<ConnectionStatus {...client.store.getState()} onNotify={assert.fail} />);
  assert.ok(view.includes(`Client contract ${CONTRACT_VERSION}, control plane test uses contract 9.0.0`), view);
  assert.match(view, /Update the desktop client or the control plane/);
  assert.deepEqual(control.requests.map(r => r.method), ["client.hello", "control.info"]);
});

test("a successful desktop upgrade opens a fresh handshake before subscribing", async t => {
  const control = new FakeControl();
  control.contractVersion = "outdated";
  control.controlVersion = "1.0.0";
  const client = new ControlClient((receive, end) => ({
    ...control.open(receive, end),
    desktopVersion: async () => "1.0.1",
    upgradeControl: async info => {
      control.controlVersion = "1.0.1";
      assert.equal(info.contractVersion, "outdated");
      control.contractVersion = CONTRACT_VERSION;
    },
  }), "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(control.requests.map(r => r.method),
    ["client.hello", "control.info", "client.hello", "control.info", "events.resume"]);
});

for (const compatible of [true, false]) {
  for (const version of ["1.9.9", "1.10.0", "1.11.0"]) {
    test(`desktop 1.10.0 negotiates ${version} with ${compatible ? "matching" : "different"} contracts`, async t => {
      const control = new FakeControl();
      control.controlVersion = version;
      if (!compatible) control.contractVersion = "old";
      const upgrade = t.mock.fn(async () => {
        control.contractVersion = CONTRACT_VERSION;
        control.controlVersion = "1.10.0";
      });
      const client = new ControlClient((receive, end) => ({
        ...control.open(receive, end), desktopVersion: async () => "1.10.0", upgradeControl: upgrade,
      }), "desk", 1);
      t.after(() => client.stop());
      client.start();
      await new Promise<void>(resolve => setImmediate(resolve));
      const state = client.store.getState();
      const blocked = !compatible && version !== "1.9.9";
      assert.equal(upgrade.mock.callCount(), version === "1.9.9" ? 1 : 0);
      assert.equal(state.status, blocked ? "offline" : "connected");
      assert.equal(state.controlVersion, control.controlVersion);
      assert.equal(state.diagnostic, blocked ? "contractMismatch" : undefined);
      assert.equal(state.controlAhead, compatible && version === "1.11.0" ? version : undefined);
      assert.equal(state.requiredControlVersion, !compatible && version === "1.11.0" ? version : undefined);
      assert.equal(control.requests.filter(request => request.method === "events.resume").length, blocked ? 0 : 1);
      if (blocked) {
        client.stop();
        client.powerChanged("resume");
        assert.equal(client.store.getState().requiredControlVersion, state.requiredControlVersion);
        assert.equal(control.requests.length, 2);
        control.contractVersion = CONTRACT_VERSION;
        control.controlVersion = "1.10.0";
        client.reconnectFresh("next");
        assert.equal(client.store.getState().requiredControlVersion, undefined);
        await control.until(() => client.store.getState().status === "connected");
      }
    });
  }
}

test("retrying a mismatch clears the required version before a new SSH failure", async t => {
  const control = new FakeControl();
  control.controlVersion = "2.0.0";
  control.contractVersion = "new";
  let failLogin!: () => void;
  const client = new ControlClient((receive, end) => {
    failLogin = () => end("Permission denied (publickey).", "authFailed");
    return { ...control.open(receive, end), desktopVersion: async () => "1.0.0" };
  }, "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().diagnostic === "contractMismatch");
  client.setEditing(true);
  assert.equal(client.store.getState().requiredControlVersion, "2.0.0");
  client.setEditing(false);
  const release = control.hold("client.hello");
  client.retryNow();
  assert.equal(client.store.getState().requiredControlVersion, undefined, "clear the previous target when retrying");
  failLogin();
  release();
  const state = client.store.getState();
  assert.equal(state.status, "offline");
  assert.equal(state.diagnostic, "authFailed");
  assert.equal(state.detail, "Permission denied (publickey).");
  assert.equal(state.requiredControlVersion, undefined);
  assert.equal(state.controlVersion, undefined);
  assert.equal(control.requests.filter(r => r.method === "control.info").length, 1);
});

test("upgrade approval precedes the live announcement and the restart waits for its reply", async t => {
  const control = new FakeControl();
  control.controlVersion = "1.0.0";
  control.contractVersion = "old";
  const steps: string[] = [];
  const notice = { targetVersion: "2.0.0", breaking: true };
  control.handle("control.announceUpgrade", input => {
    assert.deepEqual(input, notice);
    steps.push("announced");
    return null;
  });
  const release = control.hold("control.announceUpgrade");
  const client = new ControlClient((receive, end) => ({
    ...control.open(receive, end),
    desktopVersion: async () => notice.targetVersion,
    prepareUpgrade: async () => { steps.push("approved"); return notice; },
    upgradeControl: async () => {
      steps.push("restarted");
      control.controlVersion = notice.targetVersion;
      control.contractVersion = CONTRACT_VERSION;
    },
  }), "desk");
  t.after(() => client.stop());
  client.start();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.deepEqual(steps, ["approved", "announced"]);
  assert.equal(client.store.getState().upgradingTo, notice.targetVersion);
  release();
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(steps, ["approved", "announced", "restarted"]);
  assert.equal(client.store.getState().upgradingTo, undefined);
});

for (const decision of ["cancel", "switch", "disconnect", "announce failure"]) {
  test(decision + " prevents a breaking upgrade from running on the wrong connection", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const control = new FakeControl();
    control.controlVersion = "1.0.0";
    control.contractVersion = "old";
    const next = new FakeControl();
    const upgrade = t.mock.fn(async () => { throw Error("Unexpected upgrade"); });
    let finish!: () => void;
    const approval = new Promise<void>(resolve => { finish = resolve; });
    let current = control;
    const client = new ControlClient((receive, end) => ({
      ...current.open(receive, end), desktopVersion: async () => "2.0.0",
      prepareUpgrade: async () => {
        await approval;
        if (decision === "cancel") throw Error("Control plane upgrade cancelled.");
        return { targetVersion: "2.0.0", breaking: true };
      },
      upgradeControl: upgrade,
    }), "desk");
    t.after(() => client.stop());
    client.start();
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.equal(client.store.getState().upgradingTo, undefined, "wait for approval before showing upgrade progress");
    if (decision === "disconnect") control.disconnect();
    if (decision === "switch") {
      current = next;
      client.reconnectFresh("other");
    }
    finish();
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.equal(upgrade.mock.callCount(), 0);
    assert.equal(control.requests.filter(r => r.method === "control.announceUpgrade").length, decision === "announce failure" ? 1 : 0);
    assert.equal(client.store.getState().status, decision === "switch" ? "connected" : "offline");
    assert.equal(client.store.getState().upgradingTo, undefined);
    assert.equal(client.store.getState().requiredControlVersion, undefined);
    if (decision === "cancel") assert.match(client.store.getState().detail, /cancelled/);
    control.controlVersion = "2.0.0";
    control.contractVersion = CONTRACT_VERSION;
    t.mock.timers.tick(1500);
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.equal(control.requests.filter(r => r.method === "client.hello").length, decision === "disconnect" ? 2 : 1);
    if (decision === "disconnect") assert.equal(client.store.getState().status, "connected");
  });
}

test("a passive disconnect during announcement retries after another desktop restarted the control plane", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const control = new FakeControl();
  control.controlVersion = "1.0.0";
  control.contractVersion = "old";
  const release = control.hold("control.announceUpgrade");
  control.handle("control.announceUpgrade", () => null);
  const upgrade = t.mock.fn(async () => { throw Error("Unexpected upgrade"); });
  const client = new ControlClient((receive, end) => ({
    ...control.open(receive, end), desktopVersion: async () => "2.0.0",
    prepareUpgrade: async () => ({ targetVersion: "2.0.0", breaking: true }), upgradeControl: upgrade,
  }), "desk", 10);
  t.after(() => client.stop());
  client.start();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(client.store.getState().upgradingTo, "2.0.0");
  assert.equal(control.requests.at(-1)?.method, "control.announceUpgrade");
  control.disconnect();
  release();
  control.controlVersion = "2.0.0";
  control.contractVersion = CONTRACT_VERSION;
  t.mock.timers.tick(10);
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(client.store.getState().status, "connected", "retry when the transport closes during the upgrade");
  assert.equal(upgrade.mock.callCount(), 0);
});

test("a live upgrade notice leaves the subscription cursor intact and is cleared on disconnect", async t => {
  const control = new FakeControl();
  let notify!: () => void;
  const client = new ControlClient((receive, end) => {
    notify = () => {
      const frames = new RpcFrames(receive, () => assert.fail());
      frames.send({ jsonrpc: "2.0", method: "control.upgrading", params: { targetVersion: "2.0.0", breaking: true } });
      frames.close();
    };
    return control.open(receive, end);
  }, "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  notify();
  assert.equal(client.store.getState().sequence, "0");
  assert.match(client.store.getState().upgradeNotice!, /2\.0\.0.*Update Troupe/);
  control.emit({ kind: "notification", reason: { kind: "exit" }, message: "next" });
  await control.until(() => client.store.getState().sequence === "1");
  client.stop();
  assert.equal(client.store.getState().upgradeNotice, undefined);
});

test("only the current desktop from the completed snapshot is forwarded for local trp reuse", async t => {
  const control = new FakeControl();
  const machine = (id: string): Machine => ({
    id: "machine:" + id, address: { kind: "desktop", clientId: id }, config: { name: id, canSleep: true },
    setup: { kind: "ready" }, connection: "online", trpManaged: true, cliHealth: [], toolHealth: [], hcVersionStatus: "supported",
  });
  for (const id of ["other", "desk"]) control.emit({
    kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: machine(id) } },
  });
  const release = control.hold("events.resume");
  const bound = t.mock.fn();
  const client = new ControlClient((receive, end) => ({
    ...control.open(receive, end), handshakeComplete: bound,
  }), "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => control.requests.some(r => r.method === "events.resume"));
  assert.equal(bound.mock.callCount(), 0);
  release();
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(bound.mock.calls[0].arguments.slice(1), ["desk", machine("desk")]);
});

test("a dropped history download resumes from the last complete page and deduplicates live entries", async t => {
  const control = new FakeControl();
  const sessionId = "session:work";
  const entry = (id: string) => ({
    sessionId, id, turnId: "turn:1", createdAt: "2026-11-28T00:00:00Z",
    content: { kind: "user" as const, text: id },
  });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
    value: { id: sessionId, name: "Work", cliSessions: [], managerId: "manager:1", managerShortId: "abc",
      managerState: { kind: "closed" }, conversationState: { kind: "ready" }, phase: "draft", teamId: "team:1" },
  } } });
  let drop = true;
  control.handle("conversation.read", ({ cursor }) => {
    if (!cursor) {
      control.emit({ kind: "conversationAppended", entry: entry("new") });
      return { entries: [entry("new")], nextCursor: "older" };
    }
    if (drop) {
      drop = false;
      control.disconnect();
    }
    return { entries: [entry("old")], nextCursor: null };
  });
  const client = new ControlClient(control.open, "desk", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().conversations[sessionId]?.length === 2);
  assert.deepEqual(client.store.getState().conversations[sessionId].map(e => e.id), ["old", "new"]);
  const reads = control.requests.filter(r => r.method === "conversation.read");
  assert.deepEqual(reads.map(r => r.params.input.cursor ?? null), [null, "older", "older"]);
});

test("an oversized live notification is recovered by paged replay after the peer closes", async t => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desk", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const message = "€".repeat(5_592_406);
  control.emit({ kind: "notification", reason: { kind: "blocked" }, message });
  await control.until(() => client.store.getState().sequence === "1");
  assert.equal(client.store.getState().notices[0]?.message, message);
  assert.ok(control.requests.some(r => r.method === "events.resumePage"));
});

test("each subscribed desktop receives the same live event", async t => {
  const control = new FakeControl();
  const clients = ["desk-1", "desk-2"].map(id => new ControlClient(control.open, id));
  t.after(() => clients.forEach(client => client.stop()));
  clients.forEach(client => client.start());
  await control.until(() => clients.every(client => client.store.getState().status === "connected"));
  control.emit({ kind: "notification", reason: { kind: "blocked" }, message: "shared" });
  await control.until(() => clients.every(client => client.store.getState().sequence === "1"));
});

for (const stage of ["before handshake", "after subscription"]) {
  test(`Silent disconnect ${stage} keeps the pipe open and the client recovers and catches up`, async t => {
    const control = new FakeControl();
    let stalled = stage === "before handshake";
    let attempts = 0;
    const client = new ControlClient((data, ended) => {
      const first = ++attempts === 1;
      return control.open(bytes => { if (!first || !stalled) data(bytes); }, ended);
    }, "desk", 1);
    t.after(() => client.stop());
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const flush = () => new Promise<void>(done => setImmediate(done));
    client.start();
    await flush();
    assert.equal(client.store.getState().status, stalled ? "connecting" : "connected");
    stalled = true;
    control.emit({ kind: "notification", reason: { kind: "exit" }, message: "missed" });
    for (let i = 0; i < 4; i++) {
      t.mock.timers.tick(30_000);
      await flush();
    }
    assert.equal(attempts, 2);
    assert.equal(client.store.getState().status, "connected");
    assert.equal(client.store.getState().sequence, "1");
    if (stage === "after subscription") assert.equal(client.store.getState().notices[0].message, "missed");
  });
}

test("Slow requests keep the connection until reply or silence timeout", async t => {
  const control = new FakeControl();
  control.handle("conversation.send", () => null);
  const held: Uint8Array[] = [];
  let hold = false;
  let deliver!: (bytes: Uint8Array) => void;
  const client = new ControlClient((data, ended) => {
    deliver = data;
    return control.open(bytes => { if (hold) held.push(bytes); else data(bytes); }, ended);
  }, "desk", 1);
  t.after(() => client.stop());
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const flush = () => new Promise<void>(done => setImmediate(done));
  const send = () => client.call("conversation.send", { sessionId: "session:work", text: "Continue" });
  const quiet = async (seconds: number) => {
    for (let passed = 0; passed < seconds; passed += 5) {
      t.mock.timers.tick(5_000);
      await flush();
    }
  };
  client.start();
  await flush();
  assert.equal(client.store.getState().status, "connected");

  await quiet(10);
  hold = true;
  const slow = send();
  await flush();
  await quiet(115);
  assert.equal(client.store.getState().status, "connected");
  hold = false;
  held.splice(0).forEach(deliver);
  assert.equal(await slow, null);

  hold = true;
  const silent = assert.rejects(send(), /Control plane connection closed/);
  await flush();
  await quiet(130);
  assert.equal(client.store.getState().status, "connected");
  await quiet(5);
  await silent;
  assert.equal(client.store.getState().detail, "Control plane response timed out");
});

const worker: Machine = {
  id: "machine:worker", config: { name: "worker", canSleep: false }, address: { kind: "ssh", host: "worker" },
  hcVersionStatus: "unknown", setup: { kind: "probing" }, connection: "connecting", cliHealth: [], toolHealth: [],
};
const moved: Pane = {
  id: "pane:reviewer", name: "reviewer", shortId: "reviewer", sessionId: "session:demo", worktreeId: "wt:demo", machineId: worker.id,
  terminal: null, automaticModel: true, handoffHistory: [], role: { roleId: "role:reviewer", agent: "reviewer" },
  state: { kind: "switching", from: "cli-profile:dev", to: "cli-profile:dev", cause: "machineMove" },
};
const sampleSkillPackPreview: SkillPackPreview = {
  commit: "0123456789abcdef0123456789abcdef01234567",
  skills: [],
};
const sampleSkillPack: SkillPack = {
  id: "skill-pack:demo",
  config: {
    name: "Demo",
    source: { kind: "git", url: "https://example.invalid/skills.git" },
    lockedCommit: sampleSkillPackPreview.commit,
    enabledSkills: [],
  },
  availableCommit: null,
  skills: [],
  installations: [],
  teamIds: [],
};
const sampleSkillPackUpdatePreview: SkillPackUpdatePreview = {
  packId: sampleSkillPack.id,
  currentCommit: sampleSkillPackPreview.commit,
  targetCommit: "fedcba9876543210fedcba9876543210fedcba98",
  added: [],
  modified: [],
  removed: [],
  unchangedCount: 0,
  newScripts: [],
  newExecutables: [],
  impactedProfiles: [],
  impactedTeams: [],
  conflicts: [],
};
const sampleSkillConflictInspect: SkillConflictInspectResult = {
  machineId: worker.id,
  profileId: "machine-profile:demo",
  profileName: "Demo",
  profileSharedMachines: 1,
  items: [],
  manualCommand: "",
};
const sampleSkillConflictResolve: SkillConflictResolveResult = {
  machineId: worker.id,
  syncedGlobal: [],
  troupeOnly: [],
  keptLocal: [],
  removedFromProfile: [],
};
const sampleSkillConflictRestore: SkillConflictRestoreResult = {
  machineId: worker.id,
  backupId: "20261223-193200-a1b2c3d4",
  restoredPaths: [],
  restoredSkills: [],
};
const archivedSession = sessionScenario().update({ phase: "archived" });
const longOperations: [string, unknown, (control: FakeControl) => void, (client: ControlClient) => Promise<unknown>][] = [
  ["session.archive", archivedSession, control => control.handle("session.archive", () => archivedSession),
    client => client.call("session.archive", { id: archivedSession.id })],
  ["session.delete", null, control => control.handle("session.delete", () => null),
    client => client.call("session.delete", { id: archivedSession.id })],
  ["machine.create", worker, control => control.handle("machine.create", () => worker),
    client => client.call("machine.create", { address: worker.address, config: worker.config })],
  ["machine.install", worker, control => control.handle("machine.install", () => worker),
    client => client.call("machine.install", { machineId: worker.id, tools: ["hc"] })],
  ["machine.check", worker, control => control.handle("machine.check", () => worker),
    client => client.call("machine.check", { id: worker.id })],
  ["machine.delete", { paths: [] }, control => control.handle("machine.delete", () => ({ paths: [] })),
    client => client.call("machine.delete", { id: worker.id })],
  ["pane.move", moved, control => control.handle("pane.move", () => moved),
    client => client.call("pane.move", { id: moved.id, machineId: worker.id })],
  ["cliProfile.switch", null, control => control.handle("cliProfile.switch", () => null),
    client => client.call("cliProfile.switch", { profileId: "cli-profile:demo", target: { kind: "pane", paneId: moved.id } })],
  ["skillPack.preview", sampleSkillPackPreview, control => control.handle("skillPack.preview", () => sampleSkillPackPreview),
    client => client.call("skillPack.preview", sampleSkillPack.config.source)],
  ["skillPack.create", sampleSkillPack, control => control.handle("skillPack.create", () => sampleSkillPack),
    client => client.call("skillPack.create", sampleSkillPack.config)],
  ["skillPack.pin", sampleSkillPack, control => control.handle("skillPack.pin", () => sampleSkillPack),
    client => client.call("skillPack.pin", { packId: sampleSkillPack.id, commit: sampleSkillPackPreview.commit })],
  ["skillPack.previewUpdate", sampleSkillPackUpdatePreview, control => control.handle("skillPack.previewUpdate", () => sampleSkillPackUpdatePreview),
    client => client.call("skillPack.previewUpdate", { packId: sampleSkillPack.id })],
  ["skillPack.checkUpdates", sampleSkillPack, control => control.handle("skillPack.checkUpdates", () => sampleSkillPack),
    client => client.call("skillPack.checkUpdates", { packId: sampleSkillPack.id })],
  ["skillConflict.inspect", sampleSkillConflictInspect, control => control.handle("skillConflict.inspect", () => sampleSkillConflictInspect),
    client => client.call("skillConflict.inspect", { machineId: worker.id })],
  ["skillConflict.resolve", sampleSkillConflictResolve, control => control.handle("skillConflict.resolve", () => sampleSkillConflictResolve),
    client => client.call("skillConflict.resolve", { machineId: worker.id, decisions: [{ skill: "review", resolution: "syncGlobal" }] })],
  ["skillConflict.restoreBackup", sampleSkillConflictRestore, control => control.handle("skillConflict.restoreBackup", () => sampleSkillConflictRestore),
    client => client.call("skillConflict.restoreBackup", { machineId: worker.id, backupId: sampleSkillConflictRestore.backupId })],
];
test("longOperations regression suite covers every method in LONG_OPERATIONS", () => {
  const tested = new Set(longOperations.map(([method]) => method));
  const missing = [...LONG_OPERATIONS].filter(method => !tested.has(method));
  assert.deepEqual(
    missing,
    [],
    `Missing 150s keepalive regression test in client/tests/connection.test.tsx for: ${missing.join(", ")}`,
  );
});
for (const [method, result, answer, call] of longOperations) {
  test(`${method} keeps the connection through 150 seconds of silence and disconnects on the first check after 180 seconds`, async t => {
    const control = new FakeControl();
    answer(control);
    const held: Uint8Array[] = [];
    let hold = false;
    let deliver!: (bytes: Uint8Array) => void;
    const client = new ControlClient((data, ended) => {
      deliver = data;
      return control.open(bytes => { if (hold) held.push(bytes); else data(bytes); }, ended);
    }, "desk", 1);
    t.after(() => client.stop());
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
    const flush = () => new Promise<void>(done => setImmediate(done));
    const quiet = async (seconds: number) => {
      for (let passed = 0; passed < seconds; passed += 5) {
        t.mock.timers.tick(5_000);
        await flush();
      }
    };
    client.start();
    await flush();
    assert.equal(client.store.getState().status, "connected");

    await quiet(10);
    hold = true;
    const slow = call(client);
    await flush();
    await quiet(150);
    assert.equal(client.store.getState().status, "connected");
    hold = false;
    held.splice(0).forEach(deliver);
    assert.deepEqual(await slow, result);

    await quiet(10);
    hold = true;
    const silent = assert.rejects(call(client), /Control plane connection closed/);
    await flush();
    await quiet(180);
    assert.equal(client.store.getState().status, "connected");
    await quiet(5);
    await silent;
    assert.equal(client.store.getState().detail, "Control plane response timed out");
  });
}
