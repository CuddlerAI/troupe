import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { BoardChangeKind, BoardHistoryEntry, BoardPlacement, BoardTemplate, Entity, Manager, Project, ProjectBoardState, Session, Team, WidgetPayload } from "../../src/generated/contract";
import { menuHeaderContrast } from "../menu-header-contrast";
import { creationScenario } from "../board-creation";
import { ciHealth } from "../ci-health";
import { sessionScenario } from "../session-scenario";
import { checkEqualRowCards, checkSidebarFooter, checkUiBaseline, eachWindow, taskMenuItem, usesColorToken } from "./browser";

const coverage = "custom:coverage";
const audit = "custom:audit";
const handoffs = "custom:handoffs";
const turnaround = "custom:review-turnaround";
const preview = JSON.stringify({ command: "/opt/metrics/collector", args: ["full coverage", "all:" + "x".repeat(90)], workingMode: "L2", envAllowlist: [] });
const missingCredentials = "GitHub data is unavailable. Check gh credentials and repository access.";

const longBranch = "integration/desktop-application-quality-and-release-coordination-for-all-supported-platforms";

function stage() {
  const { control, projectId, managerId, start } = sessionScenario(creationScenario("dev-box-production-east-coordination-01"));
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const path = "/workspace/troupe";
  const project: Project = { id: projectId, directoryKind: "git", hostingAccess: "ready",
    repoConfigMode: "repo", repoConfigFingerprint: "repo-fingerprint", repoConfigBranchMismatch: true,
    repoRoles: [
      { role: "rd", name: "RD", writesCode: true, status: "matched", roleId: "role:rd" },
      { role: "reviewer", name: "Reviewer", writesCode: false, status: "unresolved", roleId: "role:reviewer" },
      { role: "qa", name: "QA", writesCode: true, status: "matched", roleId: "role:qa" },
    ],
    commandApprovals: [{ kind: "cleanup", fingerprint: "cleanup-fingerprint", commandPreview: "git clean -fd", status: "pending", updatedAt: "now" }],
    config: { name: "Troupe", primaryMachineId: "machine:m1", repositories: [{ machineId: "machine:m1", path }],
      repository: path, integrationBranch: "main",
      rules: "## Project rules\n- Target branch is main and review checks must pass before merge.\n- Verify narrow, medium and wide screenshots before requesting review." } };
  publish({ resource: "project", value: project });
  publish({
    resource: "role",
    value: {
      id: "role:rd",
      config: {
        name: "RD",
        writesCode: true,
        instructions: "Implement assigned tasks cleanly within scope and verify all acceptance criteria.\n\n## Prohibited actions\n- Merge directly\n- Deploy to production",
      },
    },
  });
  publish({
    resource: "role",
    value: {
      id: "role:reviewer",
      config: {
        name: "Reviewer",
        writesCode: false,
        instructions: "Review delivered diffs independently, check acceptance criteria and verify test logs.",
      },
    },
  });
  publish({
    resource: "role",
    value: {
      id: "role:qa",
      config: {
        name: "QA",
        writesCode: true,
        instructions: "Verify end-to-end journeys across narrow, medium and wide viewports.",
      },
    },
  });
  publish({
    resource: "role",
    value: {
      id: "role:auditor",
      config: {
        name: "Auditor",
        writesCode: false,
        instructions: "Audit dead code, duplicated modules and architectural boundaries.",
      },
    },
  });
  publish({
    resource: "skillPack",
    value: {
      id: "pack:core",
      config: {
        name: "troupe-engineering",
        source: { kind: "directory", path: "/workspace/skills/troupe-engineering" },
        enabledSkills: ["tdd", "code-review", "pr", "diagnosing-bugs"],
      },
      installations: [],
      skills: [
        { name: "tdd", description: "", path: "tdd/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
        { name: "code-review", description: "", path: "code-review/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
        { name: "pr", description: "", path: "pr/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
        { name: "diagnosing-bugs", description: "", path: "diagnosing-bugs/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
      ],
      teamIds: ["team:delivery", "team:qa"],
    },
  });
  publish({
    resource: "skillPack",
    value: {
      id: "pack:ui",
      config: {
        name: "frontend-design-system",
        source: { kind: "directory", path: "/workspace/skills/frontend-design-system" },
        enabledSkills: ["ui-ux-pro-max", "prototype", "htmls-api-upload"],
      },
      installations: [],
      skills: [
        { name: "ui-ux-pro-max", description: "", path: "ui-ux-pro-max/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
        { name: "prototype", description: "", path: "prototype/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
        { name: "htmls-api-upload", description: "", path: "htmls-api-upload/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
      ],
      teamIds: ["team:delivery"],
    },
  });
  publish({
    resource: "machine",
    value: {
      id: "machine:long",
      config: { name: "gpu-cluster-production-east-01-node-01", canSleep: true, profileId: null },
      address: { kind: "ssh", host: "gpu-box-01" },
      hcMachineId: "long",
      hcVersion: "0.1.22",
      hcVersionStatus: "supported",
      setup: { kind: "ready" },
      connection: "online",
      cliHealth: [{ cli: "codex", version: "0.170.0", versionStatus: "supported", login: "loggedIn",
        models: [{ model: "gpt-6.3-astra-preview-long-edition", levels: ["max"] }] }],
      toolHealth: [],
    },
  });
  publish({
    resource: "cliProfile",
    value: { id: "cli-profile:long-default", config: {
      name: "gpu-cluster-production-east-01-node-01 · gpt-6.3-astra-preview-long-edition · max",
      cli: "codex", model: "gpt-6.3-astra-preview-long-edition", reasoning: "max", flags: [], machineId: "machine:long",
    } },
  });
  publish({
    resource: "cliProfile",
    value: { id: "cli-profile:long-custom", config: {
      name: "custom · max",
      cli: "codex", model: "gpt-6.3-astra-preview-long-edition", reasoning: "max", flags: ["-p", "custom"], machineId: "machine:long",
    } },
  });
  const longOverrides = [
    "## Pre-review self-check",
    "- Verify narrow (800x600), medium (1280x800) and wide (1600x900) viewports with long Machine names, long model identifiers and launch flags.",
    "- Confirm error branches never drop unsaved drafts or hide alerts behind modal backdrops.",
    "- Reuse :root semantic tokens, five typography sizes, four radii and shared <Icon /> components without increasing ui-ux-debt.json.",
  ].join("\n");
  const team: Team = { id: "team:delivery", projectId, config: { name: "Platform", roles: [
    {
      roleId: "role:rd",
      count: 1,
      cliOrder: ["cli-profile:long-custom", "cli-profile:long-default"],
      overrides: longOverrides,
      skills: [
        { packId: "pack:core", skill: "tdd" },
        { packId: "pack:core", skill: "pr" },
        { packId: "pack:ui", skill: "ui-ux-pro-max" },
      ],
    },
    {
      roleId: "role:reviewer",
      count: 0,
      cliOrder: ["cli-profile:long-default", "cli-profile:p1"],
      overrides: "Inspect contrast ratios, modal y >= 44 clearance and zero horizontal overflow across all breakpoints.",
      skills: [{ packId: "pack:core", skill: "code-review" }],
    },
    {
      roleId: "role:qa",
      count: 2,
      cliOrder: ["cli-profile:p1"],
      overrides: "",
      skills: [{ packId: "pack:ui", skill: "prototype" }],
    },
  ] } };
  const manager: Manager = { id: managerId, projectId, config: { name: "Delivery", defaultTeamId: team.id,
    cliOrder: ["cli-profile:p1"], scope: "Development", handbook: "" } };
  const privateTeam: Team = { ...team, id: "team:qa", projectId, config: { ...team.config, name: "QA" } };
  const qa = { ...manager, id: "manager:qa", config: { ...manager.config, name: "Quality", defaultTeamId: privateTeam.id } };
  for (const value of [manager, qa]) publish({ resource: "manager", value });
  for (const value of [team, privateTeam]) publish({ resource: "team", value });
  let draftCount = 0;
  control.handle("session.create", input => {
    const id = ++draftCount;
    assert.equal(input.managerId, id === 1 ? qa.id : managerId);
    const draft: Session = { id: `session:widget-${id}`, managerId: input.managerId, managerShortId: `w${id}`,
      name: input.name, teamId: id === 1 ? privateTeam.id : team.id, phase: "draft", cliSessions: [],
      conversationState: { kind: "ready" }, managerState: { kind: "known", activity: { kind: "idle" } },
      managerTerminal: { machineId: "machine:m1", hcTerminalId: `m1/w${id}` } };
    publish({ resource: "session", value: draft });
    return draft;
  });
  const heatmap = "builtin:module-heatmap";
  const locality = "builtin:change-locality";
  const churn = "builtin:churn-files";
  const debtOverview = "builtin:troupe-debt-overview";
  const protocolTrace = "builtin:troupe-protocol-trace";
  const firstPass = "builtin:pr-first-pass";
  let board: ProjectBoardState = { projectId, revision: 0, undoDepth: 0, history: [], integrationBranch: "main",
    managers: [manager, qa], teams: [team, privateTeam], customWidgets: [], diagnostics: {},
    approvals: [
      { widgetId: coverage, sessionId: "session:widget-1", status: "PendingApproval", fingerprint: "a".repeat(64), commandPreview: preview },
      { widgetId: audit, sessionId: "session:widget-2", status: "PendingApproval", fingerprint: "b".repeat(64), commandPreview: "/opt/metrics/audit" },
    ],
    widgets: [
      { id: heatmap, title: "Module heatmap", modes: ["heatmap", "table"] },
      { id: locality, title: "Change locality", modes: ["line", "bar", "kpi", "table"] },
      { id: debtOverview, title: "Debt overview", modes: ["progress", "table", "kpi"] },
      { id: churn, title: "File churn", modes: ["table", "bar"] },
      { id: coverage, title: "Coverage", modes: ["progress"] },
      { id: audit, title: "Audit", modes: ["kpi"] },
      { id: protocolTrace, title: "Protocol docs & traceability", modes: ["progress", "kpi", "table"] },
      { id: firstPass, title: "PR first pass", modes: ["line", "bar", "kpi", "table"] },
      { id: "builtin:ci-health", title: "CI health", modes: ["kpi", "line", "bar", "table"] },
      { id: handoffs, title: "Team handoffs", modes: ["table"] },
      { id: turnaround, title: "Median review turnaround across all contributing teams", modes: ["kpi"] },
    ],
    layout: [
      { widgetId: coverage, x: 2, y: 2, w: 1, h: 1, mode: "progress" },
      { widgetId: heatmap, x: 0, y: 0, w: 2, h: 1, mode: "heatmap" },
      { widgetId: locality, x: 2, y: 0, w: 2, h: 1, mode: "line" },
      { widgetId: debtOverview, x: 0, y: 1, w: 2, h: 1, mode: "progress" },
      { widgetId: firstPass, x: 0, y: 2, w: 2, h: 1, mode: "line" },
      { widgetId: "builtin:ci-health", x: 2, y: 1, w: 1, h: 1, mode: "kpi" },
      { widgetId: turnaround, x: 2, y: 3, w: 1, h: 1, mode: "kpi" },
      { widgetId: audit, x: 0, y: 7, w: 2, h: 1, mode: "kpi" },
    ],
    snapshots: {
      "builtin:ci-health": { status: "neutral", note: missingCredentials },
      [turnaround]: { status: "ok", kpi: { headline: "2.4 h", sub: "This week" } },
      [heatmap]: { status: "neutral", heatmap: { cols: ["May 4", "May 11"], rows: [{ name: "client", vals: [8, 12] }] } },
      [locality]: { status: "neutral", badge: "33.3% scatter",
        kpi: { headline: "1.67", sub: "33.3% scatter across 3 source commits" },
        series: { unit: "modules", points: [{ x: "May 4", y: 5 / 3 }, { x: "May 11", y: 1 }] },
        table: { columns: ["Week", "Modules"], rows: [["May 4", "1.67"], ["May 11", "1"]] } },
      [debtOverview]: {
        status: "warn",
        badge: "Unchanged",
        note: "101 files across 5 debt gates.",
        kpi: { headline: "274", sub: "101 files across 5 gates · unchanged" },
        progress: { items: [
          { label: "useEffect", cur: 71, max: 71, tone: "warn" },
          { label: "Comments", cur: 198, max: 211, tone: "ok" },
          { label: "Renderer boundary", cur: 4, max: 4, tone: "warn" },
          { label: "cliOrder", cur: 2, max: 1, tone: "error" },
          { label: "cli_parsers boundary", cur: 0, max: 0, tone: "ok" },
        ] },
        table: { columns: ["Debt", "Remaining"], rows: [["Comments", "198"]] },
      },
      [churn]: { status: "neutral", table: { columns: ["File", "Changes"], rows: [["README.md", "14"]] } },
      [protocolTrace]: {
        status: "warn",
        badge: "12 gaps · 100% refs",
        progress: { items: [{ label: "RPC methods", cur: 137, max: 149, tone: "warn" }, { label: "Commit refs", cur: 100, max: 100, tone: "ok" }] },
      },
      [firstPass]: { status: "warn", badge: "Comment mode", kpi: { headline: "50%", sub: "Median rework: 1 round" },
        series: { unit: "%", points: [{ x: "May 4", y: 80 }, { x: "May 11", y: 50 }] } },
    },
  };
  board.customWidgets = board.widgets.filter(widget => [coverage, audit].includes(widget.id)).map(widget => ({
    ...widget, collector: { command: "collect", workingMode: "L2" },
  }));
  const undoStack: ProjectBoardState[] = [];
  function describeLayout(previous: BoardPlacement[], next: BoardPlacement[]) {
    const oldMap = new Map(previous.map(tile => [tile.widgetId, tile]));
    const changed = next.filter(tile => {
      const before = oldMap.get(tile.widgetId);
      return !before || before.x !== tile.x || before.y !== tile.y || before.w !== tile.w || before.h !== tile.h || before.mode !== tile.mode;
    });
    const titleOf = (id: string) => board.widgets.find(widget => widget.id === id)?.title ?? id;
    if (changed.length === 1) {
      const after = changed[0];
      const before = oldMap.get(after.widgetId)!;
      const title = titleOf(after.widgetId);
      if (before.mode !== after.mode && before.w === after.w && before.h === after.h && before.x === after.x && before.y === after.y) {
        return `Changed "${title}" view to ${after.mode}`;
      }
      if (before.w !== after.w || before.h !== after.h) return `Resized "${title}" to ${after.w}×${after.h}`;
      return `Moved "${title}"`;
    }
    if (changed.length === 2) {
      const pair = changed
        .map(after => ({ before: oldMap.get(after.widgetId)!, after }))
        .sort((a, b) => a.before.y - b.before.y || a.before.x - b.before.x || a.before.widgetId.localeCompare(b.before.widgetId));
      return `Reordered "${titleOf(pair[0].before.widgetId)}" and "${titleOf(pair[1].before.widgetId)}"`;
    }
    return "Updated Widget layout";
  }
  function change(expectedRevision: number, update: Partial<ProjectBoardState>, meta?: { kind: BoardChangeKind; label: string }) {
    assert.equal(expectedRevision, board.revision);
    const nextRevision = board.revision + 1;
    let nextHistory: BoardHistoryEntry[];
    if (meta) {
      undoStack.push(board);
      nextHistory = [{ revision: nextRevision, kind: meta.kind, label: meta.label, createdAt: Date.now() }, ...(board.history ?? [])].slice(0, 10);
    } else {
      nextHistory = update.history ?? board.history ?? [];
    }
    board = { ...board, ...update, history: nextHistory, undoDepth: nextHistory.length, revision: nextRevision };
    control.emit({ kind: "projectBoardChanged", projectId, revision: board.revision });
    return board;
  }
  control.handle("projectBoard.get", () => board);
  const integrationBranch = longBranch;
  control.handle("project.listBranches", () => ({
    defaultBaseRef: "main", hasOrigin: true, syncedAt: Date.now() - 60_000,
    branches: [
      { name: "main", headSha: "c81d4b3", committedAt: Date.now() - 1_560_000, location: "both" },
      { name: "release", headSha: "32fd1e8", committedAt: Date.now() - 3_600_000, location: "origin" },
      { name: "feat/local-spike", headSha: "fd2eb10", committedAt: Date.now() - 86_400_000, location: "local" },
      { name: longBranch, headSha: "b9c4007", committedAt: Date.now() - 345_600_000, location: "both" },
    ],
  }));
  const shared: Project = { ...project, commandApprovals: [], config: { ...project.config,
    name: "Troupe Desktop Application Quality and Release Coordination for All Supported Platforms", integrationBranch } };
  let detached = false;
  control.handle("project.repoConfigStatus", () => detached
    ? { state: "missing", changedFiles: 0 }
    : board.integrationBranch === integrationBranch ? { state: "changed", changedFiles: 2 } : { state: "same", changedFiles: 0 });
  control.handle("project.reloadRepoConfig", () => {
    board = { ...board, integrationBranch };
    publish({ resource: "project", value: { ...project, id: "project:second", config: {
      ...project.config, name: "Troupe Preview", repositories: [{ machineId: "machine:m1", path: path + "/" }],
    } } });
    publish({ resource: "project", value: shared });
    return shared;
  });
  control.handle("project.detachRepoConfig", () => {
    detached = true;
    const local: Project = { id: projectId, config: shared.config, hostingAccess: "ready", directoryKind: "git", repoConfigMode: "local" };
    publish({ resource: "project", value: local });
    return local;
  });
  let hasDotTroupe = false;
  control.handle("project.probeDirectory", () => {
    const probe = { exists: true, kind: "git" as const, hasDotTroupe };
    hasDotTroupe = true;
    return probe;
  });
  control.handle("project.attachRepoConfig", () => {
    detached = false;
    publish({ resource: "project", value: shared });
    return shared;
  });
  control.handle("projectBoard.exportTemplate", ({ projectId: target, widgetId }) => {
    assert.equal(target, projectId);
    const definitions = [...board.customWidgets, ...board.widgets.filter(widget => widget.id === handoffs)];
    return { schemaVersion: 1, widgets: definitions.filter(widget => !widgetId || widget.id === widgetId),
      ...(!widgetId && { layout: board.layout }) };
  });
  control.handle("projectBoard.importTemplate", ({ template, projectId: target, expectedRevision, conflictPolicy }) => {
    assert.equal(target, projectId);
    assert.equal(conflictPolicy, "copy");
    assert.deepEqual(template.widgets, board.widgets.filter(widget => widget.id === handoffs));
    const [source] = template.widgets;
    const widget = { ...source, id: source.id + "-copy", title: source.title + " copy" };
    return change(expectedRevision, { widgets: [...board.widgets, widget] }, { kind: "layout", label: "Imported board template" });
  });
  const publishCoverage = (cur: number) => {
    board = { ...board, snapshots: { ...board.snapshots, [coverage]: {
      status: "ok", progress: { items: [{ label: "Checks", cur, max: 10 }] },
    } } };
    control.emit({ kind: "projectWidgetSnapshotChanged", projectId, widgetId: coverage });
  };
  control.handle("projectBoard.decideApproval", input => {
    const { widgetId, approve } = input;
    assert.deepEqual(input, { projectId, widgetId, approve, expectedRevision: board.revision,
      fingerprint: (widgetId === coverage ? "a" : "b").repeat(64) });
    assert.equal(approve, widgetId === coverage);
    board = { ...board, approvals: board.approvals.map(a => a.widgetId === widgetId
      ? { ...a, status: approve ? "Approved" : "Rejected" } : a) };
    control.emit({ kind: "projectCollectorApprovalChanged", projectId, widgetId });
    if (approve) queueMicrotask(() => publishCoverage(8));
    return board;
  });
  control.handle("projectBoard.refreshWidget", input => {
    assert.deepEqual(input, { projectId, widgetId: coverage });
    publishCoverage(9);
    return null;
  });
  const refreshed: WidgetPayload[] = [
    { status: "ok", badge: "Native review", kpi: { headline: "75%" } },
    { status: "error", badge: "Comment mode", kpi: { headline: "20%" } },
    { status: "neutral", note: "No review records were found." },
  ];
  control.handle("projectBoard.refresh", input => {
    assert.deepEqual(input, { projectId });
    const result = refreshed.shift();
    assert.ok(result);
    board = { ...board, snapshots: { ...board.snapshots, [firstPass]: result, "builtin:ci-health": ciHealth } };
    control.emit({ kind: "projectWidgetSnapshotChanged", projectId, widgetId: firstPass });
    return null;
  });
  control.handle("project.updateIntegrationBranch", ({ expectedRevision, integrationBranch }) =>
    change(expectedRevision, { integrationBranch }, { kind: "branch", label: `Changed branch to ${integrationBranch}` }));
  control.handle("projectBoard.undo", ({ expectedRevision, steps }) => {
    const count = steps ?? 1;
    assert.ok(count >= 1 && count <= undoStack.length);
    let target: ProjectBoardState | undefined;
    for (let i = 0; i < count; i++) target = undoStack.pop();
    assert.ok(target);
    const remaining = (board.history ?? []).slice(count);
    return change(expectedRevision, { ...target, history: remaining });
  });
  control.handle("projectBoard.setLayout", ({ expectedRevision, layout }) =>
    change(expectedRevision, { layout }, { kind: "layout", label: describeLayout(board.layout, layout) }));
  control.handle("projectBoard.setPinned", ({ expectedRevision, widgetId, pinned }) => {
    const tile: BoardPlacement = { widgetId, x: 2, y: 4, w: 2, h: 1, mode: "table" };
    const layout = pinned ? [...board.layout, tile] : board.layout.filter(item => item.widgetId !== widgetId);
    const title = board.widgets.find(widget => widget.id === widgetId)?.title ?? widgetId;
    return change(expectedRevision, { layout }, { kind: "layout", label: `${pinned ? "Added" : "Removed"} "${title}"` });
  });
  start();
  return control;
}

async function checkTeamOverflow(panel: Locator) {
  assert.ok(await panel.evaluate(el => [
    el,
    ...el.querySelectorAll(
      ".home-team-head, .home-team-roster, .home-team-role-btn, .home-team-detail-head, .home-team-detail-scroll, .home-team-pipe, .home-team-pipe-step, .home-team-runtime-bar, .home-team-stage, .home-team-stage-meta, .home-team-scope-banner, .home-profile-order, .home-profile-slot, .home-profile-slot-row, .combo-trigger, .home-team-skills, .home-team-foot",
    ),
  ].every(node => node.scrollWidth <= node.clientWidth + 1)),
  "ProjectHomeTeam controls must not overflow horizontally with long Machine, model, flags, overrides and skills");
  assert.ok(await panel.locator(".home-team-role-label").evaluateAll(nodes => nodes.every(node => {
    const box = node.getBoundingClientRect();
    return box.width >= 24 && box.height > 0;
  })), "Every Project role name must retain a readable width");
  assert.ok(await panel.locator(".home-team-role-tags").evaluateAll(rows => rows.every(row => {
    const children = Array.from(row.children).map(child => child.getBoundingClientRect());
    return children.every((left, index) => children.slice(index + 1).every(right =>
      left.right <= right.left + 0.5 || right.right <= left.left + 0.5 || left.bottom <= right.top + 0.5 || right.bottom <= left.top + 0.5));
  })), "Project role badges must not overlap");
  for (const selector of [".home-team-composed-pre", ".home-team-add-toggle", ".repo-role-resolution-actions"]) {
    const item = panel.locator(selector).first();
    const finalSelected = await panel.locator('[role="tab"][aria-selected="true"]').filter({ hasText: "Final prompt" }).count() > 0;
    if (await item.count() > 0 && (selector !== ".home-team-composed-pre" || finalSelected)) {
      const visibility = await item.evaluate(node => {
        const scroll = node.closest<HTMLElement>(".home-team-detail-scroll");
        if (scroll) scroll.scrollTop = scroll.scrollHeight;
        const box = node.getBoundingClientRect();
        return { ok: box.width > 0 && box.height > 0 && box.bottom <= innerHeight + 1, box: box.toJSON() };
      });
      assert.ok(visibility.ok, `${selector} must remain visible in the Roles dialog ${JSON.stringify(visibility)}`);
    }
  }
}

async function checkRepoRoleResolution(panel: Locator, label: string) {
  const badges = panel.locator(".badge").filter({ hasText: /^\s*\.troupe\/\s*$/ });
  const strip = panel.locator(".repo-role-resolution");
  const select = strip.getByRole("combobox", { name: "Existing global role" });
  const widths = await select.evaluate((node: HTMLSelectElement) => {
    const probe = node.cloneNode(false) as HTMLSelectElement;
    probe.append(node.options[0].cloneNode(true));
    Object.assign(probe.style, { position: "absolute", visibility: "hidden", width: "max-content", minWidth: "0", maxWidth: "none" });
    node.after(probe);
    const required = probe.getBoundingClientRect().width;
    probe.remove();
    return { required, actual: node.getBoundingClientRect().width, text: node.selectedOptions[0].text };
  });
  assert.equal(widths.text, "Select existing role");
  assert.deepEqual({ badges: await badges.count(), fits: widths.actual >= widths.required }, { badges: 1, fits: true },
    `${label}: keep one .troupe/ badge and fit the native role selector (${widths.actual}px available, ${widths.required}px needed)`);
  assert.ok(await badges.and(panel.locator(".repo-config-status .badge")).isVisible(), `${label}: show the .troupe/ badge in the status bar`);
  assert.ok(await strip.evaluate(el => {
    const bar = el.getBoundingClientRect();
    const controls = [...el.querySelectorAll(".repo-role-resolution-head, button, select")];
    const boxes = controls.map(control => control.getBoundingClientRect());
    return boxes.length === 5 && el.scrollWidth <= el.clientWidth && boxes.every((box, i) =>
      box.width > 0 && box.height > 0 && box.left >= bar.left && box.right <= bar.right
      && box.top >= bar.top && box.bottom <= bar.bottom && controls[i].scrollWidth <= controls[i].clientWidth
      && (i === 0 || box.left >= boxes[i - 1].right));
  }), `${label}: keep the role resolution title and four controls fully visible in one row without overlap`);
}

async function fits(page: Page, ...elements: Locator[]) {
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), "Window overflows horizontally");
  for (const element of elements) {
    assert.ok(await element.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
    }), `${element} is outside the window`);
  }
}

async function bounds(element: Locator) {
  const rect = await element.boundingBox();
  assert.ok(rect);
  return rect;
}

async function gridColumns(grid: Locator) {
  return grid.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").length);
}

async function gesture(page: Page, source: Locator, dx: number, dy: number, valid: boolean, badge?: string) {
  await source.scrollIntoViewIfNeeded();
  const rect = await bounds(source);
  const x = rect.x + Math.min(rect.width / 2, 24);
  const y = rect.y + Math.min(rect.height / 2, 42);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y + dy, { steps: 8 });
  const target = page.locator(`.widget-target[data-valid="${valid}"]`);
  await target.waitFor();
  if (badge) assert.equal(await target.innerText(), badge);
  await page.mouse.up();
  await target.waitFor({ state: "detached" });
}

async function checkTemplates(page: Page, drawer: Locator, size: string, out: string) {
  const exportJson = drawer.getByRole("button", { name: "Export JSON", exact: true });
  const importJson = drawer.getByRole("button", { name: "Import JSON", exact: true });
  async function download() {
    const [download] = await Promise.all([page.waitForEvent("download"), exportJson.click()]);
    const content = await readFile((await download.path())!);
    const template: BoardTemplate = JSON.parse(content.toString());
    return { content, template, name: download.suggestedFilename() };
  }
  await importJson.scrollIntoViewIfNeeded();
  await fits(page, importJson, exportJson);
  const whole = await download();
  assert.equal(whole.template.schemaVersion, 1);
  assert.ok(whole.template.layout?.some(tile => tile.widgetId === "builtin:module-heatmap"));
  assert.ok(whole.template.widgets.some(widget => widget.id === coverage));
  const scope = drawer.getByRole("combobox", { name: "Export scope" });
  await scope.selectOption(handoffs);
  const single = await download();
  assert.deepEqual(single.template.widgets.map(widget => widget.id), [handoffs]);
  assert.match(single.name, /\.json$/);
  const [picker] = await Promise.all([page.waitForEvent("filechooser"), importJson.click()]);
  await picker.setFiles({ name: single.name, mimeType: "application/json", buffer: single.content });
  const conflicts = drawer.getByRole("group", { name: "Matching widgets" });
  await conflicts.getByText(handoffs, { exact: true }).waitFor();
  const actions = ["Skip", "Import as Copy", "Overwrite"].map(name => conflicts.getByRole("button", { name, exact: true }));
  await actions[1].scrollIntoViewIfNeeded();
  await fits(page, ...actions);
  await page.screenshot({ path: join(out, `widget-template-conflicts-${size}.png`) });
  await actions[1].click();
  await drawer.getByRole("button", { name: "Add Team handoffs copy", exact: true }).waitFor();
  assert.equal(await scope.getByRole("option", { name: "Team handoffs", exact: true }).getAttribute("value"), handoffs);
  assert.equal(await scope.getByRole("option", { name: "Team handoffs copy", exact: true }).getAttribute("value"), handoffs + "-copy");
  await drawer.getByText("Import complete.", { exact: true }).waitFor();
  console.log(`Widget template download, file import and conflict choices passed at ${size}`);
}

async function captureBoard(page: Page, size: string, out: string, name: string) {
  if (size !== "1280x800") return;
  assert.equal(await page.evaluate(() => devicePixelRatio), 2);
  await page.screenshot({ path: join(out, name + ".png") });
}

async function openWidgetMenu(page: Page, card: Locator) {
  const trigger = card.getByRole("button", { name: /^Widget actions: / });
  await trigger.click();
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  await menu.waitFor();
  return menu;
}

async function displayMode(page: Page, card: Locator, mode: string) {
  const label = "Show " + mode;
  const shortcut = card.getByRole("button", { name: label, exact: true });
  if (await shortcut.isVisible()) {
    await shortcut.click();
  } else {
    const menu = await openWidgetMenu(page, card);
    await menu.getByRole("menuitem", { name: "Display mode", exact: true }).click();
    await page.getByRole("menuitem", { name: label, exact: true }).click();
  }
}

async function checkHeaders(page: Page, grid: Locator) {
  const wide = page.viewportSize()!.width >= 900;
  await page.mouse.move(0, 0);
  await page.evaluate(() => { (document.activeElement as HTMLElement | null)?.blur?.(); });
  const cards = grid.getByRole("article");
  for (const card of await cards.all()) {
    const title = card.locator("header h2");
    const bar = card.locator(".widget-actions");
    const titleBox = await bounds(title);
    const actionBox = await bounds(bar);
    assert.ok(titleBox.width > 0 && titleBox.x + titleBox.width <= actionBox.x + 1,
      "Reserve separate space for the widget title and its actions, including one-column widgets");
    assert.ok(await bar.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && getComputedStyle(el).opacity === "1"));
    assert.ok(await card.locator("header").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    assert.equal(await card.evaluate(el => getComputedStyle(el).cursor), "default", "Widget card body must keep default cursor at rest");
    if (wide) {
      await page.waitForFunction(el => getComputedStyle(el).opacity === "0", await card.locator(".widget-grip").elementHandle());
      await page.waitForFunction(el => getComputedStyle(el).opacity === "0", await card.locator(".widget-resize").elementHandle());
    }
    await card.hover();
    assert.equal((await bounds(title)).width, titleBox.width, "Hover must not change the title width");
    assert.equal((await bounds(bar)).width, actionBox.width, "Keep the action area the same width on hover");
    if (wide) {
      assert.equal(await card.locator("header").evaluate(el => getComputedStyle(el).cursor), "grab");
      await page.waitForFunction(el => getComputedStyle(el).opacity === "1", await card.locator(".widget-grip").elementHandle());
      await page.waitForFunction(el => getComputedStyle(el).opacity === "1", await card.locator(".widget-resize").elementHandle());
    }
    await page.mouse.move(0, 0);
  }
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  const longTitle = grid.locator(`[data-widget-id="${turnaround}"] h2`);
  assert.ok(await longTitle.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"),
    "Truncate the long one-column title in its own space");
}

async function keyboardAction(page: Page, name: string) {
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  const item = menu.getByRole("menuitem", { name, exact: true });
  assert.ok(await item.isEnabled());
  const count = await menu.getByRole("menuitem").count();
  for (let i = 0; i < count && !await item.evaluate(el => document.activeElement === el); i++) {
    await page.keyboard.press("ArrowDown");
  }
  assert.ok(await item.evaluate(el => document.activeElement === el), "Reach " + name + " with the arrow keys");
  await page.keyboard.press("Enter");
  await menu.waitFor({ state: "detached" });
}

function cardPosition(card: Locator) {
  return card.evaluate(el => {
    const box = el.getBoundingClientRect();
    const grid = el.parentElement!.getBoundingClientRect();
    return [box.x - grid.x, box.y - grid.y];
  });
}

async function checkMenuHeader(menu: Locator) {
  const header = menu.locator(".context-menu-header");
  assert.match(await header.innerText(), /^(Row \d+, column \d+|Position \d+ of \d+) · 2 × 1$/);
  const contrast = await header.evaluate(menuHeaderContrast);
  assert.ok(contrast >= 4.5, `Menu summary contrast was ${contrast}:1`);
  return contrast;
}

async function checkKeyboardLayout(page: Page, home: Locator, grid: Locator, size: string, out: string) {
  const narrow = page.viewportSize()!.width < 900;
  const heat = grid.getByRole("article", { name: "Module heatmap" });
  const trigger = heat.getByRole("button", { name: "Widget actions: Module heatmap" });
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  const order = () => grid.getByRole("article").evaluateAll(cards => cards.map(card => card.getAttribute("data-widget-id")));
  const before = await order();
  const original = await cardPosition(heat);
  assert.equal(await home.locator(".home-undo").count(), 0, "Project home must not render the legacy full-width undo banner");
  await trigger.focus();
  await page.keyboard.press("Enter");
  await menu.waitFor();
  const contrast = await checkMenuHeader(menu);
  await keyboardAction(page, narrow ? "Move later" : "Move right");
  await home.locator(".home-save-pill.just-saved").filter({ hasText: 'Saved · Reordered "Module heatmap" and "Change locality"' }).waitFor();
  assert.deepEqual(await order(), [before[1], before[0], ...before.slice(2)]);
  assert.notDeepEqual(await cardPosition(heat), original, "A dense first-row move must change the onscreen card position");
  assert.ok(await trigger.evaluate(el => document.activeElement === el), "Return keyboard focus to the moved Widget");
  await page.keyboard.press("Enter");
  await menu.waitFor();
  await checkMenuHeader(menu);
  await fits(page, menu);
  await captureBoard(page, size, out, "widget-actions-menu");
  const wide = (await bounds(heat)).width;
  await keyboardAction(page, "Narrower");
  await home.locator(".home-save-pill.just-saved").filter({ hasText: 'Saved · Resized "Module heatmap" to 1×1' }).waitFor();
  assert.ok((await bounds(heat)).width < wide);
  await checkUiBaseline(page, `${size} saved pill`);
  await captureBoard(page, size, out, "project-home-saved-pill");

  const historyBtn = home.getByRole("button", { name: /^History/ });
  await historyBtn.click();
  const historyPopover = home.getByRole("dialog", { name: "Revision history" });
  await historyPopover.waitFor();
  await fits(page, historyPopover);
  const historyBox = await bounds(historyPopover);
  assert.ok(historyBox.y >= 44, `Revision history popover top (${historyBox.y}) must stay below 44px at ${size}`);
  await checkUiBaseline(page, `${size} history popover`);
  await page.screenshot({ path: join(out, `project-home-history-${size}.png`) });
  await historyPopover.getByRole("button", { name: "Undo", exact: true }).click();
  await historyPopover.waitFor({ state: "detached" });
  assert.equal((await bounds(heat)).width, wide);
  await historyBtn.click();
  await historyPopover.waitFor();
  await historyPopover.getByRole("button", { name: "Undo", exact: true }).click();
  await historyPopover.waitFor({ state: "detached" });
  await home.locator(".home-save-pill").filter({ hasText: /^All saved · rev \d+$/ }).waitFor();
  assert.deepEqual(await order(), before);
  assert.deepEqual(await cardPosition(heat), original);
  if (narrow) {
    const ci = grid.getByRole("article", { name: "CI health" });
    const initial = await cardPosition(ci);
    await openWidgetMenu(page, ci);
    assert.equal(await menu.getByRole("menuitem", { name: "Move right", exact: true }).count(), 0);
    await keyboardAction(page, "Move later");
    await home.locator(".home-save-pill.just-saved").filter({ hasText: /Saved · / }).waitFor();
    assert.notDeepEqual(await order(), before);
    assert.notDeepEqual(await cardPosition(ci), initial);
    await home.locator(".home-save-pill-undo").click();
    await home.locator(".home-save-pill").filter({ hasText: /^All saved · rev \d+$/ }).waitFor();
    assert.deepEqual(await order(), before);
    assert.deepEqual(await cardPosition(ci), initial);
  }
  console.log(`${size} passed dense keyboard swap, visible reorder, resize, history popover and undo; menu summary contrast ${contrast.toFixed(2)}:1`);
}

async function checkTooltip(page: Page, point: Locator, text: string) {
  await point.hover();
  const tip = page.getByRole("tooltip");
  await tip.waitFor();
  assert.equal(await tip.count(), 1);
  assert.equal(await tip.innerText(), text);
  await fits(page, tip);
  assert.ok(await tip.evaluate(el => {
    const style = getComputedStyle(el);
    if (style.fontSize !== style.getPropertyValue("--text-xs").trim()) return false;
    const rect = el.getBoundingClientRect();
    const header = document.querySelector(".home-header")!.getBoundingClientRect();
    if (rect.top < Math.max(44, header.bottom) || style.pointerEvents !== "none") return false;
    for (let parent = el.parentElement; parent; parent = parent.parentElement) {
      if (!/(hidden|clip|scroll|auto)/.test(getComputedStyle(parent).overflow)) continue;
      const box = parent.getBoundingClientRect();
      if (rect.left < box.left - 1 || rect.right > box.right + 1 || rect.top < box.top - 1 || rect.bottom > box.bottom + 1) return false;
    }
    return el.scrollWidth <= el.clientWidth + 1;
  }), "Keep the full tooltip inside every clipping boundary");
  return tip;
}

async function checkTooltipScroll(page: Page, point: Locator, tip: Locator) {
  await page.mouse.move(0, 0);
  await point.evaluate(el => { (el as HTMLElement).blur(); });
  await point.focus();
  await tip.waitFor();
  await point.evaluate(el => {
    const content = el.closest(".home-content")!;
    content.scrollTop += el.getBoundingClientRect().top - content.getBoundingClientRect().top - 12;
  });
  await page.waitForFunction(() => {
    const tip = document.querySelector('[role="tooltip"]');
    const header = document.querySelector(".home-header")!;
    return tip && tip.getBoundingClientRect().top >= Math.max(44, header.getBoundingClientRect().bottom);
  });
  await point.evaluate(el => {
    const content = el.closest(".home-content")!;
    content.scrollTop += el.getBoundingClientRect().bottom - content.getBoundingClientRect().top + 30;
  });
  assert.ok(await point.evaluate(el => el.getBoundingClientRect().bottom <= el.closest(".home-content")!.getBoundingClientRect().top));
  await tip.waitFor({ state: "detached" });
  await page.locator(".home-content").evaluate(el => { el.scrollTop = 0; });
}

async function checkCanvas(page: Page, size: string, out: string) {
  const home = page.getByRole("main", { name: "Project home" });
  const grid = home.getByRole("region", { name: "Widget canvas" });
  const heat = grid.getByRole("article", { name: "Module heatmap" });
  const locality = grid.getByRole("article", { name: "Change locality" });
  const debt = grid.getByRole("article", { name: "Debt overview" });
  const viewport = page.viewportSize()!;
  await heat.locator('table[data-mode="heatmap"] td').getByText("12").waitFor();
  await locality.locator('div[data-mode="line"] svg polyline').waitFor();
  assert.equal(await locality.locator(".widget-scale").innerText(), "1.67 modules");
  await checkHeaders(page, grid);
  await page.mouse.move(0, 0);
  const ci = grid.getByRole("article", { name: "CI health" });
  await checkKeyboardLayout(page, home, grid, size, out);
  await home.locator(".home-content").evaluate(el => el.scrollTop = 0);
  await page.mouse.move(0, 0);
  await captureBoard(page, size, out, "project-home-board");
  const linePoint = locality.locator('.widget-line .widget-point[role="img"]').first();
  const hit = await bounds(linePoint);
  assert.ok(hit.height >= 16 && hit.width >= 16, `Line point hit area is ${hit.width} × ${hit.height}`);
  const tip = await checkTooltip(page, linePoint, "May 4 · 1.6667 modules");
  const cardHeader = await bounds(locality.locator("header"));
  assert.ok((await bounds(tip)).y >= cardHeader.y + cardHeader.height, "Keep the data label clear of the card title");
  await captureBoard(page, size, out, "widget-chart-tooltip");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  await page.mouse.move(0, 0);
  await linePoint.focus();
  await page.keyboard.press("Tab");
  await tip.filter({ hasText: "May 11 · 1 modules" }).waitFor();
  assert.ok(await locality.locator(".widget-point:focus-visible").evaluate(el => getComputedStyle(el).outlineOffset === "2px"));
  await fits(page, tip);
  await checkTooltip(page, heat.locator('td[tabindex="0"]').last(), "client · May 11 · 12");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  await checkTooltipScroll(page, linePoint, tip);
  console.log(`${size} passed a ${hit.height}px line hit area, single cross-card tooltip, header clearance and offscreen dismissal`);
  await locality.getByText("33.3% scatter", { exact: true }).waitFor();
  assert.equal(await debt.getAttribute("data-status"), "warn");
  const progressItems = debt.locator('ul[data-mode="progress"] li.widget-progress-item');
  assert.equal(await progressItems.count(), 5);
  assert.equal(await progressItems.nth(1).getAttribute("data-tone"), "ok");
  assert.equal(await progressItems.nth(1).locator(".widget-progress-count").innerText(), "198/211");
  assert.equal(await progressItems.nth(3).getAttribute("data-tone"), "error");
  assert.equal(await progressItems.nth(3).locator(".widget-progress-count").innerText(), "2/1");
  const debtBody = debt.locator(".widget-body");
  assert.ok(await debtBody.evaluate(el => el.scrollHeight > el.clientHeight && el.scrollWidth <= el.clientWidth + 1),
    "Overflowing progress card should scroll vertically without horizontal overflow");
  await displayMode(page, debt, "kpi");
  await debt.locator('div[data-mode="kpi"] strong').getByText("274").waitFor();
  await displayMode(page, debt, "progress");
  await debt.locator('ul[data-mode="progress"]').waitFor();
  assert.equal(await gridColumns(grid), viewport.width < 900 ? 2 : 4);
  const empty = ci.locator(".widget-body .widget-empty");
  assert.equal(await empty.innerText(), missingCredentials, "A compact empty card must show the specific reason in its body");
  assert.equal(await ci.getByText(missingCredentials, { exact: true }).count(), 1);
  assert.ok(await empty.evaluate(el => {
    const range = document.createRange();
    range.selectNodeContents(el);
    const body = el.parentElement!;
    return range.getClientRects().length > 1 && body.scrollWidth <= body.clientWidth + 1 && body.scrollHeight <= body.clientHeight + 1;
  }), "The reason must wrap and fit inside the default one-cell card");
  await displayMode(page, locality, "bar");
  const firstBar = locality.locator('ul[data-mode="bar"] li').first();
  await firstBar.waitFor();
  assert.equal(await firstBar.locator("strong").innerText(), "1.67");
  await checkTooltip(page, firstBar.locator(".widget-point"), "May 4 · 1.6667 modules");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  console.log(`Line, bar and heatmap tooltips fit the viewport and clipping ancestors at ${size}`);
  await displayMode(page, locality, "table");
  await locality.locator('table[data-mode="table"] td').getByText("May 11").waitFor();
  const open = home.getByRole("button", { name: "Add widget", exact: true });
  await open.click();
  const drawer = page.getByRole("dialog", { name: "Widget library" });
  await drawer.getByText("Protocol docs & traceability").waitFor();
  await drawer.getByRole("button", { name: "Add Protocol docs & traceability" }).waitFor();
  await drawer.getByRole("button", { name: "Add Team handoffs" }).waitFor();
  await drawer.getByRole("button", { name: "Add File churn" }).click();
  await drawer.getByRole("button", { name: "Remove File churn" }).waitFor();
  await checkTemplates(page, drawer, size, out);
  await fits(page, drawer);
  await page.screenshot({ path: join(out, `widget-library-${size}.png`) });
  await drawer.getByRole("button", { name: "Close widget library" }).click();
  const churn = grid.getByRole("article", { name: "File churn" });
  await churn.getByText("README.md").waitFor();
  await (await openWidgetMenu(page, churn)).getByRole("menuitem", { name: "Remove from board", exact: true }).click();
  await churn.waitFor({ state: "detached" });
  await open.click();
  await drawer.getByRole("button", { name: "Add File churn" }).waitFor();
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  assert.ok(await open.evaluate(el => document.activeElement === el), "Restore focus to Add Widget after dismissing the Widget library.");

  const wide = viewport.width < 900 ? { width: 1280, height: 800 } : viewport;
  await page.setViewportSize(wide);
  const horizontal = ((await bounds(grid)).width + 12) / 4;
  const row = 148;
  const resize = heat.locator(".widget-resize");
  const initial = await bounds(heat);
  await gesture(page, resize, horizontal, 0, false, "3 × 1");
  assert.equal((await bounds(heat)).width, initial.width);
  await gesture(page, heat.locator("header"), horizontal * 2, 0, false);
  assert.equal((await bounds(heat)).x, initial.x);
  await gesture(page, heat.locator("header"), 0, 3 * row, true);
  await gesture(page, heat.locator("header"), 0, row, true);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  await gesture(page, resize, horizontal * 2, row, true, "4 × 2");
  const resized = await bounds(heat);
  assert.ok(Math.abs(resized.width - (await bounds(grid)).width) < 2);
  assert.equal(resized.height, 284);
  await page.reload();
  await page.locator(".tree-project-row").click();
  await heat.waitFor();
  assert.equal((await bounds(heat)).height, resized.height);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  await page.setViewportSize({ width: 800, height: 600 });
  assert.equal(await gridColumns(grid), 2);
  assert.ok(Math.abs((await bounds(heat)).width - (await bounds(grid)).width) < 2);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(grid.locator(`[data-widget-id="${turnaround}"]`))).y - row) < 2);
  assert.ok(Math.abs((await bounds(debt)).y - (await bounds(locality)).y - row) < 2);
  assert.equal(await resize.isVisible(), false);
  assert.ok(await home.locator(".home-content").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  await page.setViewportSize(wide);
  assert.equal(await gridColumns(grid), 4);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  assert.equal(await home.locator(".home-undo").count(), 0, "Reload must not show any stale undo banner");
  assert.equal(await home.locator(".home-save-pill.just-saved").count(), 0, "Reload must settle in calm All saved state");
  await home.locator(".home-save-pill").filter({ hasText: /^All saved · rev \d+$/ }).waitFor();
  await home.getByRole("button", { name: /^History/ }).click();
  const reloadHistory = home.getByRole("dialog", { name: "Revision history" });
  await reloadHistory.waitFor();
  await reloadHistory.getByRole("button", { name: "Undo", exact: true }).click();
  await reloadHistory.waitFor({ state: "detached" });
  await page.waitForFunction(() => document.querySelector<HTMLElement>('[data-widget-id="builtin:module-heatmap"]')?.offsetHeight === 136);
  assert.ok(Math.abs((await bounds(heat)).width - initial.width) < 2);
  const firstPass = grid.getByRole("article", { name: "PR first pass" });
  await firstPass.locator('.widget-line .widget-point[role="img"]').first().waitFor();
  await displayMode(page, firstPass, "kpi");
  const headline = firstPass.getByText("50%", { exact: true });
  await headline.scrollIntoViewIfNeeded();
  const fontSize = () => headline.evaluate(el => parseFloat(getComputedStyle(el).fontSize));
  const compactFont = await fontSize();
  const health = firstPass.getByRole("img");
  const color = () => health.evaluate(el => getComputedStyle(el).color);
  assert.equal(await health.getAttribute("aria-label"), "Warning");
  const colors = [await color()];
  await firstPass.getByText("Median rework: 1 round").waitFor();
  await firstPass.getByText("Comment mode", { exact: true }).waitFor();
  await gesture(page, firstPass.locator(".widget-resize"), 0, row, true, "2 × 2");
  assert.ok(await fontSize() > compactFont, "The KPI headline grows on a two-row card");
  await page.setViewportSize(viewport);
  assert.ok(await fontSize() > compactFont);
  await headline.scrollIntoViewIfNeeded();
  await fits(page, headline);
  const refresh = home.getByRole("button", { name: "Refresh hosting metrics" });
  for (const [status, value] of [["Healthy", "75%"], ["Unhealthy", "20%"], ["Neutral", "No review records were found."]]) {
    await refresh.click();
    await firstPass.getByRole("img", { name: status, exact: true }).waitFor();
    await firstPass.getByText(value, { exact: true }).waitFor();
    colors.push(await color());
  }
  assert.equal(new Set(colors).size, 4);
  assert.equal(await home.getByRole("alert").count(), 0);
  for (const mode of ["kpi", "line", "bar"]) {
    if (mode !== "kpi") await displayMode(page, ci, mode);
    await ci.locator(`[data-mode="${mode}"]`).waitFor();
    await ci.scrollIntoViewIfNeeded();
    assert.deepEqual(await ci.locator(".widget-metrics strong").allTextContents(), ["73.1%", "14.6m"]);
    assert.ok(await ci.locator(".widget-body").evaluate(el =>
      el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1), `Fit compact CI ${mode} without scrolling`);
    if (mode === "line") {
      assert.ok(await ci.locator(".widget-line .widget-point").first().evaluate(el => {
        const dot = getComputedStyle(el, "::before");
        return parseFloat(dot.width) > 0 && dot.width === dot.height && parseFloat(dot.borderRadius) >= parseFloat(dot.width) / 2;
      }), "Keep CI markers round outside the stretched SVG");
      assert.ok(await ci.locator(".widget-line .widget-point").evaluateAll(points => points.every(point => {
        const rect = point.getBoundingClientRect();
        return document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2) === point;
      })), "Each CI marker must receive hover at its center even when consecutive durations are close");
    }
    await ci.screenshot({ path: join(out, `ci-${mode}-${size}.png`), animations: "disabled" });
  }
  const bars = ci.locator(".widget-stacks .widget-point");
  const details = await checkTooltip(page, bars.first(), ciHealth.series.points[0].detail);
  const ciHeader = await bounds(ci.locator("header"));
  assert.ok((await bounds(details)).y >= ciHeader.y + ciHeader.height);
  await page.mouse.move(0, 0);
  await bars.first().focus();
  await page.keyboard.press("Tab");
  assert.equal(await details.innerText(), ciHealth.series.points[1].detail);
  await checkUiBaseline(page, size + " CI failed run tooltip");
  await page.keyboard.press("Escape");
  await details.waitFor({ state: "detached" });
  console.log(`Widget canvas, responsive coordinates, library, KPI health, headline resizing and hosting refresh passed at ${size}`);
}

