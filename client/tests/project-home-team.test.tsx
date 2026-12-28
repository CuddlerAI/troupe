import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { profileDisplayName } from "../src/cli-flags";
import { ControlClient } from "../src/control-client";
import type {
  CliProfile,
  Machine,
  Manager,
  Project,
  ProjectBoardState,
  Role,
  SkillPack,
  Team,
} from "../src/generated/contract";
import { ProjectHome } from "../src/project-home";
import { TeamConfigDialog } from "../src/team-config-dialog";
import { buildModelOptions } from "../src/model-spec";
import { FakeControl, FakeRpcError } from "./fake-control";
import { click, fill } from "./dom";

interface StageOptions {
  plain?: boolean;
  multiManager?: boolean;
  projectRules?: string;
  skillPacks?: SkillPack[];
  roleDefaultModels?: Record<string, string>;
  omitDefaultModelHandler?: boolean;
  onRoleDefaultModelChange?: (roleId: string, profileId: string) => void;
  onEditProject?: () => void;
  onNotify?: (message: string, level?: "info" | "success" | "error", copyText?: string) => void;
}

function stage(t: test.TestContext, options: StageOptions = {}) {
  const control = new FakeControl();
  const machine: Machine = {
    id: "machine:gpu",
    config: { name: "gpu-box-01", canSleep: true, profileId: null },
    address: { kind: "ssh", host: "gpu-box-01" },
    connection: "online",
    setup: { kind: "ready" },
    hcVersionStatus: "supported",
    toolHealth: [],
    cliHealth: [],
  };
  const base = { machineId: machine.id, cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max" };
  const profiles: CliProfile[] = [
    { id: "p-default", config: { ...base, name: "gpu-box-01 · gpt-6.3-astra · max", flags: [] } },
    { id: "p-custom", config: { ...base, name: "custom · max", flags: ["-p", "custom"] } },
    { id: "p-work", config: { ...base, name: "Work · max", flags: ["-p", "work"] } },
    { id: "p-auto", config: { ...base, flags: ["-p", "staging"], name: profileDisplayName("gpu-box-01", { ...base, flags: ["-p", "staging"] }) } },
    { id: "p-qa", config: { ...base, name: "QA · max", flags: ["-p", "qa"] } },
    { id: "p-extra", config: { ...base, name: "Extra · max", flags: ["-p", "extra"] } },
  ];
  if (options.plain) profiles[5].config.machineId = "machine:worker";
  const rd: Role = { id: "role:rd", config: { name: "RD", instructions: "Build features cleanly.\n\n## Prohibited actions\n- Deploy", writesCode: true } };
  const reviewer: Role = { id: "role:reviewer", config: { name: "Reviewer", instructions: "Inspect diffs independently.", writesCode: false } };
  const qa: Role = { id: "role:qa", config: { name: "QA", instructions: "Verify user journeys.", writesCode: true } };
  const rolesCatalog = [rd, reviewer, qa];
  const project: Project = {
    id: "project:troupe",
    directoryKind: options.plain ? "plain" : "git",
    hostingAccess: "ready",
    config: {
      name: "Troupe",
      primaryMachineId: machine.id,
      repositories: [{ machineId: machine.id, path: "/workspace/troupe" }],
      repository: "/workspace/troupe",
      integrationBranch: "main",
      ...(options.projectRules !== undefined ? { rules: options.projectRules } : {}),
    },
  };
  const primaryTeam: Team = {
    id: "team:troupe",
    projectId: project.id,
    config: {
      name: "troupe Team",
      roles: [{ roleId: rd.id, count: 1, cliOrder: ["p-default"], overrides: "", skills: [] }],
    },
  };
  const qaTeam: Team = {
    id: "team:qa",
    projectId: project.id,
    config: {
      name: "QA Team",
      roles: [{ roleId: reviewer.id, count: 0, cliOrder: ["p-work"], overrides: "Check accessibility", skills: [] }],
    },
  };
  const manager: Manager = {
    id: "manager:m1",
    projectId: project.id,
    config: { name: "Delivery", defaultTeamId: primaryTeam.id, cliOrder: ["p-default"], scope: "Main", handbook: "" },
  };
  const secondManager: Manager = {
    id: "manager:m2",
    projectId: project.id,
    config: { name: "Quality", defaultTeamId: qaTeam.id, cliOrder: ["p-work"], scope: "QA", handbook: "" },
  };
  const retiredManager: Manager = {
    id: "manager:retired",
    projectId: project.id,
    config: { name: "Legacy", defaultTeamId: "team:missing", cliOrder: ["p-default"], scope: "Old", handbook: "" },
  };
  const managers = options.multiManager ? [manager, secondManager, retiredManager] : [manager];
  const teams = options.multiManager ? [primaryTeam, qaTeam] : [primaryTeam];
  const skillPacks = options.skillPacks ?? [];
  let board: ProjectBoardState = {
    projectId: project.id,
    revision: 1,
    undoDepth: 0,
    integrationBranch: "main",
    managers,
    teams,
    customWidgets: [],
    diagnostics: {},
    approvals: [],
    widgets: [],
    layout: [],
    snapshots: {},
  };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: machine } } });
  for (const value of profiles) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value } } });
  for (const value of rolesCatalog) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value } } });
  for (const value of skillPacks) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "skillPack", value } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  for (const value of teams) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value } } });
  for (const value of managers) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value } } });
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("project.updateTeam", input => {
    const updated: Team = { ...primaryTeam, projectId: project.id, config: { ...primaryTeam.config, roles: input.roles } };
    board = {
      ...board,
      revision: board.revision + 1,
      undoDepth: board.undoDepth + 1,
      teams: board.teams.map(item => item.id === updated.id ? updated : item),
    };
    return board;
  });
  control.handle("role.update", ({ id, config }) => {
    const updated: Role = { id, config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: updated } } });
    return updated;
  });
  control.handle("project.update", ({ id, config }) => {
    const updated: Project = { ...project, id, config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: updated } } });
    return updated;
  });
  const client = new ControlClient(control.open, "test");
  client.start();
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    view.remove();
  }));
  function Harness() {
    const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
    const [defaults, setDefaults] = useState<Record<string, string>>(options.roleDefaultModels ?? {});
    const liveProject = snapshot.projects.find(item => item.id === project.id) ?? project;
    return <ProjectHome
      client={client}
      project={liveProject}
      snapshot={snapshot}
      roleDefaultModels={defaults}
      onRoleDefaultModelChange={options.omitDefaultModelHandler ? undefined : (roleId, profileId) => {
        setDefaults(prev => ({ ...prev, [roleId]: profileId }));
        options.onRoleDefaultModelChange?.(roleId, profileId);
      }}
      sidebarToggle={null}
      notices={null}
      openSession={() => {}}
      onEditProject={options.onEditProject}
      onNotify={options.onNotify}
    />;
  }
  async function mount(overrideRoles?: Team["config"]["roles"]) {
    if (overrideRoles) {
      const updated = { ...primaryTeam, config: { ...primaryTeam.config, roles: overrideRoles } };
      board = { ...board, teams: board.teams.map(item => item.id === updated.id ? updated : item) };
      control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value: updated } } });
    }
    await control.until(() =>
      client.store.getState().snapshot.cliProfiles.length === profiles.length
      && client.store.getState().snapshot.roles.length === rolesCatalog.length
      && client.store.getState().snapshot.skillPacks.length === skillPacks.length,
    );
    await act(async () => root.render(<Harness />));
    const trigger = view.querySelector<HTMLButtonElement>("button.home-team-tag")!;
    await control.until(() => !trigger.disabled);
    trigger.focus();
    await click(trigger);
    return view.querySelector<HTMLElement>("dialog.home-team-dialog")!;
  }
  return {
    view,
    control,
    profiles,
    role: rd,
    reviewer,
    qa,
    project,
    getBoard: () => board,
    setBoard(next: ProjectBoardState) { board = next; },
    mount,
  };
}

