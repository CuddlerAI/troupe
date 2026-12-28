import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ArchiveSplitPane } from "../src/archive-record";
import { ControlClient } from "../src/control-client";
import { watchTerminal } from "../src/conversation-flow";
import { editMessage, unsentMessages, sendMessage, sendsOnKey } from "../src/conversation-input";
import type { ExplorerRoot } from "../src/generated/contract";
import { SessionWorkspace } from "../src/session-workspace";
import { replyingHistory, sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { openWorkspace, press } from "./workspace-dom";

async function connect(t: TestContext, scenario: ReturnType<typeof sessionScenario>, open = scenario.control.open) {
  unsentMessages.setState({}, true);
  const client = new ControlClient(open, "desktop", 5);
  t.after(() => client.stop());
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  return { client, render: () => renderToStaticMarkup(
    <SessionWorkspace initialSessionId={client.store.getState().snapshot.sessions[0]?.id} client={client} {...client.store.getState()} unsentMessages={unsentMessages.getState()} readTerminal={async () => ""} readManagerTerminal={async () => ""} />) };
}

function flowOf(html: string) {
  const start = html.indexOf('aria-label="Manager conversation"');
  const end = html.indexOf("</fieldset>", start);
  assert.ok(start >= 0 && end > start, "Find the fieldset containing the Manager conversation");
  return html.slice(start, end);
}

test("Keep Delivered and Archive during Manager replies, work or switching", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered", conversationState: { kind: "replying" } });
  const { client, render } = await connect(t, scenario);
  function assertDelivered() {
    const html = render();
    assert.match(html, />Delivered</);
    assert.match(html, />Archive<\/button>/);
    assert.doesNotMatch(html, />Running</);
  }
  assertDelivered();
  for (const managerState of [
    { kind: "known", activity: { kind: "working" } },
    { kind: "switching", cause: "manual", from: "a", to: "b" },
  ] as const) {
    scenario.update({ conversationState: { kind: "ready" }, managerState });
    await scenario.control.until(() => client.store.getState().snapshot.sessions[0].managerState.kind === managerState.kind);
    assertDelivered();
  }
});

test("open PR CI replaces the zero Role count and hides Archive in the Manager terminal", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" },
    state: { kind: "known", activity: { kind: "done" } } as const };
  scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
  const pr = { branch: "rd/fix", state: "open", prUrl: "https://example.org/pull/42" } as const;
  scenario.update({ phase: "delivered", conversationState: { kind: "terminalFallback", reason: "No transcript" } });
  scenario.updateWorktree({ deliveryBranches: [{ ...pr, ciStatus: "running" }] });
  const { view } = await openWorkspace(t, scenario.control);
  const header = view.querySelector(".session-topbar")!;
  assert.equal(view.querySelectorAll(".closure-strip").length, 0);
  assert.equal(header.querySelector(".badge-blue")?.textContent, "CI running");
  assert.doesNotMatch(header.textContent!, /0\/1 running|Archive|Delivered/);
  await act(async () => { scenario.updateWorktree({ deliveryBranches: [{ ...pr, ciStatus: "failed" }] }); });
  assert.equal(header.querySelector(".badge-green")?.textContent, "Delivered");
  assert.match(header.textContent!, /Archive/);
});

test("Hide Archive while a Role works or switches and restore it when idle", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered" });
  const { client, render } = await connect(t, scenario);
  const running = () => {
    const html = render();
    assert.doesNotMatch(html, />Delivered<|>Archive<\/button>/);
    assert.match(html, />Running</);
  };
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  scenario.arrange([{ ...rd, state: { kind: "switching", cause: "manual", from: "a", to: "b" } }], { kind: "leaf", paneId: rd.id });
  const paneState = () => client.store.getState().snapshot.panes[0]?.state;
  await scenario.control.until(() => paneState()?.kind === "switching");
  running();
  for (const kind of ["working", "done"] as const) {
    scenario.arrange([{ ...rd, state: { kind: "known", activity: { kind } } }], { kind: "leaf", paneId: rd.id });
    await scenario.control.until(() => {
      const state = paneState();
      return state?.kind === "known" && state.activity.kind === kind;
    });
    if (kind === "working") running();
  }
  const ready = render();
  assert.match(ready, />Delivered</);
  assert.match(ready, />Archive<\/button>/);
});