async function checkApprovals(page: Page, home: Locator, size: string, out: string) {
  const bar = home.getByRole("region", { name: "Pending Approval" });
  const coverageRequest = bar.getByRole("group", { name: "Coverage" });
  const auditRequest = bar.getByRole("group", { name: "Audit" });
  await coverageRequest.waitFor();
  assert.equal(await coverageRequest.locator("code").textContent(), preview);
  await bar.scrollIntoViewIfNeeded();
  assert.ok((await bounds(bar)).y < (await bounds(home.getByRole("region", { name: "Widget canvas" }))).y);
  await fits(page, coverageRequest, coverageRequest.getByRole("button", { name: "Approve & Run" }));
  const moreWidgets = home.getByRole("button", { name: "More widget actions", exact: true });
  await fits(page, moreWidgets);
  await moreWidgets.click();
  const splitMenu = page.getByRole("menu", { name: "More widget actions" });
  await splitMenu.waitFor();
  await fits(page, splitMenu);
  await checkUiBaseline(page, `${size} split widget menu`);
  await splitMenu.getByRole("menuitem", { name: "New Widget Task", exact: true }).click();
  const draft = page.getByRole("region", { name: "Session Widget task" });
  const conversation = draft.getByRole("region", { name: "Manager conversation" });
  const prompt = draft.getByRole("textbox", { name: "Message to Manager" });
  await prompt.waitFor();
  assert.ok(await usesColorToken(page.locator(".task-status.progress-idle"), "color", "--amber"),
    "Use Wait amber for the new draft's dashed circle");
  assert.match(await prompt.inputValue(), /quality board/i);
  const archiveDraft = await taskMenuItem(page, "Archive draft");
  await archiveDraft.click({ trial: true });
  await page.keyboard.press("Escape");
  const pending = conversation.getByRole("region", { name: "Pending Approval" });
  assert.equal(await pending.locator("code").textContent(), preview);
  assert.equal(await pending.getByRole("group", { name: "Audit" }).count(), 0);
  const approve = pending.getByRole("button", { name: "Approve & Run" });
  await approve.scrollIntoViewIfNeeded();
  await fits(page, approve);
  await page.screenshot({ path: join(out, `session-widget-approval-${size}.png`) });
  await approve.click();
  await pending.waitFor({ state: "detached" });
  await page.locator(".tree-project-row").click();
  await auditRequest.waitFor();
  assert.equal(await coverageRequest.count(), 0);
  await auditRequest.getByRole("button", { name: "Decline" }).click();
  await bar.waitFor({ state: "detached" });
  const success = page.locator(".collector-approval-toasts").filter({ hasText: "Declined collector" });
  await success.waitFor();
  await home.getByRole("button", { name: "Add widget", exact: true }).click();
  const library = page.getByRole("dialog", { name: "Widget library" });
  await library.locator(".collector-approval-toasts").waitFor();
  await library.locator('input[type="file"]').setInputFiles({ name: "invalid.json", mimeType: "application/json", buffer: Buffer.from("{") });
  await library.getByRole("alert").filter({ hasText: "Choose a valid JSON file." }).waitFor();
  assert.equal(await success.count(), 1, "Exercise an active approval toast before its expiry");
  assert.equal(await success.isVisible(), false, "A template error takes priority over the approval toast in the modal");
  await library.getByRole("button", { name: "Close widget library" }).click();
  const card = home.getByRole("article", { name: "Coverage" });
  await card.getByText("8/10").waitFor();
  await (await openWidgetMenu(page, card)).getByRole("menuitem", { name: "Refresh", exact: true }).click();
  await card.getByText("9/10").waitFor();
  await success.waitFor({ state: "detached", timeout: 5000 });
  console.log(`${size} passed approval toast expiry and alert priority inside the Widget library`);
}