function findTab(panel: Element, prefix: string) {
  const button = [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Role detail section'] [role='tab']")]
    .find(tab => tab.textContent?.startsWith(prefix));
  assert.ok(button, `Expected tab starting with "${prefix}"`);
  return button;
}

function findButton(root: Element, text: string) {
  const button = [...root.querySelectorAll<HTMLButtonElement>("button")]
    .find(el => el.textContent?.trim() === text);
  assert.ok(button, `Expected button "${text}"`);
  return button;
}

function escapeKey() {
  return act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
}

function makePack(
  id: string,
  name: string,
  skills: Array<Pick<SkillPack["skills"][number], "name" | "path" | "enabled" | "manualOnly"> & Partial<SkillPack["skills"][number]>>,
): SkillPack {
  const normalized = skills.map(s => ({
    description: "",
    fileCount: 1,
    totalBytes: 64,
    scriptPaths: [],
    executablePaths: [],
    externalRefs: [],
    ...s,
  }));
  return {
    id,
    config: { name, source: { kind: "directory", path: `/skills/${name}` }, enabledSkills: normalized.filter(s => s.enabled).map(s => s.name) },
    installations: [],
    skills: normalized,
    teamIds: [],
  };
}

test("ProjectHomeTeam master-detail dialog handles roster navigation, add/remove, All on-demand, multi-Manager switch and focus return", async t => {
  const { view, role, reviewer, mount } = stage(t, {
    multiManager: true,
    roleDefaultModels: { "role:qa": "p-qa" },
  });
  const panel = await mount([
    { roleId: role.id, count: 2, cliOrder: ["p-default"], overrides: "Always run checks", skills: [] },
    { roleId: reviewer.id, count: 0, cliOrder: ["p-work", "p-default"], overrides: "", skills: [] },
  ]);

  assert.equal(panel.tagName, "DIALOG");
  assert.equal(panel.getAttribute("aria-label"), "Troupe Roles");
  assert.equal(panel.querySelector(".home-team-head h2")?.textContent, "Troupe Roles");
  assert.equal(view.querySelector(".home-team-tag")?.getAttribute("aria-label"), "Edit roles");
  assert.equal(view.querySelector(".home-team-tag")?.textContent, "Roles");
  assert.ok(panel.textContent?.includes("2 roles · 1 with project role rules"));
  assert.equal(panel.querySelector(".home-team-head .badge"), null);

  const options = () => [...panel.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Configured roles'] [role='option']")];
  assert.equal(options().length, 2);
  assert.equal(options()[0].getAttribute("aria-selected"), "true");
  assert.ok(options()[0].textContent?.includes("+Rule"));
  assert.ok(options()[0].textContent?.includes("×2"));
  assert.ok(options()[0].textContent?.includes("2 start"));
  assert.ok(options()[1].textContent?.includes("+1"));
  assert.ok(options()[1].textContent?.includes("On-demand"));
  assert.equal(panel.querySelector(".home-team-detail-title h3")?.textContent, "RD");
  assert.ok(panel.querySelector(".home-team-access")?.textContent?.includes("Code"));

  const pipeTabs = [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  assert.equal(pipeTabs.length, 4);
  assert.equal(pipeTabs[2].getAttribute("aria-selected"), "true");
  await act(async () => {
    pipeTabs[2].dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true }));
  });
  assert.equal(pipeTabs[1].getAttribute("aria-selected"), "true");
  await act(async () => {
    pipeTabs[1].dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  });
  assert.equal(pipeTabs[2].getAttribute("aria-selected"), "true");

  await act(async () => {
    options()[0].dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
  });
  assert.equal(options()[1].getAttribute("aria-selected"), "true");
  assert.equal(panel.querySelector(".home-team-detail-title h3")?.textContent, "Reviewer");
  assert.ok(panel.querySelector(".home-team-access")?.textContent?.includes("Read-only"));

  const allOnDemand = findButton(panel, "All on-demand");
  assert.equal(allOnDemand.disabled, false);
  await click(allOnDemand);
  assert.equal(allOnDemand.disabled, true);
  assert.ok(options()[0].textContent?.includes("On-demand"));
  assert.equal(options()[0].textContent?.includes("×2"), false);

  const addToggle = findButton(panel, "Add role");
  assert.equal(addToggle.disabled, false);
  await click(addToggle);
  const addQa = panel.querySelector<HTMLButtonElement>("button[aria-label='Add QA']")!;
  await click(addQa);
  assert.equal(options().length, 3);
  assert.equal(options()[2].getAttribute("aria-selected"), "true");
  assert.equal(panel.querySelector(".home-team-detail-title h3")?.textContent, "QA");
  assert.equal(findButton(panel, "Add role").disabled, true);

  await click(findTab(panel, "Models"));
  const qaModel = panel.querySelector<HTMLButtonElement>("button[aria-label='QA model 1']")!;
  assert.equal(qaModel.querySelector(".flag-chip")?.textContent, "-p qa");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove QA']")!);
  assert.equal(options().length, 2);
  assert.equal(options()[1].getAttribute("aria-selected"), "true");
  assert.equal(panel.querySelector(".home-team-detail-title h3")?.textContent, "Reviewer");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove Reviewer']")!);
  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove RD']")!);
  assert.ok(panel.querySelector(".home-team-detail")?.textContent?.includes("Manager only"));

  const managerSelect = panel.querySelector<HTMLSelectElement>("select")!;
  const legacyOption = [...managerSelect.options].find(opt => opt.textContent?.includes("Legacy"))!;
  assert.equal(legacyOption.disabled, true);
  await act(async () => {
    managerSelect.value = "manager:m2";
    managerSelect.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  assert.equal(panel.querySelector(".home-team-head h2")?.textContent, "Troupe Roles");
  assert.equal(managerSelect.value, "manager:m2");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Close roles editor']")!);
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true);
  assert.equal(document.activeElement === view.querySelector("button.home-team-tag"), true,
    `Expected focus on Edit roles button, got ${document.activeElement?.tagName}:${document.activeElement?.getAttribute("aria-label")}`);
});

test("ProjectHomeTeam Instructions tab supports 4-step inline editing across Global role, Project rules, Project role rules, live Final prompt and Copy feedback", async t => {
  const notices: Array<{ message: string; level?: string; copyText?: string }> = [];
  const defaultChanges: Array<[string, string]> = [];
  const { role, reviewer, mount } = stage(t, {
    projectRules: "Always verify refs before pushing.",
    onRoleDefaultModelChange: (roleId, profileId) => defaultChanges.push([roleId, profileId]),
    onNotify: (message, level, copyText) => notices.push({ message, level, copyText }),
  });
  const panel = await mount([
    { roleId: role.id, count: 1, cliOrder: ["p-custom", "p-work"], overrides: "Line one\nLine two", skills: [] },
    { roleId: reviewer.id, count: 0, cliOrder: ["p-work"], overrides: "", skills: [] },
  ]);

  const pipe = panel.querySelector<HTMLElement>("[role='tablist'][aria-label='Instruction layers']")!;
  const stepTabs = [...pipe.querySelectorAll<HTMLButtonElement>("[role='tab']")];
  assert.equal(stepTabs.length, 4);
  assert.ok(stepTabs[0].textContent?.includes("1 · Global role"));
  assert.ok(stepTabs[0].textContent?.includes("Shared across projects"));
  assert.ok(stepTabs[2].textContent?.includes("3 · Project role rules"));
  assert.ok(stepTabs[2].textContent?.includes("Optional · Only RD in Troupe"));
  assert.ok(stepTabs[1].textContent?.includes("2 · Project rules"));
  assert.ok(stepTabs[1].textContent?.includes("Optional · All roles in Troupe"));
  assert.ok(stepTabs[3].textContent?.includes("Final prompt"));
  assert.equal(stepTabs[2].getAttribute("aria-selected"), "true");

  const runtimeBar = panel.querySelector<HTMLElement>(".home-team-runtime-bar")!;
  assert.ok(runtimeBar.textContent?.includes("Pre-start ×1"));
  assert.equal(runtimeBar.querySelector(".flag-chip")?.textContent, "-p custom");
  assert.ok(runtimeBar.textContent?.includes("custom"));
  assert.ok(runtimeBar.textContent?.includes("(+1 fallback)"));

  const detailText = panel.querySelector(".home-team-detail")!.textContent ?? "";
  assert.equal(detailText.includes("(RD)"), false, "Remove redundant (Role) suffix inside detail pane");
  assert.match(detailText, /Appended last for RD in Troupe only/);
  assert.match(detailText, /Cannot relax prohibitions in layers 1 or 2/);
  assert.equal(panel.textContent?.includes("Edit Role"), false, "Inline editing replaces the old Edit Role jump button");
  assert.equal(panel.textContent?.includes("Edit rules"), false, "Inline editing replaces the old Edit rules jump button");

  const teamTextarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!;
  assert.equal(teamTextarea.value, "Line one\nLine two");
  assert.ok(findTab(panel, "Instructions").textContent?.includes("2"));

  await click(stepTabs[0]);
  assert.equal(stepTabs[0].getAttribute("aria-selected"), "true");
  assert.ok(panel.textContent?.includes("Edits apply to every project using this global role"));
  const roleTextarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!;
  assert.equal(roleTextarea.value, "Build features cleanly.\n\n## Prohibited actions\n- Deploy");
  await click(findButton(panel, "Read-only"));
  assert.ok(panel.querySelector(".home-team-access")?.textContent?.includes("Read-only"));
  await fill(roleTextarea, "Build features cleanly with TDD.\n\n## Prohibited actions\n- Deploy");
  assert.ok(stepTabs[0].querySelector(".badge-amber"));
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Global role: RD"));
  assert.equal(findButton(panel, "Save roles").disabled, false);

  const rosterOptions = () => [...panel.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Configured roles'] [role='option']")];
  assert.ok(rosterOptions()[0].querySelector(".dot-amber"), "Edited Role must display an amber unsaved dot in the left roster");
  await click(rosterOptions()[1]);
  const revTextarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!;
  await fill(revTextarea, "Inspect diffs independently and check contrast.");
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Global role: RD, Reviewer"));
  await click(rosterOptions()[0]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")?.value,
    "Build features cleanly with TDD.\n\n## Prohibited actions\n- Deploy",
    "Switching roster roles must preserve unsaved Global role drafts across roles");

  await click(stepTabs[2]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Line one\nLine two\nLine three");
  assert.ok(stepTabs[2].querySelector(".badge-amber"));
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Project roles"));
  assert.equal(findButton(panel, "Save roles").disabled, false);

  await click(stepTabs[1]);
  const rulesTextarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!;
  assert.equal(rulesTextarea.value, "Always verify refs before pushing.");
  assert.ok(panel.textContent?.includes("Applies to the Manager and all roles in Troupe"));
  await fill(rulesTextarea, "Always verify refs and contrast before pushing.");
  assert.ok(stepTabs[1].querySelector(".badge-amber"));
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Project rules"));
  assert.equal(findButton(panel, "Save roles").disabled, false);

  await click(stepTabs[3]);
  const composed = panel.querySelector(".home-team-composed-pre")!;
  assert.ok(composed.textContent?.includes("[1 · Global role]"));
  assert.ok(composed.textContent?.includes("Build features cleanly with TDD."));
  assert.ok(composed.textContent?.includes("[3 · Project role rules]"));
  assert.ok(composed.textContent?.includes("Line three"));
  assert.ok(composed.textContent?.includes("[2 · Project rules]"));
  assert.ok(composed.textContent?.includes("Always verify refs and contrast before pushing."));

  const written: string[] = [];
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        written.push(text);
      },
    },
  });
  t.after(() => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  });

  await click(findButton(panel, "Copy"));
  assert.equal(written.length, 1);
  assert.equal(written[0], "Build features cleanly with TDD.\n\n## Prohibited actions\n- Deploy\n\nAlways verify refs and contrast before pushing.\n\nLine one\nLine two\nLine three");
  assert.deepEqual(notices.at(-1), { message: "Prompt copied.", level: "success", copyText: undefined });

  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async () => {
        throw new Error("denied");
      },
    },
  });
  await click(findButton(panel, "Copy"));
  assert.equal(notices.at(-1)?.level, "error");
  assert.equal(notices.at(-1)?.copyText, written[0]);

  await click(findButton(panel, "Discard"));
  assert.equal(defaultChanges.length, 0);
  assert.equal(findButton(panel, "Save roles").disabled, true);
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Saved · rev 1"));
  assert.equal(rosterOptions()[0].querySelector(".dot-amber") === null, true);

  await click(stepTabs[2]);
  await click(findButton(panel, "Clear"));
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")?.value, "");
  await click(stepTabs[3]);
  const withoutOverrides = panel.querySelector(".home-team-composed-pre")!.textContent ?? "";
  assert.equal(withoutOverrides.includes("[3 · Project role rules]"), false);
  assert.ok(withoutOverrides.includes("[1 · Global role]"));
  assert.ok(withoutOverrides.includes("[2 · Project rules]"));

  await click(findButton(panel, "Edit runtime"));
  assert.equal(findTab(panel, "Models").getAttribute("aria-selected"), "true");
});