test("Show archive action and progress after delivery and allow cancellation only during the first three steps", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => !!client.store.getState().conversations["session:demo"]);
  scenario.update({ phase: "delivered" });
  await scenario.control.until(() => client.store.getState().snapshot.sessions[0].phase === "delivered");
  const ready = render();
  assert.doesNotMatch(ready, /class="archive-progress/);
  assert.match(ready, />Delivered</);
  assert.match(ready, />Archive<\/button>/);
  assert.match(ready, />Withdraw</);
  scenario.updateWorktree({ archiveProgress: { status: "blocked", step: "preflight", reason: "/w/rd has uncommitted edits", waitingMachineId: null } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0].archiveProgress.status === "blocked");
  const blocked = render();
  assert.match(blocked, /Archive paused at &quot;Checking folders and PRs&quot;: \/w\/rd has uncommitted edits/);
  assert.match(blocked, />Retry archive</);
  assert.match(blocked, />Withdraw</);
  scenario.updateWorktree({ archiveProgress: { status: "running", step: "stopManager" } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0].archiveProgress.status === "running");
  const running = render();
  assert.match(running, /Archiving · Waiting for Manager/);
  assert.doesNotMatch(running, />Archive<|>Retry archive</);
  scenario.updateWorktree({ archiveProgress: { status: "blocked", step: "cleanup", reason: "process still active", waitingMachineId: null } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0].archiveProgress.status === "blocked");
  const late = render();
  assert.match(late, /Archive paused at &quot;Cleaning up folders and branches&quot;: process still active/);
  assert.doesNotMatch(late, />Withdraw</);
  scenario.update({ managerTerminal: null, conversationState: { kind: "stopped" }, managerState: { kind: "known",
    activity: { kind: "blocked", reason: "error", message: "Manager exited", actions: ["relaunch"] } } });
  await scenario.control.until(() => client.store.getState().snapshot.sessions[0].managerState.kind === "known");
  assert.doesNotMatch(render(), /Relaunch Manager|Resume conversation/);
});

test("Archive moves Session to Archived and limits chat to summary and counts", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ name: "Old task" });
  scenario.archive({ outcome: "merged", pending: [],
    leftovers: [{ id: "leftover-0", machineId: "machine:primary", path: "/repo", branch: "troupe/rd/1-feature" }],
    files: [{ id: "file-0", path: "/runs/1/result.md", byteSize: "7", copied: true },
      { id: "file-1", path: "/runs/1/big.md", byteSize: "1100000", copied: false }],
    prs: [{ branch: "troupe/rd/1-feature", prUrl: "https://example.org/pull/7", state: "merged" }],
    screens: [{ paneId: "pane:rd", screen: "rd last screen" }], managerScreen: "manager last screen",
    summary: ["rd switched from cli-profile:a to cli-profile:b (rate limit)"] });
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => client.store.getState().snapshot.archives.length === 1);
  const html = render();
  assert.match(html, /<details class="archived-sessions" open=""><summary><svg[^>]*>.*?<\/svg>Archived \(1\)<\/summary>/);
  assert.match(html, /aria-label="Archive summary"/);
  for (const label of ["Archive · Merged", "2 files", "1 PR", "1 leftover"]) assert.ok(html.includes(label), label);
  assert.doesNotMatch(html, /aria-label="Archive record"|rd last screen|manager last screen|Archiving ·/);
});

test("Manager Worktree launch adds ChatExecCard with frozen Roles and cancellation", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  assert.match(render(), /Draft Team/);
  scenario.start();
  await scenario.control.until(() => client.store.getState().conversations["session:demo"]?.length === 1);
  const { frozenTeam } = client.store.getState().snapshot.worktrees[0];
  const { team } = frozenTeam;
  const expert = { ...team.config.roles[0], roleId: "role:expert", count: 0 };
  scenario.updateWorktree({ frozenTeam: { ...frozenTeam,
    roles: [...frozenTeam.roles, { id: expert.roleId, config: { name: "Expert", instructions: "" } }],
    team: { ...team, config: { ...team.config, roles: [...team.config.roles, expert] } } } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0].frozenTeam.roles.length === 2);
  const html = render();
  assert.match(html, /chat-exec-card/);
  assert.match(html, />Worktree started</);
  assert.match(html, />RD frontend × 2 · Expert \(on-demand\)</);
  assert.match(html, /View board/);
  assert.match(html, />Withdraw</);
  assert.doesNotMatch(html, /Draft Team|Renamed|worktree-card/);
});

test("History restores setup failure and retries update the same Worktree", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.fail();
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => !!client.store.getState().conversations["session:demo"]);
  const blocked = render();
  assert.match(blocked, /Preparation failed/);
  assert.match(blocked, /Setup command exited with code 19/);
  assert.match(blocked, /Preparation terminal · primary\/t1/);
  assert.match(blocked, />Retry preparation</);
  assert.match(blocked, />Abandon</);
  await client.call("worktree.retryPrepare", { id: "wt:demo" });
  const retried = render();
  assert.doesNotMatch(retried, /Retry preparation|Preparation failed|exited with code 19/);
  assert.equal(client.store.getState().snapshot.sessions[0].worktreeId, "wt:demo");
});