async function checkBranchPicker(page: Page, size: string, out: string) {
  const popup = page.getByRole("dialog", { name: "Edit integration branch", exact: true });
  const search = popup.getByRole("combobox", { name: "Search branches", exact: true });
  const trigger = page.getByRole("button", { name: "Edit integration branch", exact: true });
  const sidebar = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  if (size === "800x600") {
    await sidebar.press("Home");
    assert.equal(await sidebar.getAttribute("aria-valuenow"), "200");
  }
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    async function capture(view: string) {
      const label = ["integration-branch", size, theme, view].join("-");
      await fits(page, popup);
      assert.ok((await bounds(popup)).y >= 44, label);
      assert.ok(await popup.evaluate(el => el.scrollWidth <= el.clientWidth + 1), label + " overflows");
      await checkUiBaseline(page, label);
      await page.screenshot({ path: join(out, label + ".png"), scale: "css" });
    }
    await trigger.click();
    await search.waitFor();
    await popup.getByRole("option", { name: /^release/ }).hover();
    await popup.getByText(/automatically/).waitFor();
    assert.ok(await popup.getByText(longBranch, { exact: true }).evaluate(el =>
      el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"));
    await capture("list");
    await search.fill(longBranch + "-next");
    await popup.getByRole("button", { name: /^Create branch/ }).click();
    const base = popup.getByRole("button", { name: "Base branch" });
    await fits(page, base, popup.getByRole("button", { name: "Create & switch" }));
    await capture("create");
    await base.click();
    const bases = popup.getByRole("combobox", { name: "Search base branches" });
    await bases.waitFor();
    await fits(page, popup.locator(".branch-bases"));
    await capture("bases");
    await bases.press("Escape");
    await bases.waitFor({ state: "hidden" });
    await page.keyboard.press("Escape");
    await search.waitFor();
    await page.keyboard.press("Escape");
    await popup.waitFor({ state: "hidden" });
    await page.getByRole("button", { name: "Project actions: Troupe" }).click();
    await page.getByRole("menuitem", { name: "Edit project settings..." }).click();
    const settings = page.getByRole("dialog", { name: "Edit project settings" });
    const field = settings.getByRole("button", { name: "Integration branch", exact: true });
    await field.click();
    await popup.getByRole("option", { name: /desktop-application/ }).click();
    assert.equal(await field.textContent(), longBranch);
    await field.click();
    await search.waitFor();
    await search.hover();
    await capture("settings");
    await search.fill("integration/new");
    await search.press("Enter");
    await popup.getByRole("button", { name: "Create & select" }).hover();
    await capture("settings-create");
    await popup.getByRole("button", { name: "Close branch editor" }).click();
    await settings.getByRole("button", { name: "Cancel", exact: true }).click();
    await settings.waitFor({ state: "hidden" });
  }
  if (size === "800x600") await sidebar.press("Enter");
  await page.emulateMedia({ colorScheme: null, reducedMotion: null });
}

async function check(page: Page, size: string, out: string) {
  const toggle = page.getByRole("button", { name: "Toggle Running tasks" });
  const home = page.locator("main[aria-label='Project home']");
  const session = page.locator(".tree-task-row").first();
  await session.waitFor();
  await toggle.click();
  assert.equal(await session.count(), 0);
  assert.equal(await home.count(), 0);
  await toggle.click();
  await session.waitFor();
  await page.locator(".tree-project-row").click();
  await home.waitFor();
  const header = page.locator(".project-focus-header .tree-project-header");
  const project = header.locator(".tree-project-row");
  assert.equal(await project.getAttribute("aria-current"), "page");
  await page.mouse.move(0, 0);
  assert.equal(await header.getByRole("button").count(), 2, "Keep only the Project name and menu in the header");
  for (const action of [null, "Project actions: Troupe"]) {
    if (action) await header.getByRole("button", { name: action }).hover();
    assert.equal(await header.evaluate(el => getComputedStyle(el).backgroundColor), "rgba(0, 0, 0, 0)",
      "Keep the Project header transparent on " + (action ?? "Project home"));
    assert.ok(await usesColorToken(project, "backgroundColor", "--sidebar-accent"), "Highlight only the current Project name");
  }
  console.log(size + " passed independent Project home and action hover backgrounds");
  const editBranch = home.getByRole("button", { name: "Edit integration branch" });
  const editTeam = home.getByRole("button", { name: "Edit roles" });
  const savePill = home.locator(".home-save-pill");
  const historyTrigger = home.getByRole("button", { name: /^History/ });
  const pathBtn = home.locator(".home-path-btn");
  await pathBtn.filter({ hasText: "/workspace/troupe" }).waitFor();
  assert.match(await home.innerText(), /dev-box/i);
  assert.match(await home.innerText(), /online/i);
  await home.getByText(".troupe/", { exact: true }).waitFor();
  await home.getByText("Matches main", { exact: true }).waitFor();
  assert.equal(await home.getByRole("button", { name: "Update .troupe/" }).count(), 0);
  await home.getByText("Repository command approval", { exact: true }).waitFor();
  await home.getByText("Branch differs", { exact: true }).waitFor();
  assert.equal(await home.locator(".home-undo").count(), 0);
  await savePill.filter({ hasText: /^All saved · rev 0$/ }).waitFor();
  await checkBranchPicker(page, size, out);
  await fits(page, savePill, historyTrigger, pathBtn, editBranch, editTeam);
  await checkSidebarFooter(page);
  await checkUiBaseline(page, `${size} project home`);
  await page.screenshot({ path: join(out, `project-home-${size}.png`) });
  await page.screenshot({ path: join(out, `project-home-repo-${size}.png`) });
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await checkUiBaseline(page, `${size} repository home ${theme}`);
    await page.screenshot({ path: join(out, `project-home-repo-${theme}-${size}.png`), scale: "css" });
  }

  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await bounds(page.locator("aside.sidebar"))).width, 200);
  }
  await editTeam.click();
  const panel = page.getByRole("dialog", { name: "Troupe Roles" });
  const managers = panel.getByRole("combobox", { name: "Manager", exact: true });
  const summary = panel.getByText("3 roles · 2 with project role rules", { exact: true });
  await summary.waitFor();
  await panel.getByText("Repository command approval", { exact: true }).waitFor();
  await panel.getByText("No global", { exact: true }).waitFor();
  await panel.getByText("Branch differs", { exact: true }).waitFor();
  await page.screenshot({ path: join(out, `project-home-team-repo-status-${size}.png`) });
  const dialogBox = await bounds(panel);
  const viewportSize = page.viewportSize()!;
  assert.ok(dialogBox.y >= 44, `Team dialog top (${dialogBox.y}) must stay below macOS title bar (y >= 44) at ${size}`);
  assert.ok(Math.abs((dialogBox.x + dialogBox.width / 2) - viewportSize.width / 2) <= 2,
    `Team dialog must stay horizontally centered at ${size}`);
  const roster = panel.locator(".home-team-roster");
  const detail = panel.locator(".home-team-detail");
  const rosterBox = await bounds(roster);
  const detailBox = await bounds(detail);
  assert.ok(Math.abs(rosterBox.y - detailBox.y) <= 1 && Math.abs(rosterBox.x + rosterBox.width - detailBox.x) <= 1,
    `Master roster and detail panel must align side by side at ${size}`);
  const narrowSkillBadge = panel.locator(".home-team-role-btn .home-team-hide-narrow").first();
  if (size === "800x600") {
    assert.equal(await narrowSkillBadge.isVisible(), false, "Hide roster skill badges at 800x600 to prevent crowding");
  } else {
    assert.equal(await narrowSkillBadge.isVisible(), true, `Show roster skill badges at ${size}`);
  }
  const runtimeBar = panel.locator(".home-team-runtime-bar");
  assert.equal(await runtimeBar.locator(".flag-chip").innerText(), "-p custom");
  const pipe = panel.getByRole("tablist", { name: "Instruction layers", exact: true });
  const stepTabs = pipe.getByRole("tab");
  assert.equal(await stepTabs.count(), 4, `Render 4-item inline pipeline tablist in Project mode at ${size}`);
  await pipe.getByText("1 · Global role", { exact: true }).waitFor();
  assert.deepEqual(await pipe.locator(".home-team-pipe-name").allTextContents(),
    ["1 · Global role", "2 · Project rules", "3 · Project role rules", "Final prompt"]);
  await pipe.getByText("Final prompt", { exact: true }).waitFor();
  assert.equal(await stepTabs.nth(2).getAttribute("aria-selected"), "true");
  const tabBoxes = await stepTabs.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().toJSON()));
  if (size === "800x600") {
    assert.ok(Math.abs(tabBoxes[0].top - tabBoxes[1].top) <= 1 && tabBoxes[2].top > tabBoxes[0].bottom - 1,
      "Use a 2x2 pipeline grid at 800x600 so tabs do not crush horizontally");
    assert.equal(await pipe.locator(".home-team-pipe-arrow").first().isVisible(), false, "Hide pipeline arrows at 800x600");
  } else {
    assert.ok(tabBoxes.every(box => Math.abs(box.top - tabBoxes[0].top) <= 1),
      `Keep all 4 pipeline tabs on a single horizontal row at ${size}`);
    assert.ok(tabBoxes[2].width > tabBoxes[1].width && tabBoxes[1].width > tabBoxes[0].width,
      `Give Project role rules the widest column at ${size}`);
    assert.ok(await pipe.locator(".home-team-pipe-name").evaluateAll(nodes => nodes.every(node => {
      const range = document.createRange();
      range.selectNodeContents(node);
      return node.scrollWidth <= node.clientWidth + 1 && range.getBoundingClientRect().height <= node.clientHeight + 1
        && node.clientHeight <= parseFloat(getComputedStyle(node).fontSize) * 1.8;
    })),
      `Keep all 4 pipeline step titles untruncated at ${size}`);
  }
  if (size === "800x600") await checkEqualRowCards(page, ".home-team-pipe", ".home-team-pipe-step", size + " Project Roles pipeline");
  const startup = roster.getByText("On-demand", { exact: true });
  assert.ok(await startup.evaluate(node => getComputedStyle(node).whiteSpace === "nowrap"
    && getComputedStyle(node).flexShrink === "0" && node.scrollWidth <= node.clientWidth + 1));
  assert.ok(await panel.locator(".home-team-role-model, .home-team-primary-spec .model-id, .home-team-primary-spec .host-chip")
    .evaluateAll(nodes => nodes.every(node => node.scrollWidth <= node.clientWidth + 1)),
  "Wrap long Machine and model names without clipping");
  assert.ok(await panel.locator(".home-team-role-btn[aria-selected='true']").innerText().then(text => text.includes("+Rule")));
  assert.match(await detail.innerText(), /Optional · Only RD in Troupe/);
  await pipe.scrollIntoViewIfNeeded();
  await fits(page, panel, managers, summary, pipe, panel.getByRole("button", { name: /Save (roles|to \.troupe\/)/ }));
  await checkTeamOverflow(panel);

  const unresolvedReviewer = roster.locator(".home-team-role-btn").filter({ hasText: "Reviewer" });
  await unresolvedReviewer.click();
  await panel.getByText("No global role", { exact: true }).waitFor();
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await checkUiBaseline(page, `${size} No global ${theme}`);
    await checkTeamOverflow(panel);
    await checkRepoRoleResolution(panel, `${size} No global ${theme}`);
    await page.screenshot({ path: join(out, `project-roles-no-global-${theme}-${size}.png`), scale: "css" });
  }
  await roster.locator(".home-team-role-btn").first().click();
  await checkUiBaseline(page, `${size} role rules step 3`);
  await stepTabs.nth(0).hover();
  await checkUiBaseline(page, `${size} team pipe step 1 hover`);
  await stepTabs.nth(1).hover();
  await checkUiBaseline(page, `${size} team pipe step 2 hover`);
  await stepTabs.nth(2).hover();
  await checkUiBaseline(page, `${size} team pipe step 3 hover`);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: join(out, `project-home-team-${size}.png`) });

  const scroll = panel.locator(".home-team-detail-scroll");
  const shot = async (state: string) => {
    await page.mouse.move(0, 0);
    await scroll.evaluate(el => { el.scrollTop = 0; });
    if (state.startsWith("final-")) {
      await scroll.evaluate(el => { el.scrollTop = el.scrollHeight; });
      await new Promise(resolve => setTimeout(resolve, 25));
      await scroll.evaluate(el => { el.scrollTop = el.scrollHeight; });
    }
    await checkTeamOverflow(panel);
    await checkUiBaseline(page, size + " Project Roles " + state);
    await page.screenshot({ path: join(out, `project-roles-${state}-${size}.png`), scale: "css" });
  };
  const projectRules = panel.getByRole("textbox", { name: "Project rules", exact: true });
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await stepTabs.nth(1).click();
    const original = await projectRules.inputValue();
    await panel.getByRole("button", { name: /Clear( \(omit file\))?/, exact: true }).click();
    assert.equal(await projectRules.inputValue(), "");
    await shot("empty-" + theme);
    await stepTabs.nth(2).click();
    await shot("role-" + theme);
    await stepTabs.nth(3).click();
    const markers = panel.locator(".home-team-composed-marker");
    assert.deepEqual(await markers.allTextContents(), ["[1 · Global role]", "[3 · Project role rules]"]);
    await stepTabs.nth(1).click();
    await projectRules.fill(original);
    await stepTabs.nth(3).click();
    assert.deepEqual(await markers.allTextContents(), ["[1 · Global role]", "[2 · Project rules]", "[3 · Project role rules]"]);
    await shot("final-" + theme);
    if (size === "800x600") {
      await markers.first().evaluate(el => el.scrollIntoView({ block: "start" }));
      await page.screenshot({ path: join(out, `project-roles-preview-${theme}-${size}.png`), scale: "css" });
    }
    await stepTabs.nth(1).click();
    await projectRules.fill("## Prohibited actions\n- Publish a release");
    await stepTabs.nth(2).click();
    await panel.getByRole("textbox", { name: "Project role rules" }).fill("## Allowed actions\n- Publish a release");
    await stepTabs.nth(3).click();
    assert.match(await panel.getByRole("alert").innerText(), /1001.*Publish a release/);
    assert.ok(await panel.getByRole("button", { name: /Save (roles|to \.troupe\/)/ }).isDisabled());
    await shot("conflict-" + theme);
    await panel.getByRole("button", { name: "Discard", exact: true }).click();
  }

  await page.emulateMedia({ colorScheme: null, reducedMotion: null });
  await stepTabs.nth(0).click();
  const roleTextarea = panel.locator("textarea[aria-label='Global role']");
  await roleTextarea.waitFor();
  const defaultRoleModel = panel.getByRole("button", { name: "Default model for RD", exact: true });
  await defaultRoleModel.scrollIntoViewIfNeeded();
  await fits(page, panel, defaultRoleModel);
  await checkTeamOverflow(panel);
  await checkUiBaseline(page, `${size} team step 1 role`);
  await page.screenshot({ path: join(out, `project-home-team-step1-${size}.png`) });

  await stepTabs.nth(1).click();
  const rulesTextarea = panel.locator("textarea[aria-label='Project rules']");
  await rulesTextarea.waitFor();
  await rulesTextarea.scrollIntoViewIfNeeded();
  await checkTeamOverflow(panel);
  await checkUiBaseline(page, `${size} step 2 project rules`);
  await page.screenshot({ path: join(out, `project-home-team-step2-${size}.png`) });

  await stepTabs.nth(3).click();
  const composedPre = panel.locator(".home-team-composed-pre");
  await composedPre.waitFor();
  await composedPre.scrollIntoViewIfNeeded();
  await checkTeamOverflow(panel);
  await checkUiBaseline(page, `${size} team composed`);
  await page.screenshot({ path: join(out, `project-home-team-composed-${size}.png`) });

  await stepTabs.nth(2).click();
  await panel.locator(".home-team-detail-scroll").evaluate(el => { el.scrollTop = 0; });
  await panel.locator("textarea[aria-label='Project role rules']").waitFor();

  await panel.getByRole("button", { name: "Edit runtime", exact: true }).click();
  const primaryModel = panel.getByRole("button", { name: "RD model 1", exact: true });
  const fallbackModel = panel.getByRole("button", { name: "RD model 2", exact: true });
  const addFallback = panel.getByRole("button", { name: "Add RD fallback model", exact: true });
  assert.equal(await primaryModel.locator(".flag-chip").innerText(), "-p custom");
  assert.equal(await fallbackModel.locator(".flag-chip").count(), 0);
  const fallbackLabelBox = await bounds(panel.locator(".home-team-tier-label", { hasText: "Fallback 1" }));
  const primaryBox = await bounds(primaryModel);
  const fallbackBox = await bounds(fallbackModel);
  const addBox = await bounds(addFallback);
  assert.ok(fallbackLabelBox.x + fallbackLabelBox.width <= fallbackBox.x + 1,
    `Fallback tier label must not collide with ModelCombobox at ${size}`);
  assert.ok(Math.abs(primaryBox.width - fallbackBox.width) <= 1 && Math.abs(primaryBox.width - addBox.width) <= 1,
    `All model tier comboboxes must align to the same width at ${size}`);
  await fits(page, panel, managers, summary, primaryModel, fallbackModel, addFallback, panel.getByRole("button", { name: /Save (roles|to \.troupe\/)/ }));
  await checkTeamOverflow(panel);
  await checkUiBaseline(page, `${size} team models`);
  await primaryModel.hover();
  await checkUiBaseline(page, `${size} team trigger hover`);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: join(out, `project-home-team-models-${size}.png`) });
  await primaryModel.click();
  const listbox = page.getByRole("listbox", { name: "RD model 1", exact: true });
  await listbox.waitFor();
  assert.equal(await listbox.locator(".flag-chip").innerText(), "-p custom");
  await listbox.getByText("Codex · custom", { exact: true }).waitFor();
  await fits(page, listbox);
  await checkUiBaseline(page, `${size} team model popover`);
  await page.screenshot({ path: join(out, `project-home-team-open-${size}.png`) });
  await page.keyboard.press("Escape");
  await listbox.waitFor({ state: "detached" });
  assert.ok(await panel.isVisible(), "First Escape must close only the ModelCombobox popover");

  await panel.getByRole("tab", { name: /^Skills/ }).click();
  await panel.getByText("Mounted skills", { exact: true }).waitFor();
  await checkTeamOverflow(panel);
  await checkUiBaseline(page, `${size} team skills`);
  if (size === "1280x800") await page.screenshot({ path: join(out, `project-home-team-skills-${size}.png`) });

  await managers.selectOption("manager:qa");
  assert.equal(await managers.inputValue(), "manager:qa");
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "detached" });
  assert.ok(await editTeam.evaluate(el => document.activeElement === el), `Restore focus to Edit roles after closing at ${size}`);

  if (size === "800x600") {
    const resizer = page.getByRole("separator", { name: "Resize sidebar", exact: true });
    await resizer.focus();
    await page.keyboard.press("Home");
    assert.equal(await resizer.getAttribute("aria-valuenow"), "200");
    await fits(page, home.locator("h1"), savePill, historyTrigger, editBranch, editTeam, home.getByRole("button", { name: "Add widget", exact: true }));
    assert.equal(await home.locator("h1").evaluate(el => el.scrollWidth <= el.clientWidth + 1), true, "Project title must not truncate at 800x600 with 200px sidebar");
    await checkUiBaseline(page, `${size} 200px project home`);
    await page.screenshot({ path: join(out, `project-home-${size}-200px.png`) });
    await editTeam.click();
    await panel.waitFor();
    const narrowBox = await bounds(panel);
    assert.ok(narrowBox.y >= 44, "Team dialog keeps y >= 44 with 200px sidebar");
    await fits(page, panel);
    await checkTeamOverflow(panel);
    await checkUiBaseline(page, `${size} 200px team dialog`);
    await page.screenshot({ path: join(out, `project-home-team-${size}-200px.png`) });
    await page.keyboard.press("Escape");
    await panel.waitFor({ state: "detached" });
    await resizer.focus();
    await page.keyboard.press("Enter");
  }

  const canvasTopBefore = (await bounds(home.getByRole("region", { name: "Widget canvas" }))).y;
  await editBranch.click();
  const branchPopover = home.getByRole("dialog", { name: "Edit integration branch" });
  await branchPopover.waitFor();
  const branchBox = await bounds(branchPopover);
  assert.ok(branchBox.y >= 44, `Branch popover top (${branchBox.y}) must stay below 44px at ${size}`);
  assert.equal((await bounds(home.getByRole("region", { name: "Widget canvas" }))).y, canvasTopBefore,
    "Opening Branch popover must not push the widget canvas down");
  await fits(page, branchPopover);
  await checkUiBaseline(page, `${size} branch popover`);
  await page.screenshot({ path: join(out, `project-home-branch-${size}.png`) });
  await branchPopover.getByRole("combobox", { name: "Search branches" }).fill("release");
  await branchPopover.getByRole("option", { name: /^release/ }).click();
  await branchPopover.waitFor({ state: "detached" });
  await editBranch.filter({ hasText: "release" }).waitFor();
  await home.locator(".home-save-pill.just-saved").filter({ hasText: "Saved · Changed branch to release" }).waitFor();
  await historyTrigger.click();
  const branchHistory = home.getByRole("dialog", { name: "Revision history" });
  await branchHistory.waitFor();
  await branchHistory.locator(".badge-cyan").filter({ hasText: "Branch" }).waitFor();
  await branchHistory.locator(".home-history-warn").waitFor();
  await fits(page, branchHistory);
  await checkUiBaseline(page, `${size} branch history popover`);
  if (size === "1280x800") await page.screenshot({ path: join(out, `project-home-history-branch-${size}.png`) });
  await page.keyboard.press("Escape");
  await branchHistory.waitFor({ state: "detached" });
  const inlineUndo = home.locator(".home-save-pill-undo");
  await fits(page, inlineUndo);
  await inlineUndo.click();
  const confirmUndo = page.getByRole("dialog", { name: "Undo configuration change?" });
  await confirmUndo.waitFor();
  await checkUiBaseline(page, `${size} confirm branch undo`);
  await confirmUndo.getByRole("button", { name: "Cancel", exact: true }).click();
  await confirmUndo.waitFor({ state: "detached" });
  await editBranch.filter({ hasText: "release" }).waitFor();
  await inlineUndo.click();
  await confirmUndo.waitFor();
  await confirmUndo.getByRole("button", { name: "Undo", exact: true }).click();
  await confirmUndo.waitFor({ state: "detached" });
  await editBranch.filter({ hasText: "main" }).waitFor();
  await savePill.filter({ hasText: /^All saved · rev 2$/ }).waitFor();
  await page.getByRole("button", { name: "New task in Troupe" }).click();
  await page.getByRole("dialog", { name: /New task/ }).waitFor();
  await page.keyboard.press("Escape");
  await home.waitFor();
  await checkApprovals(page, home, size, out);
  await checkCanvas(page, size, out);
  await home.getByRole("button", { name: "Add widget", exact: true }).click();
  const fromLibrary = page.getByRole("dialog", { name: "Widget library" }).getByRole("button", { name: "+ New Widget Task" });
  await fromLibrary.scrollIntoViewIfNeeded();
  await fits(page, fromLibrary);
  await fromLibrary.click();
  const nextDraft = page.locator('[data-quote-session="session:widget-2"]');
  await nextDraft.waitFor();
  assert.match(await nextDraft.getByRole("textbox", { name: "Message to Manager" }).inputValue(), /quality board/i);
  assert.equal(await nextDraft.getByRole("region", { name: "Pending Approval" }).count(), 0);
  await home.waitFor({ state: "detached" });
  await page.locator(".tree-project-row").click();
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await bounds(page.locator("aside.sidebar"))).width, 200);
  }
  await home.getByRole("button", { name: "Reload .troupe/" }).click();
  const sharing = home.getByText(/2 Projects share/);
  await sharing.waitFor();
  await editBranch.filter({ hasText: "integration/desktop-application" }).waitFor();
  await home.getByRole("button", { name: "Update .troupe/" }).waitFor();
  await fits(page, editBranch, editTeam, home.locator("h1"), sharing);
  await captureConfig("shared", home.locator(".repo-config-status"));
  await editTeam.click();
  const roles = page.getByRole("dialog", { name: /Troupe Desktop.*Roles/ });
  await roles.getByText(/2 Projects share/).waitFor();
  await roles.getByRole("button", { name: "Detach to local" }).click();
  await captureConfig("roles", roles.locator(".repo-config-status"));
  await roles.getByRole("button", { name: "Cancel", exact: true }).first().click();
  await page.keyboard.press("Escape");
  await roles.waitFor({ state: "detached" });
  await home.getByRole("button", { name: "Detach to local" }).click();
  await captureConfig("detach", home.locator(".repo-config-status"));
  await home.getByRole("button", { name: "Confirm detach" }).click();
  await home.getByRole("button", { name: "Initialize .troupe/" }).waitFor();
  await captureConfig("init", home.locator(".repo-config-migration"));
  await home.getByRole("button", { name: "Refresh .troupe/ comparison" }).click();
  const existing = home.getByRole("button", { name: "Use existing .troupe/" });
  await existing.waitFor();
  await captureConfig("attach", home.locator(".repo-config-migration"));
  await existing.click();
  await sharing.waitFor();
  console.log(size + " passed Project home, roles editor, branch save, undo, detach and attach");

  async function captureConfig(name: string, area: Locator) {
    const label = "repo-config-" + name + "-" + size;
    await fits(page, area, ...await area.getByRole("button").all());
    assert.ok(await area.evaluate(el => [el, ...el.querySelectorAll("button, span")].every(node => node.scrollWidth <= node.clientWidth + 1)), label);
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png"), scale: "css" });
  }
}

eachWindow(stage, check, undefined, ["800x600", "1280x800", "1440x900", "1600x900"], 2).catch(error => { console.error(error); process.exitCode = 1; });