test("Project Roles skips each optional layer after Clear and preserves the order of the remaining prompt", async t => {
  const { role, mount } = stage(t, { projectRules: "Review all changes." });
  const panel = await mount([{ roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "Run tests.", skills: [] }]);
  const [global, project, projectRole, final] = panel.querySelectorAll<HTMLButtonElement>(".home-team-pipe-step");
  const markers = () => [...panel.querySelectorAll(".home-team-composed-marker")].map(node => node.textContent);
  const textarea = () => panel.querySelector<HTMLTextAreaElement>("textarea")!;
  await click(final);
  assert.deepEqual(markers(), ["[1 · Global role]", "[2 · Project rules]", "[3 · Project role rules]"]);
  await click(project);
  await click(findButton(panel, "Clear"));
  assert.equal(textarea().value, "");
  assert.equal(project.querySelector(".badge")?.textContent, "Empty");
  await click(final);
  assert.deepEqual(markers(), ["[1 · Global role]", "[3 · Project role rules]"]);
  await click(projectRole);
  await click(findButton(panel, "Clear"));
  assert.equal(textarea().value, "");
  assert.equal(projectRole.querySelector(".badge")?.textContent, "Empty");
  assert.equal(panel.querySelector(".home-team-head-summary")?.textContent, "1 role · 0 with project role rules");
  await fill(textarea(), "  \n  ");
  await click(final);
  assert.deepEqual(markers(), ["[1 · Global role]"]);
  await click(global);
  assert.equal(textarea().value, role.config.instructions);
});