test("Sidebar shows reason and check action only for invalid Project hosting authorization", async t => {
  const scenario = sessionScenario();
  const checked: unknown[] = [];
  scenario.control.handle("project.checkHosting", input => {
    checked.push(input);
    const project = client.store.getState().snapshot.projects[0];
    const value = { ...project, hostingAccess: "loginRequired" as const };
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value } } });
    return value;
  });
  const { client, render } = await connect(t, scenario);
  assert.doesNotMatch(render(), /Hosting · Authorized|Check hosting access for Troupe/);
  await client.call("project.checkHosting", { id: scenario.projectId });
  await scenario.control.until(() => client.store.getState().snapshot.projects[0].hostingAccess === "loginRequired");
  assert.deepEqual(checked, [{ id: scenario.projectId }]);
  const html = render();
  assert.match(html, /Hosting · gh \/ glab not signed in/);
  assert.match(html, /aria-label="Check hosting access for Troupe"/);
  assert.doesNotMatch(html, /Hosting · Authorized/);
});

test("Sidebar shows waiting when all PRs close and Delivered after delivery", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => !!client.store.getState().conversations["session:demo"]);
  scenario.updateWorktree({ deliveryBranches: [{ branch: "troupe/rd/1-feature", prUrl: "https://github.com/team/troupe/pull/3", state: "closed" }],
    activity: { kind: "blocked", reason: "question", message: "All delivery PRs closed", actions: [] } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0]?.activity.kind === "blocked");
  const closed = render();
  assert.match(closed, /1 waiting/);
  assert.doesNotMatch(closed, /Preparation failed|Retry preparation/);
  scenario.update({ phase: "delivered" });
  scenario.updateWorktree({ activity: { kind: "done" } });
  await scenario.control.until(() => client.store.getState().snapshot.worktrees[0]?.activity.kind === "done");
  const delivered = render();
  assert.match(delivered, />Delivered</);
});

test("Archive preserves startup prompts and disables actions", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => !!client.store.getState().conversations["session:demo"]);
  await client.call("worktree.withdraw", { id: "wt:demo" });
  assert.match(render(), /Archived/);
  assert.match(render(), /Worktree started/);
  assert.doesNotMatch(render(), />Withdraw<|>Abandon<|>Retry preparation</);
});

test("Send exact input to Manager terminal and display messages in order", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const text = "  Check login\nthen plan  ";
  editMessage(session.id, text);
  await sendMessage(client, session.id);
  assert.deepEqual(scenario.control.managerInput, [{ terminal: "primary/m1", text }]);
  assert.equal(unsentMessages.getState()[session.id].text, "");

  scenario.update({ conversationState: { kind: "replying" } });
  await scenario.control.until(() => client.store.getState().snapshot.sessions[0].conversationState.kind === "replying");
  const replying = render();
  assert.match(replying, /role="timer">Working for .*0s.*Thinking/s);
  assert.equal(replying.split('class="reply-progress"').length, 2);
  assert.doesNotMatch(replying, /class="term-preview"/);

  scenario.transcribe({ user: text }, { kind: "manager", text: "Sure, reading login page.", options: [] });
  scenario.update({ conversationState: { kind: "ready" } });
  await scenario.control.until(() => client.store.getState().snapshot.sessions[0].conversationState.kind === "ready");
  const html = render();
  assert.match(html, /conversation-bubble"><div data-quote-text="true">  Check login\nthen plan  <\/div>.*manager-reply" data-quote-text="true"><div class="markdown-content"><p>Sure, reading login page\.<\/p>/s);
  assert.doesNotMatch(html, /class="reply-progress"/);
  assert.match(html, /<textarea[^>]*><\/textarea>/);
});

test("Late results after turn completion stay in their original turn without duplicates", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const say = async (text: string) => {
    editMessage(session.id, text);
    await sendMessage(client, session.id);
  };
  const reply = (text: string) => ({ kind: "manager" as const, text, options: [] });
  await say("Check login");
  scenario.update({ conversationState: { kind: "replying" } });
  scenario.transcribe({ user: "Check login" }, { toolUse: "toolu_1" });
  scenario.update({ conversationState: { kind: "ready" } });
  await say("Check signup");
  scenario.transcribe(reply("Login looks good."), { user: "Check signup" }, reply("Signup looks good."),
    { kind: "command", stepId: "toolu_1", command: "git log login", head: "", tail: null, truncated: false, omittedBytes: 0 });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 5);
  const html = render();
  assert.match(html, /Check login<\/div>.*<p>Login looks good\.<\/p>.*class="step-summary">Ran 1 command.*Check signup<\/div>.*<p>Signup looks good\.<\/p>/s);
  assert.equal(html.split("Login looks good.").length, 2);
  assert.equal(html.split("Ran 1 command").length, 2);
});

test("Show ordered user bubbles, hc notices, forwarded cards and collapsed thinking and command steps", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  editMessage(session.id, "Check build");
  await sendMessage(client, session.id);
  scenario.transcribe({ user: "Check build" }, { kind: "thought", stepId: "a1", text: "Read logs" },
    { kind: "command", stepId: "toolu_1", command: "make check", head: "ok", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "manager", text: "Build passed", options: [] }, { user: "<hc>t3 finished</hc>" }, { kind: "manager", text: "Got it", options: [] },
    { user: '<troupe from="tp-rd">Done</troupe>' }, { user: "Typed in terminal" });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 8);
  const flow = flowOf(render());
  assert.match(flow, /Check build.*class="conversation-steps".*aria-expanded="false".*Thought · Ran 1 command.*Build passed.*<aside class="conversation-card"><strong>hc notice<\/strong> &lt;hc&gt;t3 finished&lt;\/hc&gt;<\/aside>.*Got it.*<aside class="conversation-card"><strong>Forwarded<\/strong> &lt;troupe from=&quot;tp-rd&quot;&gt;Done&lt;\/troupe&gt;<\/aside>.*Typed in terminal/s);
  assert.doesNotMatch(flow, /<details[^>]* open/);
});