test("Project Roles blocks a layer 2 prohibition relaxed by layer 3 even across selection changes and form submits", async t => {
  const { control, role, reviewer, mount } = stage(t, { projectRules: "## Prohibited actions\n1. **Publish** `build`" });
  const panel = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
    { roleId: reviewer.id, count: 0, cliOrder: ["p-work"], overrides: "", skills: [] },
  ]);
  const save = panel.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  const textarea = () => panel.querySelector<HTMLTextAreaElement>("textarea")!;
  const alert = () => panel.querySelector('[role="alert"]');
  await fill(textarea(), "## Allowed actions\n- Publish build");
  assert.match(alert()?.textContent ?? "", /1001.*RD.*3 · Project role rules.*Publish build.*2 · Project rules/);
  assert.ok(save.disabled);
  const [rdOption, reviewerOption] = panel.querySelectorAll<HTMLButtonElement>(".home-team-role-btn");
  await click(reviewerOption);
  assert.ok(save.disabled);
  await click(panel.querySelector<HTMLButtonElement>(".home-team-pipe-step.final")!);
  await act(async () => {
    panel.querySelector("form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.ok(save.disabled);
  assert.equal(control.requests.some(req => ["role.update", "project.update", "project.updateTeam"].includes(req.method)), false);
  await click(rdOption);
  await click(panel.querySelectorAll<HTMLButtonElement>(".home-team-pipe-step")[2]);
  await fill(textarea(), "## Allowed actions\n- Deploy");
  assert.match(alert()?.textContent ?? "", /Deploy.*1 · Global role/);
  await click(panel.querySelectorAll<HTMLButtonElement>(".home-team-pipe-step")[1]);
  await fill(textarea(), "## Allowed actions\n- Deploy");
  assert.match(alert()?.textContent ?? "", /2 · Project rules.*Deploy.*1 · Global role/);
  await click(findButton(panel, "Clear"));
  await click(panel.querySelectorAll<HTMLButtonElement>(".home-team-pipe-step")[2]);
  await fill(textarea(), "## Allowed actions\n- Merge\n\n## Prohibited actions\n- Merge");
  assert.match(alert()?.textContent ?? "", /Merge.*3 · Project role rules/);
  await fill(textarea(), "> ## Allowed actions\n> - Deploy\n\n```md\n## Allowed actions\n- Publish build\n```\n\n## Allowed actions\n- Publish build log");
  assert.equal(alert(), null);
  assert.equal(save.disabled, false);
  await click(save);
  await control.until(() => !panel.isConnected);
  assert.equal(control.requests.filter(req => req.method === "project.updateTeam").length, 1);
});

test("Project Roles cites the first prohibition when two layers deny the same action", async t => {
  const { mount } = stage(t, { projectRules: "## Prohibited actions\n- Deploy" });
  const panel = await mount();
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea")!, "## Allowed actions\n- Deploy");
  const alert = () => panel.querySelector('[role="alert"]')?.textContent ?? "";
  assert.match(alert(), /1001.*3 · Project role rules.*Deploy.*1 · Global role/);
  await click(panel.querySelectorAll<HTMLButtonElement>(".home-team-pipe-step")[0]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea")!, "Build features cleanly.");
  assert.match(alert(), /1001.*3 · Project role rules.*Deploy.*2 · Project rules/);
  assert.ok(panel.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled);
});

test("Project Roles holds a backend 1001 until the rejected prompt is edited", async t => {
  const { control, mount } = stage(t);
  const panel = await mount();
  const save = panel.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  const textarea = panel.querySelector<HTMLTextAreaElement>("textarea")!;
  await fill(textarea, "## Allowed actions\n- Roll back");
  control.handle("project.updateTeam", () => { throw new FakeRpcError("Rule loosened", 1001, { rule: "Roll back" }); });
  await click(save);
  await control.until(() => !!panel.querySelector('[role="alert"]'));
  assert.match(panel.querySelector('[role="alert"]')!.textContent!, /1001.*Roll back/);
  assert.equal(save.disabled, true);
  await click(findTab(panel, "Models"));
  assert.equal(save.disabled, true);
  await click(findTab(panel, "Instructions"));
  const retained = panel.querySelector<HTMLTextAreaElement>("textarea")!;
  assert.equal(retained.value, "## Allowed actions\n- Roll back");
  await fill(retained, "Review rollback logs.");
  assert.equal(panel.querySelector('[role="alert"]'), null);
  assert.equal(save.disabled, false);
});

test("ProjectHomeTeam unified save persists Role -> Team -> Project rules in order and preserves remaining scopes on partial failure", async t => {
  const defaultChanges: Array<[string, string]> = [];
  const notices: Array<{ message: string; level?: string }> = [];
  const { control, role, mount, getBoard, setBoard } = stage(t, {
    projectRules: "Original rules.",
    onRoleDefaultModelChange: (roleId, profileId) => defaultChanges.push([roleId, profileId]),
    onNotify: (message, level) => notices.push({ message, level }),
  });
  const panel = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);

  const stepTabs = () => [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];

  await click(stepTabs()[0]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!, "Updated RD instructions.");
  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Default model for RD']")!);
  const defaultMenu = panel.querySelector("[role='listbox'][aria-label='Default model for RD']")!;
  await click([...defaultMenu.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("-p work"))!);

  await click(stepTabs()[2]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Unsafe override");

  await click(stepTabs()[1]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Unsafe project rule");

  let failTeam = true;
  let failRules = true;
  control.handle("project.updateTeam", input => {
    if (failTeam) throw new FakeRpcError("Rule loosened", 1001, { rule: "Deploy" });
    const current = getBoard();
    const updated = { ...current.teams[0], config: { ...current.teams[0].config, roles: input.roles } };
    const next = { ...current, revision: current.revision + 1, undoDepth: current.undoDepth + 1, teams: [updated] };
    setBoard(next);
    return next;
  });
  control.handle("project.update", ({ id, config }) => {
    if (failRules) throw new FakeRpcError("Rule loosened", 1001, { rule: "Merge without review" });
    const updated: Project = { id, directoryKind: "git", hostingAccess: "ready", config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: updated } } });
    return updated;
  });

  await click(findButton(panel, "Save roles"));
  await control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("Deploy")));
  assert.ok(panel.isConnected, "Partial failure at Step 2 must keep dialog open");
  assert.equal(control.requests.filter(req => req.method === "role.update").length, 1, "Step 1 Role update must run before Step 2 Team update");
  assert.deepEqual(defaultChanges, [["role:rd", "p-work"]]);
  assert.equal(control.requests.filter(req => req.method === "project.update").length, 0, "Step 3 Project rules must not run when Step 2 fails");
  assert.equal(panel.querySelector(".home-team-dirty")?.textContent?.includes("Global role"), false, "Already-saved Global role must be synced clean after Step 1 succeeds");
  assert.match(panel.querySelector("[role='alert']")!.textContent!, /1001/);
  assert.equal(findButton(panel, "Save roles").disabled, true);

  failTeam = false;
  await click(stepTabs()[2]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")?.value, "Unsafe override");
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Safe team override");
  await click(findButton(panel, "Save roles"));
  await control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("Merge without review")));
  assert.ok(panel.isConnected, "Partial failure at Step 3 must keep dialog open");
  assert.equal(control.requests.filter(req => req.method === "role.update").length, 1, "Retry must not re-send already saved Role");
  assert.equal(control.requests.filter(req => req.method === "project.updateTeam").length, 2);
  assert.equal(panel.querySelector(".home-team-dirty")?.textContent?.includes("Project roles"), false, "Already-saved Team must be synced clean after Step 2 succeeds");
  assert.match(panel.querySelector("[role='alert']")!.textContent!, /1001/);
  assert.equal(findButton(panel, "Save roles").disabled, true);

  failRules = false;
  await click(stepTabs()[1]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")?.value, "Unsafe project rule");
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Safe repository rules.");
  await click(findButton(panel, "Save roles"));
  await control.until(() => !panel.isConnected);
  assert.equal(control.requests.filter(req => req.method === "project.updateTeam").length, 2, "Final retry must only save Project rules");
  const lastProjectUpdate = control.requests.filter(req => req.method === "project.update").at(-1)!;
  assert.equal(lastProjectUpdate.params.input.config.rules, "Safe repository rules.");
  assert.equal(lastProjectUpdate.params.input.config.integrationBranch, "main", "Project rules update must preserve other project.config fields");
  assert.ok(notices.some(item => item.message.includes('Updated project rules for "Troupe"')));
});

test("ProjectHomeTeam Role-only save leaves project roles unchanged and live external snapshot updates clean layers", async t => {
  const { control, role, reviewer, project, mount } = stage(t, {
    projectRules: "Initial rules",
  });
  const panel = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
    { roleId: reviewer.id, count: 0, cliOrder: ["p-work"], overrides: "", skills: [] },
  ]);

  const stepTabs = () => [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  await click(stepTabs()[0]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!, "Updated RD only");

  await act(async () => {
    control.emit({
      kind: "domainChanged",
      change: {
        operation: "upsert",
        entity: { resource: "role", value: { ...reviewer, config: { ...reviewer.config, instructions: "Live external reviewer update" } } },
      },
    });
    control.emit({
      kind: "domainChanged",
      change: {
        operation: "upsert",
        entity: { resource: "project", value: { ...project, config: { ...project.config, rules: "Live external rules update" } } },
      },
    });
  });

  const rosterOptions = [...panel.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Configured roles'] [role='option']")];
  await click(rosterOptions[1]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")?.value, "Live external reviewer update");
  await click(stepTabs()[1]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")?.value, "Live external rules update");

  await click(findButton(panel, "Save roles"));
  await control.until(() => !panel.isConnected);
  assert.equal(control.requests.filter(req => req.method === "role.update").length, 1);
  assert.equal(control.requests.filter(req => req.method === "project.updateTeam").length, 0, "Saving only Global role must preserve project roles");
  assert.equal(control.requests.filter(req => req.method === "project.update").length, 0);
});

test("ProjectHomeTeam keeps Save roles disabled when re-selecting the current model, associates Startup policy label and dismisses popover on outside click", async t => {
  const { view, mount } = stage(t);
  const panel = await mount();
  const save = findButton(panel, "Save roles");
  assert.equal(save.disabled, true);
  await click(findTab(panel, "Models"));
  const startupSelect = panel.querySelector<HTMLSelectElement>("select[aria-label='RD startup']")!;
  const startupLabel = [...panel.querySelectorAll<HTMLLabelElement>("label")].find(el => el.textContent === "Startup policy");
  assert.ok(startupLabel && startupSelect.id && startupLabel.htmlFor === startupSelect.id,
    "Startup policy label must associate with the RD startup select via htmlFor/id");

  const primary = panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']");
  assert.ok(primary, "Expected ModelCombobox trigger button for RD model 1");
  assert.equal(panel.querySelector("button[aria-label='Move RD model 1 up']") === null, true, "Single slot hides reorder buttons");
  await click(primary);
  const listbox = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  const currentOption = listbox.querySelector<HTMLButtonElement>("[role='option'][aria-selected='true']")!;
  await click(currentOption);
  assert.equal(document.querySelector("[role='listbox'][aria-label='RD model 1']") === null, true);
  assert.equal(save.disabled, true, "Re-selecting the current model must keep Save roles disabled");

  await click(primary);
  assert.ok(document.querySelector("[role='listbox'][aria-label='RD model 1']"));
  await act(async () => {
    panel.querySelector(".home-team-head h2")!.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true }));
  });
  assert.equal(document.querySelector("[role='listbox'][aria-label='RD model 1']") === null, true, "Outside pointerdown closes the ModelCombobox popover");
  assert.ok(view.querySelector("dialog.home-team-dialog"), "Outside pointerdown keeps ProjectHomeTeam open");
});

test("ProjectHomeTeam Models tab uses ModelCombobox to distinguish flags and custom labels, search flags, reorder up/down, swap slots, cap at 5 and layer Escape", async t => {
  const { view, mount } = stage(t);
  const panel = await mount();
  await click(findTab(panel, "Models"));
  assert.equal(panel.querySelector("select[aria-label='RD model 1']") === null, true, "Expected ModelCombobox instead of native <select>");
  const primary = panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']");
  assert.ok(primary, "Expected ModelCombobox trigger button for RD model 1");
  assert.equal(primary.querySelector(".flag-chip") === null, true);
  await click(primary);
  const listbox = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  const options = [...listbox.querySelectorAll<HTMLButtonElement>("[role='option']")];
  assert.equal(options.length, 6);
  const summaries = options.map(opt => [
    opt.querySelector(".model-id")?.textContent ?? "",
    opt.querySelector(".tier-chip")?.textContent ?? "",
    opt.querySelector(".flag-chip")?.textContent ?? "",
    opt.querySelector(".combo-model-caption")?.textContent ?? "",
  ].join("|"));
  assert.equal(new Set(summaries).size, 6);
  assert.ok(summaries.includes("gpt-6.3-astra|max||Codex"));
  assert.ok(summaries.includes("gpt-6.3-astra|max|-p custom|Codex · custom"));
  assert.ok(summaries.includes("gpt-6.3-astra|max|-p work|Codex · Work"));
  assert.ok(summaries.includes("gpt-6.3-astra|max|-p staging|Codex"));

  const search = listbox.querySelector<HTMLInputElement>("input[aria-label='Search models']")!;
  await fill(search, "-p");
  assert.equal(listbox.querySelectorAll("[role='option']").length, 5);
  await fill(search, "custom");
  assert.equal(listbox.querySelectorAll("[role='option']").length, 1);
  assert.equal(listbox.querySelector("[role='option'] .flag-chip")?.getAttribute("title"), "-p custom");
  assert.equal(listbox.querySelector("[role='option'] .combo-model-caption")?.textContent, "Codex · custom");

  await escapeKey();
  assert.equal(document.querySelector("[role='listbox'][aria-label='RD model 1']") === null, true, "First Escape closes only the ModelCombobox popover");
  assert.ok(view.querySelector("dialog.home-team-dialog"), "ProjectHomeTeam stays open after closing the popover");

  await click(primary);
  const list2 = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  await fill(list2.querySelector("input")!, "custom");
  await click(list2.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(panel.querySelector("button[aria-label='RD model 1'] .flag-chip")?.textContent, "-p custom");

  for (const query of ["Work", "staging", "qa", "extra"]) {
    const add = panel.querySelector<HTMLButtonElement>("button[aria-label='Add RD fallback model']")!;
    assert.equal(add.querySelector(".combo-placeholder")?.textContent, "Add fallback model...");
    await click(add);
    const addList = document.querySelector<HTMLElement>("[role='listbox'][aria-label='Add RD fallback model']")!;
    await fill(addList.querySelector("input")!, query);
    await click(addList.querySelector<HTMLButtonElement>("[role='option']")!);
  }
  assert.equal(panel.querySelector("button[aria-label='Add RD fallback model']") === null, true, "Cap fallback slots at 5 tiers");
  assert.ok(panel.querySelector("button[aria-label='Remove RD fallback 4']"));

  const up1 = panel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 1 up']")!;
  const down1 = panel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 1 down']")!;
  const up2 = panel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 2 up']")!;
  const down5 = panel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 5 down']")!;
  assert.equal(up1.disabled, true);
  assert.equal(down1.disabled, false);
  assert.equal(down5.disabled, true);

  await click(up2);
  assert.equal(panel.querySelector("button[aria-label='RD model 1'] .flag-chip")?.textContent, "-p work");
  assert.equal(panel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p custom");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 1 down']")!);
  assert.equal(panel.querySelector("button[aria-label='RD model 1'] .flag-chip")?.textContent, "-p custom");
  assert.equal(panel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p work");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']")!);
  const swapList = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  await fill(swapList.querySelector("input")!, "Work");
  await click(swapList.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(panel.querySelector("button[aria-label='RD model 1'] .flag-chip")?.textContent, "-p work");
  assert.equal(panel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p custom");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove RD fallback 4']")!);
  assert.ok(panel.querySelector("button[aria-label='Add RD fallback model']"));

  await escapeKey();
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true, "Second Escape closes ProjectHomeTeam");
});

test("ProjectHomeTeam shows Unavailable profile warning in roster and Models tab and keeps Save roles disabled until replaced", async t => {
  const { role, mount } = stage(t);
  const panel = await mount([{ roleId: role.id, count: 1, cliOrder: ["p-deleted"], overrides: "", skills: [] }]);
  assert.ok(panel.querySelector(".home-team-role-model.invalid")?.textContent?.includes("Unavailable profile"));
  assert.ok(panel.querySelector(".home-team-dirty.invalid")?.textContent?.includes("Replace unavailable profiles"));
  const save = findButton(panel, "Save roles");
  assert.equal(save.disabled, true);

  await click(findTab(panel, "Models"));
  const primary = panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']")!;
  assert.equal(primary.querySelector(".combo-placeholder")?.textContent, "Unavailable profile");
  await click(primary);
  const list = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  await fill(list.querySelector("input")!, "custom");
  await click(list.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(primary.querySelector(".flag-chip")?.textContent, "-p custom");
  assert.equal(save.disabled, false);
});

test("ProjectHomeTeam Skills tab mounts multi-pack skills, blocks Save roles on deleted packs and shows empty state when no packs are enabled", async t => {
  const packCore = makePack("pack:core", "troupe-engineering", [
    { name: "tdd", path: "tdd/SKILL.md", enabled: true, manualOnly: false },
    { name: "pr", path: "pr/SKILL.md", enabled: true, manualOnly: false },
    { name: "broken", path: "broken/SKILL.md", enabled: false, manualOnly: false },
  ]);
  const packUi = makePack("pack:ui", "frontend-design", [
    { name: "prototype", path: "prototype/SKILL.md", enabled: true, manualOnly: false },
  ]);
  const { role, mount } = stage(t, { skillPacks: [packCore, packUi] });
  const panel = await mount([
    {
      roleId: role.id,
      count: 0,
      cliOrder: ["p-default"],
      overrides: "",
      skills: [
        { packId: "pack:deleted", skill: "legacy-skill" },
        { packId: "pack:core", skill: "broken" },
      ],
    },
  ]);

  assert.ok(panel.querySelector(".home-team-role-model.invalid")?.textContent?.includes("Deleted skill pack"));
  assert.ok(panel.querySelector(".home-team-dirty.invalid")?.textContent?.includes("Remove skills from deleted packs"));
  const save = findButton(panel, "Save roles");
  assert.equal(save.disabled, true);

  await click(findTab(panel, "Skills"));
  assert.ok(panel.textContent?.includes("Mounted skills"));
  assert.equal(panel.textContent?.includes("Mounted skills for RD"), false);
  const invalidList = panel.querySelector<HTMLUListElement>("ul[aria-label='Invalid skill selections']")!;
  assert.ok(invalidList.textContent?.includes("legacy-skill"));
  assert.ok(invalidList.textContent?.includes("Pack deleted"));
  assert.ok(invalidList.textContent?.includes("broken"));
  assert.ok(invalidList.textContent?.includes("Remove selections from deleted packs before saving."));

  const checkboxes = [...panel.querySelectorAll<HTMLInputElement>(".skill-picker-pack input[type='checkbox']")];
  assert.equal(checkboxes.length, 3);
  await click(checkboxes[0]);
  assert.equal(save.disabled, true, "Save roles stays disabled while a deleted Skill Pack selection remains");

  const removeButtons = [...invalidList.querySelectorAll<HTMLButtonElement>("button")];
  await click(removeButtons[0]);
  assert.equal(save.disabled, false, "Removing deleted pack selection enables Save roles");
  assert.ok(panel.querySelector(".home-team-dirty.changed")?.textContent?.includes("Project roles"));

  const emptyStage = stage(t, { skillPacks: [] });
  const emptyPanel = await emptyStage.mount();
  await click(findTab(emptyPanel, "Skills"));
  assert.ok(emptyPanel.textContent?.includes("No enabled Skill Packs available. Import and enable skills in Settings → Skills."));
});

test("ProjectHomeTeam Models tab removes, moves and appends fallback slots without silently dropping deleted Profiles", async t => {
  const { role, mount } = stage(t);
  const twoDeleted = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-del-1", "p-del-2"], overrides: "", skills: [] },
  ]);
  await click(findTab(twoDeleted, "Models"));
  assert.ok(twoDeleted.querySelector("button[aria-label='RD model 1']"));
  assert.ok(twoDeleted.querySelector("button[aria-label='RD model 2']"));
  await click(twoDeleted.querySelector<HTMLButtonElement>("button[aria-label='Remove RD fallback 1']")!);
  assert.ok(twoDeleted.querySelector("button[aria-label='RD model 1']"));
  assert.equal(twoDeleted.querySelector("button[aria-label='RD model 2']") === null, true,
    "Removing a deleted fallback slot must reduce slot count from 2 to 1");
  assert.equal(findButton(twoDeleted, "Save roles").disabled, true);

  const mixedStage = stage(t);
  const mixedPanel = await mixedStage.mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default", "p-del", "p-work"], overrides: "", skills: [] },
  ]);
  await click(findTab(mixedPanel, "Models"));
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 2'] .combo-placeholder")?.textContent, "Unavailable profile");
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 3'] .flag-chip")?.textContent, "-p work");

  await click(mixedPanel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 3 up']")!);
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 1'] .flag-chip") === null, true);
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p work");
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 3'] .combo-placeholder")?.textContent, "Unavailable profile",
    "Moving slots must swap only target two slots and preserve the deleted Profile slot");

  const add = mixedPanel.querySelector<HTMLButtonElement>("button[aria-label='Add RD fallback model']")!;
  await click(add);
  const addList = document.querySelector<HTMLElement>("[role='listbox'][aria-label='Add RD fallback model']")!;
  await fill(addList.querySelector("input")!, "custom");
  await click(addList.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 3'] .combo-placeholder")?.textContent, "Unavailable profile",
    "Adding a fallback slot must keep existing deleted Profile slots intact");
  assert.equal(mixedPanel.querySelector("button[aria-label='RD model 4'] .flag-chip")?.textContent, "-p custom");

  const leadingDeletedStage = stage(t);
  const leadingDeletedPanel = await leadingDeletedStage.mount([
    { roleId: role.id, count: 0, cliOrder: ["p-del-1", "p-default", "p-work"], overrides: "", skills: [] },
  ]);
  await click(findTab(leadingDeletedPanel, "Models"));
  await click(leadingDeletedPanel.querySelector<HTMLButtonElement>("button[aria-label='Move RD model 2 down']")!);
  assert.equal(leadingDeletedPanel.querySelector("button[aria-label='RD model 1'] .combo-placeholder")?.textContent, "Unavailable profile",
    "Moving lower slots must not drop a deleted primary slot");
  assert.equal(leadingDeletedPanel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p work");
  assert.equal(leadingDeletedPanel.querySelector("button[aria-label='RD model 3'] .flag-chip") === null, true);
});