test("Summarize 100 KB output by default and count each thinking stream and subagent once", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const head = "a".repeat(32 * 1024), tail = "c".repeat(32 * 1024);
  scenario.transcribe({ user: "Run all" }, { kind: "thought", stepId: "a1", text: "Run tests" }, { kind: "thought", stepId: "a1", text: "Check output" },
    { kind: "command", stepId: "toolu_1", command: "cargo test <<'EOF'\nall\nEOF", head, tail, truncated: true, omittedBytes: 100 * 1024 - 64 * 1024 },
    { kind: "command", stepId: "toolu_2", command: "true", head: "", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "subagent", stepId: "toolu_3", text: "Search docs" },
    { kind: "command", stepId: "toolu_4", command: "cat log", head: "b", tail: "d", truncated: true, omittedBytes: 300 });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 7);
  const html = render();
  assert.match(html, /class="step-summary">Thought · Ran 3 commands · 1 subagent/);
  assert.doesNotMatch(html, /class="step-detail"|class="step-list"|Omitted ~|a{32768}|c{32768}/);
});

test("Keep the running command in Manager activity across pages containing a late subagent result", async t => {
  const task = replyingHistory();
  const { client, render } = await connect(t, task);
  const count = () => client.store.getState().conversations["session:demo"]?.length;
  function checkActivity() {
    const [history, activity] = flowOf(render()).split('class="reply-progress"');
    assert.ok(activity.includes("Running cargo test"), "The current command belongs in Manager activity");
    assert.doesNotMatch(history, /Ran 1 command|Logs read/);
    return history;
  }
  await task.control.until(() => count() === 100);
  assert.doesNotMatch(checkActivity(), /1 subagent/);
  await task.prepend();
  await task.control.until(() => count() === 102);
  assert.match(checkActivity(), /Check the logs.*1 subagent.*Run the checks/s);
});

test("Group subagent results with original steps even across turns", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const result = { kind: "subagentResult" as const, tail: null, truncated: false, omittedBytes: 0 };
  scenario.transcribe({ user: "Check" }, { kind: "subagent", stepId: "call_1", text: "Read docs" },
    { ...result, stepId: "call_1", head: "Docs ok" },
    { kind: "subagent", stepId: "call_2", text: "Read logs" }, { kind: "subagent", stepId: "call_3", text: "Pending" },
    { kind: "manager", text: "Waiting", options: [] }, { user: "Continue" },
    { ...result, stepId: "call_2", head: "start", tail: "end", truncated: true, omittedBytes: 2048 },
    { ...result, stepId: "call_1", head: "Final result" },
    { ...result, stepId: "call_9", head: "Orphan" }, { kind: "manager", text: "All read", options: [] });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 11);
  const flow = flowOf(render());
  assert.match(flow, /Check.*class="step-summary">3 subagents.*Waiting.*Continue.*All read/s);
  assert.equal(flow.split('class="step-summary"').length, 2);
  assert.doesNotMatch(flow, /Orphan|Final result|Docs ok/);
});

test("Separate CLI changes, compaction, reconnects and new sessions and mute unknown content", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const reply = (text: string) => ({ kind: "manager" as const, text, options: [] });
  scenario.transcribe(reply("Start"), { kind: "divider", reason: "handoff" }, reply("Switched"), { kind: "divider", reason: "compaction" },
    { kind: "unrecognized", message: "4 entries unreadable" }, { kind: "divider", reason: "reconnect" },
    reply("Continuing"), { kind: "divider", reason: "newSession" });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 8);
  assert.match(flowOf(render()), /Start.*<div class="conversation-divider" role="separator">CLI handoff<\/div>.*Switched.*<div class="conversation-divider" role="separator">Context compacted<\/div>.*<p class="conversation-unrecognized">4 entries unreadable<\/p><div class="conversation-divider" role="separator">Reconnected<\/div>.*Continuing.*<div class="conversation-divider" role="separator">New session<\/div>/s);
});

test("Codex history orders steps, subagent results, clickable questions, notices and compaction", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  editMessage(session.id, "Check build");
  await sendMessage(client, session.id);
  scenario.transcribe({ user: "Check build" }, { kind: "thought", stepId: "r1", text: "Read logs" },
    { kind: "command", stepId: "call_1", command: 'text(await tools.exec_command({cmd:"make check"}))', head: "Script completed\n\nok", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "subagent", stepId: "call_2", text: "Read docs" },
    { kind: "subagentResult", stepId: "call_2", head: "Docs ok", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "manager", text: "Build ok", options: [] },
    { kind: "prompt", promptKind: "question", text: "Next?", options: ["Tests", "Docs"], action: { kind: "sendText" } },
    { user: "<hc>t3 finished</hc>" }, { kind: "divider", reason: "compaction" }, { kind: "manager", text: "Received", options: [] });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 10);
  assert.match(flowOf(render()), /Check build.*class="step-summary">Thought · Ran 1 command · 1 subagent.*Build ok.*<aside class="conversation-prompt"><strong>Question<\/strong><div class="markdown-content"><p>Next\?<\/p><\/div><div class="conversation-options"><button type="button">Tests<\/button><button type="button">Docs<\/button><\/div><\/aside>.*hc notice.*Context compacted.*Received/s);
});

test("agy history orders steps, subagent results, terminal question cards and notices", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  editMessage(session.id, "Check build");
  await sendMessage(client, session.id);
  scenario.transcribe({ user: "Check build" }, { kind: "thought", stepId: "step:2", text: "Run checks" },
    { kind: "command", stepId: "step:2:0", command: "make check", head: "Command exited with code 0.", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "subagent", stepId: "step:4:0", text: "Read docs" },
    { kind: "subagentResult", stepId: "step:4:0", head: "subagent finished", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "prompt", promptKind: "question", text: "Next?", options: ["Tests", "Docs"],
      action: { kind: "openTerminal", terminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" } } },
    { kind: "manager", text: "Build ok", options: [] }, { user: "<hc>t3 finished</hc>" }, { kind: "manager", text: "Received", options: [] });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 9);
  assert.match(flowOf(render()), /Check build.*class="step-summary">Thought · Ran 1 command · 1 subagent.*<aside class="conversation-prompt"><strong>Question<\/strong><div class="markdown-content"><p>Next\?<\/p><\/div><ul><li>Tests<\/li><li>Docs<\/li><\/ul><button type="button" class="btn btn-sm">Open terminal<\/button><\/aside>.*Build ok.*hc notice.*Received/s);
});

test("Group consecutive Manager steps before the first user turn", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  scenario.transcribe({ kind: "thought", stepId: "a1", text: "Check repo" },
    { kind: "command", stepId: "toolu_1", command: "git status", head: "clean", tail: null, truncated: false, omittedBytes: 0 });
  await scenario.control.until(() => client.store.getState().conversations[session.id]?.length === 2);
  const [first, second] = client.store.getState().conversations[session.id];
  assert.notEqual(first.turnId, second.turnId);
  const flow = flowOf(render());
  assert.match(flow, /class="step-summary">Thought · Ran 1 command/);
  assert.equal(flow.split('class="conversation-steps"').length, 2);
});

test("Reconnect inserts missed Manager entries once and matches continuously connected history", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  const session = await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const entries = () => client.store.getState().conversations[session.id]?.length;
  editMessage(session.id, "Check build");
  await sendMessage(client, session.id);
  scenario.transcribe({ user: "Check build" }, { kind: "thought", stepId: "a1", text: "Read logs" });
  await scenario.control.until(() => entries() === 2);

  client.stop();
  scenario.transcribe({ kind: "command", stepId: "toolu_1", command: "make check", head: "ok", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "manager", text: "Build ok", options: [] }, { user: "<hc>t3 finished</hc>" });
  assert.equal(entries(), 2);
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected" && entries() === 5);
  const flow = flowOf(render());
  assert.match(flow, /Check build.*class="step-summary">Thought · Ran 1 command.*Build ok.*<aside class="conversation-card">/s);
  for (const text of ["Check build", "Thought · Ran 1 command", "Build ok", "t3 finished"]) assert.equal(flow.split(text).length, 2, text);

  scenario.control.expireHistory();
  const reread = await connect(t, scenario);
  await scenario.control.until(() => reread.client.store.getState().conversations[session.id]?.length === 5);
  assert.equal(flowOf(reread.render()), flow);
});

test("Preserve text and explain rejected or uncertain sends. Skip empty and duplicate sends.", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const sends = () => scenario.control.requests.filter(request => request.method === "conversation.send").length;
  editMessage("session:demo", " \n ");
  await sendMessage(client, "session:demo");
  assert.equal(sends(), 0);

  scenario.control.terminalFaults.set("primary/m1", "ended");
  editMessage("session:demo", "Continue");
  await sendMessage(client, "session:demo");
  assert.match(render(), /<textarea[^>]*>Continue<\/textarea>.*role="alert">Manager stopped</s);
  assert.equal(scenario.control.managerInput.length, 0);

  scenario.control.terminalFaults.set("primary/m1", "unconfirmed");
  await sendMessage(client, "session:demo");
  await scenario.control.until(() => client.store.getState().conversations["session:demo"]?.length === 1);
  assert.match(render(), /conversation-bubble"><div data-quote-text="true">Continue<\/div>.*<textarea[^>]*>Continue<\/textarea>.*role="alert">Delivery uncertain. Check the Manager terminal.</s);
  assert.equal(sends(), 2);

  scenario.control.terminalFaults.clear();
  editMessage("session:demo", "One more");
  await Promise.all([sendMessage(client, "session:demo"), sendMessage(client, "session:demo")]);
  assert.equal(sends(), 3);
  assert.deepEqual(scenario.control.managerInput.map(input => input.text), ["Continue", "One more"]);
  assert.doesNotMatch(render(), /role="alert"/);
});