test("ProjectHomeTeam tracks dirty diff, discards changes, locks while saving and preserves draft with in-dialog alert on 1001 and 1008 failures", async t => {
  const { view, control, role, mount, getBoard, setBoard } = stage(t);
  const panel = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);

  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Saved · rev 1 · Changes apply to new tasks"));
  assert.equal(panel.querySelector(".home-team-foot-actions")?.textContent?.includes("Discard"), false);
  const save = findButton(panel, "Save roles");
  assert.equal(save.disabled, true);

  const textarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!;
  await fill(textarea, "Allow deploy from pane");
  assert.ok(panel.querySelector(".home-team-dirty.changed")?.textContent?.includes("Will update:"));
  assert.ok(panel.querySelector(".home-team-dirty.changed")?.textContent?.includes("Project roles"));
  assert.equal(save.disabled, false);

  await click(findButton(panel, "Discard"));
  assert.equal(textarea.value, "");
  assert.equal(save.disabled, true);
  assert.ok(panel.querySelector(".home-team-dirty")?.textContent?.includes("Saved · rev 1"));

  await fill(textarea, "Relaxed rule draft");
  control.handle("project.updateTeam", () => {
    throw new FakeRpcError("Rule loosened", 1001, { rule: "Deploy" });
  });
  const releaseHold = control.hold("project.updateTeam");
  await click(save);
  await control.until(() => control.requests.some(request => request.method === "project.updateTeam"));
  assert.equal(panel.querySelector<HTMLButtonElement>("button[aria-label='Close roles editor']")?.disabled, true);
  await escapeKey();
  assert.ok(view.querySelector("dialog.home-team-dialog"), "Escape must not close dialog while saving");
  await act(async () => releaseHold());
  await control.until(() => !!panel.querySelector("[role='alert']"));
  assert.ok(panel.isConnected, "1001 error must keep dialog open");
  assert.equal(textarea.value, "Relaxed rule draft", "1001 error must preserve unsaved draft");
  assert.ok(panel.querySelector("[role='alert']")?.textContent?.includes("Deploy"));
  assert.equal(view.querySelector(".home-feedback[role='alert']") === null, true, "Do not duplicate alert behind modal");

  control.handle("project.updateTeam", input => {
    if (input.expectedRevision === 1) {
      setBoard({ ...getBoard(), revision: 2, integrationBranch: "release" });
      throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 2 });
    }
    const current = getBoard();
    const updated = { ...current.teams[0], config: { ...current.teams[0].config, roles: input.roles } };
    const next = { ...current, revision: current.revision + 1, undoDepth: current.undoDepth + 1, teams: [updated] };
    setBoard(next);
    return next;
  });

  await fill(textarea, "Updated safe overrides");
  await click(save);
  await control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("revision 2")));
  assert.ok(panel.isConnected, "1008 conflict must keep the same dialog mounted");
  assert.equal(textarea.value, "Updated safe overrides", "1008 conflict must preserve unsaved draft");

  await click(save);
  await control.until(() => !panel.isConnected);
  const requests = control.requests.filter(request => request.method === "project.updateTeam");
  assert.equal(requests.length, 3);
  assert.equal(requests[2].params.input.expectedRevision, 2);
  assert.equal(requests[2].params.input.roles[0].overrides, "Updated safe overrides");
  assert.equal(view.querySelector(".home-undo") === null, true);
  assert.ok(view.querySelector(".home-save-pill.just-saved")?.textContent?.includes("Saved · Updated roles"));
});