test("After disconnect during send preserve text and ask users to verify delivery before resending", async t => {
  const scenario = sessionScenario();
  let held = false;
  const { client, render } = await connect(t, scenario,
    (data, ended) => scenario.control.open(bytes => { if (!held) data(bytes); }, ended));
  await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  editMessage("session:demo", "Run before merge");
  held = true;
  const sending = sendMessage(client, "session:demo");
  await scenario.control.until(() => scenario.control.managerInput.length === 1);
  scenario.control.disconnect();
  await sending;
  held = false;
  await scenario.control.until(() => client.store.getState().status === "connected" &&
    client.store.getState().conversations["session:demo"]?.length === 1);
  const html = render();
  assert.match(html, /conversation-bubble"><div data-quote-text="true">Run before merge<\/div>/);
  assert.match(html, /<textarea[^>]*>Run before merge<\/textarea>/);
  assert.match(html, /role="alert">Connection interrupted — this message may have reached Manager and appear later\. Verify before resending\.</);
});

test("Explain Manager status and disable unavailable input", async t => {
  const scenario = sessionScenario();
  const { client, render } = await connect(t, scenario);
  await client.call("session.create", { managerId: scenario.managerId, name: "Fix login" });
  const shows = async (change: Parameters<typeof scenario.update>[0]) => {
    const expected = scenario.update(change);
    await scenario.control.until(() => JSON.stringify(client.store.getState().snapshot.sessions[0]) === JSON.stringify(expected));
    return render();
  };
  const disabled = /<textarea[^>]* disabled=""/;
  for (const activity of ["startup", "idle", "working", "done"] as const) {
    const html = activity === "startup" ? render() : await shows({ managerState: { kind: "known", activity: { kind: activity } } });
    assert.doesNotMatch(html, /class="manager-status"/, activity);
    assert.match(html, /<textarea\b[^>]* class="composer-input"/, activity);
    assert.doesNotMatch(html, disabled, activity);
  }
  const asking = await shows({ managerState: { kind: "known", activity: {
    kind: "blocked", reason: "question", message: "Overwrite config?", actions: ["openTerminal"] } } });
  assert.match(asking, /class="manager-status">Manager Waiting for input \/ Question<span> · Overwrite config\?</);
  assert.doesNotMatch(asking, disabled);

  const switching = await shows({ managerState: { kind: "switching", cause: "rateLimit", from: "cli-profile:dev", to: "cli-profile:backup" } });
  assert.match(switching, /class="manager-status">Manager switching model</);
  const stalled = await shows({ managerState: { kind: "unknown", reason: "stalled", lastLines: [] } });
  assert.match(stalled, /class="manager-status">Manager status unknown</);
  const unreadable = await shows({ conversationState: { kind: "terminalFallback", reason: "Unrecognized log format" } });
  assert.match(unreadable, /<p role="status">Unrecognized log format<\/p>/);
  assert.equal(unreadable.split("Unrecognized log format").length, 2);
  assert.match(unreadable, /class="manager-status">Manager status unknown</);
  assert.doesNotMatch(unreadable, disabled);

  const failed = await shows({ managerTerminal: null, conversationState: { kind: "stopped" }, managerState: { kind: "known",
    activity: { kind: "blocked", reason: "error", message: "claude not signed in", actions: ["relaunch"] } } });
  assert.match(failed, /class="manager-status">Manager Waiting for input \/ Error<span> · claude not signed in</);
  assert.match(failed, disabled);

  const notLaunched = await shows({ managerTerminal: null, managerState: { kind: "closed" } });
  assert.match(notLaunched, /class="manager-status">Manager not started</);
  assert.match(notLaunched, disabled);

  const stopped = await shows({ managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" }, conversationState: { kind: "ready" } });
  assert.match(stopped, /class="manager-status">Manager stopped</);
  assert.match(stopped, disabled);

  const archived = await shows({ phase: "archived" });
  assert.doesNotMatch(archived, /<textarea|Message Manager/);
});

test("Read terminal previews sequentially, recover after errors and stop on collapse", async () => {
  const shown: string[] = [];
  const screens: (string | Error)[] = ["$ make check", Error("ssh timeout"), "", "unread screen"];
  let reading = 0, reads = 0;
  const settle = () => new Promise(resolve => setTimeout(resolve, 5));
  const stop: () => void = watchTerminal(async () => {
    assert.equal(++reading, 1);
    await settle();
    reading--;
    const screen = screens[reads++];
    if (reads === screens.length) stop();
    if (screen instanceof Error) throw screen;
    return screen;
  }, text => { shown.push(text); }, 1);
  while (reads < screens.length) await settle();
  await new Promise(resolve => setTimeout(resolve, 40));
  assert.deepEqual(shown, ["$ make check", "Failed to read Manager terminal: ssh timeout", "Terminal output is empty"]);
  assert.equal(reads, screens.length);
});

test("Enter sends, Shift+Enter inserts a newline and IME confirmation preserves drafts", () => {
  const key = { key: "Enter", shiftKey: false, isComposing: false };
  assert.equal(sendsOnKey(key), true);
  assert.equal(sendsOnKey({ ...key, shiftKey: true }), false);
  assert.equal(sendsOnKey({ ...key, isComposing: true }), false);
  assert.equal(sendsOnKey({ ...key, keyCode: 229 }), false, "Treat keyCode 229 as an active IME composition before sending.");
  assert.equal(sendsOnKey({ ...key, key: "a" }), false);
});

test("Collapse Archived unless an archived Session is selected", async t => {
  const scenario = sessionScenario();
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: {
    id: "session:new", managerId: "manager:rd", managerShortId: "new", name: "New task", phase: "draft", cliSessions: [],
    teamId: "team:launch", managerTerminal: null, conversationState: { kind: "ready" }, managerState: { kind: "closed" } } } } });
  scenario.start();
  scenario.archive({ outcome: "conclusionsOnly", pending: [], leftovers: [], files: [], prs: [], screens: [], managerScreen: "", summary: [] });
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => client.store.getState().snapshot.archives.length === 1);
  const html = render();
  assert.match(html, /<section[^>]*class="session-detail"[^>]*aria-label="Session New task"/);
  assert.match(html, /<details class="archived-sessions"><summary><svg[^>]*>.*?<\/svg>Archived \(1\)<\/summary>/);
});