test("ProjectHomeTeam Discard collapses Add role menu so removing a role later does not reopen it", async t => {
  const { role, reviewer, qa, mount } = stage(t);
  const panel = await mount([
    { roleId: role.id, count: 1, cliOrder: ["p-default"], overrides: "", skills: [] },
    { roleId: reviewer.id, count: 0, cliOrder: ["p-work"], overrides: "", skills: [] },
    { roleId: qa.id, count: 0, cliOrder: ["p-qa"], overrides: "", skills: [] },
  ]);
  const addToggle = findButton(panel, "Add role");
  assert.equal(addToggle.disabled, true);
  assert.equal(addToggle.getAttribute("aria-expanded"), "false");

  const options = [...panel.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Configured roles'] [role='option']")];
  await click(options[2]);
  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove QA']")!);
  assert.equal(addToggle.disabled, false);
  await click(addToggle);
  assert.equal(addToggle.getAttribute("aria-expanded"), "true");
  assert.ok(panel.querySelector(".home-team-add-menu"));

  await click(findButton(panel, "Discard"));
  assert.equal(addToggle.disabled, true);
  assert.equal(addToggle.getAttribute("aria-expanded"), "false", "Discard must reset Add role aria-expanded to false");
  assert.equal(panel.querySelector(".home-team-add-menu") === null, true);

  const restoredOptions = [...panel.querySelectorAll<HTMLButtonElement>("[role='listbox'][aria-label='Configured roles'] [role='option']")];
  await click(restoredOptions[2]);
  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove QA']")!);
  assert.equal(addToggle.getAttribute("aria-expanded"), "false");
  assert.equal(panel.querySelector(".home-team-add-menu") === null, true,
    "Removing a role after Discard must not automatically reopen the Add role menu");
});

test("ProjectHomeTeam recovers in-dialog and after closing when board reload fails following a 1008 conflict", async t => {
  const first = stage(t, { multiManager: true });
  const panel = await first.mount([
    { roleId: first.role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);
  const textarea = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!;
  const save = findButton(panel, "Save roles");
  const managerSelect = panel.querySelector<HTMLSelectElement>("select")!;
  await fill(textarea, "Draft surviving reload failure");

  let failReload = true;
  first.control.handle("projectBoard.get", () => {
    if (failReload) throw new FakeRpcError("Board reload failed", 500);
    return first.getBoard();
  });
  first.control.handle("project.updateTeam", input => {
    if (input.expectedRevision === 1) {
      first.setBoard({ ...first.getBoard(), revision: 2 });
      throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 2 });
    }
    const current = first.getBoard();
    const updated = { ...current.teams[0], config: { ...current.teams[0].config, roles: input.roles } };
    const next = { ...current, revision: current.revision + 1, undoDepth: current.undoDepth + 1, teams: current.teams.map(item => item.id === updated.id ? updated : item) };
    first.setBoard(next);
    return next;
  });

  await click(save);
  await first.control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("Could not load this project board.")));
  assert.ok(panel.isConnected, "Preserve Retry recovery when board reload fails after 1008 conflict");
  assert.equal(textarea.value, "Draft surviving reload failure", "Preserve Retry recovery when board reload fails after 1008 conflict");
  assert.equal(save.disabled, true, "Disable stale Save roles while board is unavailable");
  assert.equal(managerSelect.disabled, true, "Disable Manager switch while board is unavailable");
  const dialogRetry = findButton(panel.querySelector("[role='alert']")!, "Retry");
  assert.equal(dialogRetry.disabled, false, "Preserve Retry recovery when board reload fails after 1008 conflict");

  failReload = false;
  await click(dialogRetry);
  await first.control.until(() => !save.disabled);
  assert.equal(panel.querySelector("[role='alert']") === null, true);
  assert.equal(managerSelect.disabled, false);
  assert.equal(textarea.value, "Draft surviving reload failure");

  await click(save);
  await first.control.until(() => !panel.isConnected);
  const saveCalls = first.control.requests.filter(request => request.method === "project.updateTeam");
  assert.equal(saveCalls.length, 2);
  assert.equal(saveCalls[1].params.input.expectedRevision, 2);
  assert.equal(saveCalls[1].params.input.roles[0].overrides, "Draft surviving reload failure");

  const second = stage(t);
  const panel2 = await second.mount([
    { roleId: second.role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);
  const textarea2 = panel2.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!;
  await fill(textarea2, "Close while board missing");
  let failReload2 = true;
  second.control.handle("projectBoard.get", () => {
    if (failReload2) throw new FakeRpcError("Board reload failed", 500);
    return second.getBoard();
  });
  second.control.handle("project.updateTeam", () => {
    second.setBoard({ ...second.getBoard(), revision: 2 });
    throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 2 });
  });

  await click(findButton(panel2, "Save roles"));
  await second.control.until(() => Boolean(panel2.querySelector("[role='alert']")?.textContent?.includes("Could not load this project board.")));
  await click(panel2.querySelector<HTMLButtonElement>("button[aria-label='Close roles editor']")!);
  assert.equal(second.view.querySelector("dialog.home-team-dialog") === null, true);
  const homeFeedback = second.view.querySelector<HTMLElement>(".home-feedback[role='alert']");
  assert.ok(homeFeedback, "Preserve Retry recovery when board reload fails after 1008 conflict");
  assert.ok(homeFeedback.textContent?.includes("Could not load this project board."),
    "Preserve Retry recovery when board reload fails after 1008 conflict");
  const homeRetry = [...homeFeedback.querySelectorAll<HTMLButtonElement>("button")].find(el => el.textContent?.trim() === "Retry");
  assert.ok(homeRetry, "Preserve Retry recovery when board reload fails after 1008 conflict");
  const editTeam = second.view.querySelector<HTMLButtonElement>("button.home-team-tag")!;
  assert.equal(editTeam.disabled, true);

  failReload2 = false;
  await click(homeRetry);
  await second.control.until(() => !editTeam.disabled);
  assert.equal(second.view.querySelector(".home-feedback[role='alert']") === null, true,
    "Preserve Retry recovery when board reload fails after 1008 conflict");
});

test("ProjectHomeTeam keeps Step 1 saved config without bounce-back before delayed domainChanged and preserves baseline on Discard", async t => {
  const { control, role, getBoard, mount } = stage(t, { roleDefaultModels: { "role:rd": "p-default" } });
  const savedRoles: Role[] = [];
  control.handle("role.update", ({ id, config }) => {
    const updated: Role = { ...role, id, config };
    savedRoles.push(updated);
    return updated;
  });
  let failTeam = true;
  control.handle("project.updateTeam", () => {
    if (failTeam) throw new FakeRpcError("Rule loosened", 1001, { rule: "Deploy" });
    return getBoard();
  });

  const panel = await mount([
    { roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);
  const pipeTabs = [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  await click(pipeTabs[0]);
  const roleInstr = panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!;
  await fill(roleInstr, "Saved Step 1 pending domainChanged");
  await click(findButton(panel, "Read-only"));
  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Default model for RD']")!);
  const modelMenu = panel.querySelector("[role='listbox'][aria-label='Default model for RD']")!;
  await click([...modelMenu.querySelectorAll<HTMLButtonElement>("[role='option']")].find(opt => opt.textContent?.includes("Work"))!);

  await click(pipeTabs[2]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Pending Team override");

  await click(findButton(panel, "Save roles"));
  await control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("Deploy")));
  const delayedRole = savedRoles.at(-1);
  assert.ok(delayedRole);
  await click(pipeTabs[0]);
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")?.value,
    "Saved Step 1 pending domainChanged",
    "Step 1 instructions must not bounce back to stale snapshot when Default CLI updates before delayed domainChanged");
  assert.equal(findButton(panel, "Read-only").getAttribute("aria-pressed"), "true",
    "Step 1 access must not bounce back before delayed domainChanged");

  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!, "Second unsaved edit");
  await click(findButton(panel, "Discard"));
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")?.value,
    "Saved Step 1 pending domainChanged",
    "Discard during pending delayed domainChanged must restore saved Step 1 baseline");
  assert.equal(control.requests.filter(req => req.method === "role.update").length, 1);

  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: delayedRole } } });
  });
  await act(async () => {
    control.emit({
      kind: "domainChanged",
      change: {
        operation: "upsert",
        entity: { resource: "role", value: { ...delayedRole, config: { ...delayedRole.config, instructions: "External after sync" } } },
      },
    });
  });
  assert.equal(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")?.value, "External after sync");
});

test("TeamConfigDialog preserves empty-string Project rules pending baseline across revert-to-saved and Discard before domainChanged", async t => {
  const { control, role, project, getBoard } = stage(t, { projectRules: "" });
  const client = new ControlClient(control.open, "test-rules");
  client.start();
  await control.until(() => client.store.getState().snapshot.roles.length > 0 && client.store.getState().snapshot.projects.length > 0);
  let savedProject: Project | null = null;
  control.handle("project.update", ({ id, config }) => {
    savedProject = { ...project, id, config };
    return savedProject;
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    host.remove();
  }));

  function RulesHarness() {
    const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
    const liveProject = snapshot.projects.find(item => item.id === project.id) ?? project;
    const board = getBoard();
    const profiles = buildModelOptions(snapshot, null);
    return <TeamConfigDialog
      client={client}
      revision={board.revision}
      project={liveProject}
      snapshot={snapshot}
      controlMachineId={null}
      managers={board.managers}
      selectedManagerId={board.managers[0].id}
      teams={new Map(board.teams.map(item => [item.id, item]))}
      roleDefaultModels={{}}
      onRoleDefaultModelChange={() => {}}
      catalog={snapshot.roles}
      profiles={profiles}
      roles={[{ roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] }]}
      savedRoles={[{ roleId: role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] }]}
      boardReady={true}
      retrying={false}
      saving={false}
      error={null}
      onChangeRoles={() => {}}
      onSelectManager={() => {}}
      onDiscard={() => {}}
      onRetryBoard={() => {}}
      onClose={() => {}}
      onSaveTeam={async () => true}
    />;
  }

  await act(async () => root.render(<RulesHarness />));
  const dialog = host.querySelector<HTMLElement>("dialog.home-team-dialog")!;
  const pipeTabs = [...dialog.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  await click(pipeTabs[1]);
  const rulesArea = dialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!;
  assert.equal(rulesArea.value, "");

  await fill(rulesArea, "Require CI green");
  await click(findButton(dialog, "Save roles"));
  assert.ok(savedProject);
  assert.equal(rulesArea.value, "Require CI green");

  await fill(rulesArea, "Require CI green plus audit");
  await fill(rulesArea, "Require CI green");
  assert.equal(rulesArea.value, "Require CI green",
    "Reverting to saved Project rules before delayed domainChanged must not drop pending baseline when prior rules were empty");

  await fill(rulesArea, "Temporary unsaved rules");
  await click(findButton(dialog, "Discard"));
  assert.equal(rulesArea.value, "Require CI green",
    "Discard before delayed domainChanged must reset to saved Project rules instead of empty string");

  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: savedProject! } } });
  });
  await act(async () => {
    control.emit({
      kind: "domainChanged",
      change: {
        operation: "upsert",
        entity: { resource: "project", value: { ...savedProject!, config: { ...savedProject!.config, rules: "External project rules" } } },
      },
    });
  });
  assert.equal(rulesArea.value, "External project rules");
});

test("ProjectHomeTeam disables Default CLI when callback omitted, blocks Role/Project saves while !boardReady, and recovers Step 1 + 1008 conflict", async t => {
  const omitted = stage(t, { omitDefaultModelHandler: true });
  const panelOmitted = await omitted.mount([
    { roleId: omitted.role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);
  const omittedPipe = [...panelOmitted.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  await click(omittedPipe[0]);
  assert.equal(panelOmitted.querySelector<HTMLButtonElement>("button[aria-label='Default model for RD']")?.disabled, true,
    "Disable Step 1 Default CLI selector when onRoleDefaultModelChange is omitted so edits cannot be silently dropped");

  const flow = stage(t, { projectRules: "Initial rules" });
  const panel = await flow.mount([
    { roleId: flow.role.id, count: 0, cliOrder: ["p-default"], overrides: "", skills: [] },
  ]);
  const pipe = [...panel.querySelectorAll<HTMLButtonElement>("[role='tablist'][aria-label='Instruction layers'] [role='tab']")];
  await click(pipe[0]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!, "Persisted before 1008");
  await click(pipe[2]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Team draft hitting 1008");
  await click(pipe[1]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Rules waiting after 1008");

  let failReload = true;
  flow.control.handle("projectBoard.get", () => {
    if (failReload) throw new FakeRpcError("Board reload failed", 500);
    return flow.getBoard();
  });
  flow.control.handle("project.updateTeam", input => {
    if (input.expectedRevision === 1) {
      flow.setBoard({ ...flow.getBoard(), revision: 2 });
      throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 2 });
    }
    const current = flow.getBoard();
    const updated = { ...current.teams[0], config: { ...current.teams[0].config, roles: input.roles } };
    const next = { ...current, revision: current.revision + 1, undoDepth: current.undoDepth + 1, teams: [updated] };
    flow.setBoard(next);
    return next;
  });

  await click(findButton(panel, "Save roles"));
  await flow.control.until(() => Boolean(panel.querySelector("[role='alert']")?.textContent?.includes("Could not load this project board.")));
  assert.equal(flow.control.requests.filter(req => req.method === "role.update").length, 1);
  assert.equal(flow.control.requests.filter(req => req.method === "project.update").length, 0);

  await click(findButton(panel, "Discard"));
  await click(pipe[0]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Global role']")!, "Role-only edit while board missing");
  assert.equal(findButton(panel, "Save roles").disabled, true,
    "Disable Role-only save uniformly while !boardReady");
  await click(findButton(panel, "Discard"));

  await click(pipe[1]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Rules-only edit while board missing");
  assert.equal(findButton(panel, "Save roles").disabled, true,
    "Disable Project-rules-only save uniformly while !boardReady");

  await click(pipe[2]);
  await fill(panel.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Team draft retried after recovery");

  failReload = false;
  await click(findButton(panel.querySelector("[role='alert']")!, "Retry"));
  await flow.control.until(() => !findButton(panel, "Save roles").disabled);
  await click(findButton(panel, "Save roles"));
  await flow.control.until(() => !panel.isConnected);
  assert.equal(flow.control.requests.filter(req => req.method === "role.update").length, 1,
    "Retry after 1008 recovery must not re-send already persisted Step 1 Role update");
  const teamReqs = flow.control.requests.filter(req => req.method === "project.updateTeam");
  assert.equal(teamReqs.length, 2);
  assert.equal(teamReqs[1].params.input.expectedRevision, 2);
  assert.equal(teamReqs[1].params.input.roles[0].overrides, "Team draft retried after recovery");
  assert.equal(flow.control.requests.filter(req => req.method === "project.update").at(-1)?.params.input.config.rules,
    "Rules-only edit while board missing");
});

test("Plain folder Team editor allows a remote Global role default but keeps the Project model locked", async t => {
  const changes: Array<[string, string]> = [];
  const { mount, control, role } = stage(t, {
    plain: true,
    onRoleDefaultModelChange: (roleId, profileId) => changes.push([roleId, profileId]),
  });
  const dialog = await mount();
  const workerOption = () => {
    const option = [...dialog.querySelectorAll<HTMLButtonElement>("[role='option']")].find(item => item.textContent?.includes("-p extra"));
    assert.ok(option);
    return option;
  };
  await click(dialog.querySelector<HTMLButtonElement>(".home-team-pipe-step")!);
  await click(dialog.querySelector<HTMLButtonElement>("button[aria-label='Default model for RD']")!);
  assert.notEqual(workerOption().getAttribute("aria-disabled"), "true");
  await click(workerOption());
  await click(findTab(dialog, "Models"));
  await click(dialog.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']")!);
  assert.equal(workerOption().getAttribute("aria-disabled"), "true");
  await escapeKey();
  await click(findButton(dialog, "Save roles"));
  assert.deepEqual(changes, [[role.id, "p-extra"]]);
  assert.equal(control.requests.some(request => request.method === "project.updateTeam"), false);
});

test("Plain folder Project Home and Team editor flag a cross-Machine fallback until aligned", async t => {
  const { view, mount, getBoard, control } = stage(t, { plain: true });
  const original = getBoard().teams[0].config.roles[0];
  const dialog = await mount([{ ...original, cliOrder: ["p-default", "p-extra"] }]);
  assert.ok(view.querySelector(".project-home > [role='alert']"));
  await click(findTab(dialog, "Models"));
  await click(dialog.querySelector<HTMLButtonElement>("button[aria-label='RD model 2']")!);
  const locked = dialog.querySelector<HTMLButtonElement>("[role='option'][aria-disabled='true']")!;
  assert.ok(locked);
  await click(locked);
  await escapeKey();
  await fill(dialog.querySelector("select[aria-label='RD startup']")!, "2");
  assert.equal(findButton(dialog, "Save roles").disabled, true);
  assert.ok(dialog.querySelector(".home-team-role-model.invalid"));
  await click(findButton(dialog, "Align models to gpu-box-01"));
  await click(findButton(dialog, "Save roles"));
  await control.until(() => getBoard().revision === 2);
  assert.deepEqual(getBoard().teams[0].config.roles, [{ ...original, count: 2 }]);
});

test("Plain folder Project Home aligns the saved Team and Manager without dropping valid fallback models", async t => {
  const { view, mount, getBoard, control } = stage(t, { plain: true });
  const original = getBoard().teams[0].config.roles[0];
  const manager = getBoard().managers[0];
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager",
    value: { ...manager, config: { ...manager.config, cliOrder: ["p-extra", "p-custom"] } } } } });
  control.handle("manager.update", ({ config }) => {
    const value = { ...manager, config };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value } } });
    return value;
  });
  const dialog = await mount([{ ...original, cliOrder: ["p-extra", "p-work"] }]);
  await click(findButton(dialog, "Close"));
  const home = view.querySelector<HTMLElement>(".project-home")!;
  await click(findButton(home, "Align models to gpu-box-01"));
  await control.until(() => !home.querySelector(".alignment-alert"));
  assert.deepEqual(getBoard().teams[0].config.roles, [{ ...original, cliOrder: ["p-default", "p-work"] }]);
  assert.deepEqual(control.requests.find(req => req.method === "manager.update")?.params.input,
    { id: manager.id, config: { ...manager.config, cliOrder: ["p-default", "p-custom"] } });
});