test("Label unknown terminals by registered Machine name, local control plane or unregistered core ID", async t => {
  const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
  const scenario = sessionScenario();
  scenario.control.controlMachineId = local;
  scenario.start();
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:worker", config: { name: "worker", canSleep: false, profileId: null }, address: { kind: "ssh", host: "worker" },
    hcMachineId: "a7f3c9e1d5b2048f6e1c3a9b7d5f2e08", hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online",
    cliHealth: [], toolHealth: [] } } } });
  scenario.control.emit({ kind: "unrecognizedTerminalsChanged", terminals: [
    { terminal: { machineId: "machine:worker", hcTerminalId: "worker/t1" }, label: "troupe-pane=a", createdMs: 1 },
    { terminal: { machineId: local, hcTerminalId: "t2" }, label: "troupe-pane=b", createdMs: 2 },
    { terminal: { machineId: other, hcTerminalId: "spare/t3" }, label: "troupe-pane=c", createdMs: 3 }] });
  const { client, render } = await connect(t, scenario);
  await scenario.control.until(() => client.store.getState().snapshot.unrecognizedTerminals.length === 3);
  const html = render().replaceAll("<!-- -->", "");
  assert.match(html, /<span>worker · worker\/t1 troupe-pane=a<\/span>/);
  assert.match(html, /<span>Control plane · t2 troupe-pane=b<\/span>/);
  assert.ok(html.includes(`<span>Unregistered machine ${other} · spare/t3 troupe-pane=c</span>`), html);
});

test("Abandoned archives list removable directories and pending counts per Machine", async t => {
  const scenario = sessionScenario();
  scenario.control.controlMachineId = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
  scenario.start();
  scenario.archive({ outcome: "abandoned", pending: [
    { machineId: "machine:desk", description: "Stop terminal" },
    { machineId: "machine:desk", description: "Clean folder", reason: "Process still using folder" },
    { machineId: "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34", description: "Delete branch" }],
    leftovers: [{ id: "kept", machineId: "machine:desk", path: "/work/rd", canDelete: true, branch: "troupe/rd/1" }],
    files: [], prs: [], screens: [], summary: [], managerScreen: null });
  const { client } = await connect(t, scenario);
  const { sessions, archives, panes, machines } = client.store.getState().snapshot;
  const render = () => renderToStaticMarkup(<ArchiveSplitPane client={client} session={sessions[0]} record={archives[0]}
    panes={panes} machines={machines} />);
  const html = render();
  assert.match(html, /2 pending cleanup items waiting for Unregistered machine machine:desk to come online/);
  assert.match(html, /1 pending cleanup item waiting for Control plane to come online/);
  assert.match(html, /Clean folder: Process still using folder/);
  assert.match(html, /Remaining: \/work\/rd/);
  assert.match(html, />Delete<\/button>/);
  assert.match(html, />Delete archived session<\/button>/);
  client.store.setState({ controlMachineId: null });
  assert.ok(!render().includes(scenario.control.controlMachineId), "Hide the control plane core ID while its display name is unavailable");
});

test("clicking a chat file link from collapsed sidebar expands Explorer and survives delayed roots load", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const sessionRoot: ExplorerRoot = {
    id: "session",
    label: "Session",
    kind: "session",
    path: "/runs/demo",
    machineId: "machine:primary",
    branch: null,
    available: true,
  };
  const projectRoot: ExplorerRoot = {
    id: "project",
    label: "Troupe",
    kind: "project",
    path: "/work/troupe",
    machineId: "machine:primary",
    branch: "release/next",
    available: true,
  };
  scenario.control.handle("explorer.roots", () => ({ roots: [sessionRoot, projectRoot], defaultRootId: projectRoot.id }));
  scenario.control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "session",
    path: path ?? "",
    entries: [{ path: "delivery-phase1.md", name: "delivery-phase1.md", kind: "file", hidden: false }],
    truncated: false,
  }));
  scenario.control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "session",
    path,
    content: "# Phase 1\nDelivered cleanly.",
    sizeBytes: 28,
    truncated: false,
    binary: false,
  }));
  scenario.control.handle("explorer.resolvePath", ({ target }) => ({
    status: "file",
    rootId: "session",
    path: target,
    displayPath: `/runs/demo/${target}`,
  }));
  scenario.control.transcribe("session:demo", {
    kind: "manager",
    text: "Delivery ready in [delivery-phase1.md](delivery-phase1.md).",
    options: [],
  });
  t.after(() => window.localStorage.clear());

  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  assert.equal(view.querySelector('[aria-label="Explorer panel"]'), null);

  const releaseRoots = scenario.control.hold("explorer.roots");
  const chip = view.querySelector<HTMLElement>('.markdown-file-link[role="button"]')!;
  assert.ok(chip);
  await act(async () => chip.click());

  assert.ok(view.querySelector('[aria-label="Explorer panel"]'));
  await act(async () => releaseRoots());
  await scenario.control.until(() => view.querySelector(".explorer-markdown h1")?.textContent === "Phase 1");
  assert.equal(view.querySelector<HTMLSelectElement>('select[aria-label="Root directory"]')?.value, "session");
});

test("Role Report card file link opens Explorer with line range highlight and switching Session cancels in-flight resolvePath", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.control.emit({
    kind: "domainChanged",
    change: {
      operation: "upsert",
      entity: {
        resource: "session",
        value: {
          id: "session:second",
          managerId: "manager:rd",
          managerShortId: "second",
          name: "Second task",
          phase: "draft",
          cliSessions: [],
          teamId: "team:launch",
          managerTerminal: null,
          conversationState: { kind: "ready" },
          managerState: { kind: "closed" },
        },
      },
    },
  });
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
  scenario.control.transcribe("session:demo", {
    kind: "roleReport",
    paneId: rd.id,
    text: "Updated [markdown.tsx](client/src/markdown.tsx#L2-L3) and [delayed.md](delayed.md).",
    fileIds: [],
  });

  const projectRoot: ExplorerRoot = {
    id: "project",
    label: "Troupe",
    kind: "project",
    path: "/work/troupe",
    machineId: "machine:primary",
    branch: "release/next",
    available: true,
  };
  scenario.control.handle("explorer.roots", () => ({ roots: [projectRoot], defaultRootId: projectRoot.id }));
  scenario.control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path: path ?? "",
    entries: [],
    truncated: false,
  }));
  scenario.control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path,
    content: "line one\nline two\nline three\nline four",
    sizeBytes: 38,
    truncated: false,
    binary: false,
  }));
  scenario.control.handle("explorer.resolvePath", ({ target }) => {
    if (target === "delayed.md") {
      return { status: "outsideRoots", path: "/etc/secret" };
    }
    return { status: "file", rootId: "project", path: target, displayPath: `/work/troupe/${target}` };
  });
  t.after(() => window.localStorage.clear());

  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Show right sidebar");
  await press(view.querySelector('[role="tablist"][aria-label="Inspector tabs"]')!, "Handoff");
  const handoffChip = view.querySelector<HTMLElement>('.right-sidebar-panel .markdown-file-link[role="button"]')!;
  assert.ok(handoffChip);
  await act(async () => handoffChip.click());
  await scenario.control.until(() => view.querySelectorAll('[aria-current="location"]').length === 2);
  assert.deepEqual(
    [...view.querySelectorAll('[aria-current="location"]')].map(el => el.getAttribute("data-line")),
    ["2", "3"],
  );

  const releaseResolve = scenario.control.hold("explorer.resolvePath");
  const delayedChip = [...view.querySelectorAll<HTMLElement>('.conversation-scroll .markdown-file-link[role="button"]')]
    .find(item => item.textContent?.includes("delayed.md"))!;
  await act(async () => delayedChip.click());
  await press(view.querySelector("aside.sidebar")!, /Second task/);
  assert.ok(view.querySelector('[aria-label="Session Second task"]'));
  await act(async () => releaseResolve());
  assert.equal(view.querySelector('[role="alert"]'), null,
    "Switching Session must discard in-flight resolvePath responses from the previous Session.");
});
