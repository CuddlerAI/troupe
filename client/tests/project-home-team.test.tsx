import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { profileDisplayName } from "../src/cli-flags";
import { ControlClient } from "../src/control-client";
import type { CliProfile, Machine, Manager, Project, ProjectBoardState, Role, Team } from "../src/generated/contract";
import { ProjectHome } from "../src/project-home";
import { FakeControl } from "./fake-control";
import { click, fill } from "./org-dom";

function stage(t: test.TestContext) {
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
  const role: Role = { id: "role:rd", config: { name: "RD", instructions: "Build features", writesCode: true } };
  const project: Project = {
    id: "project:troupe",
    directoryKind: "git",
    hostingAccess: "ready",
    config: {
      name: "Troupe",
      primaryMachineId: machine.id,
      repositories: [{ machineId: machine.id, path: "/workspace/troupe" }],
      repository: "/workspace/troupe",
      integrationBranch: "main",
    },
  };
  const team: Team = {
    id: "team:troupe",
    projectId: project.id,
    config: {
      name: "troupe Team",
      roles: [{ roleId: role.id, count: 1, cliOrder: ["p-default"], overrides: "", skills: [] }],
    },
  };
  const manager: Manager = {
    id: "manager:m1",
    projectId: project.id,
    config: { name: "Manager", defaultTeamId: team.id, cliOrder: ["p-default"], scope: "Main", handbook: "" },
  };
  let board: ProjectBoardState = {
    projectId: project.id,
    revision: 1,
    undoDepth: 0,
    integrationBranch: "main",
    managers: [manager],
    teams: [team],
    customWidgets: [],
    diagnostics: {},
    approvals: [],
    widgets: [],
    layout: [],
    snapshots: {},
  };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: machine } } });
  for (const value of profiles) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: role } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value: team } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value: manager } } });
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("project.updateTeam", input => {
    const updated: Team = { ...team, config: { ...team.config, roles: input.roles } };
    board = { ...board, revision: board.revision + 1, teams: [updated] };
    return board;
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
  async function mount(overrideRoles?: Team["config"]["roles"]) {
    if (overrideRoles) {
      board = { ...board, teams: [{ ...team, config: { ...team.config, roles: overrideRoles } }] };
    }
    await control.until(() => client.store.getState().snapshot.cliProfiles.length === profiles.length);
    await act(async () => root.render(
      <ProjectHome
        client={client}
        project={project}
        snapshot={client.store.getState().snapshot}
        roleDefaultModels={{}}
        sidebarToggle={null}
        notices={null}
        openSession={() => {}}
      />,
    ));
    await control.until(() => !view.querySelector<HTMLButtonElement>("button[aria-label='Edit team']")?.disabled);
    await click(view.querySelector<HTMLButtonElement>("button[aria-label='Edit team']")!);
    return view.querySelector<HTMLElement>("[aria-label='Edit project team']")!;
  }
  return { view, control, profiles, role, mount };
}

function escapeKey() {
  return act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
}

test("ProjectHomeTeam keeps Save team disabled when re-selecting the current model, associates Startup label and dismisses popover on outside click", async t => {
  const { view, mount } = stage(t);
  const panel = await mount();
  const save = [...panel.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Save team")!;
  assert.equal(save.disabled, true);
  const startupSelect = panel.querySelector<HTMLSelectElement>("select[aria-label='RD startup']")!;
  const startupLabel = [...panel.querySelectorAll<HTMLLabelElement>("label")].find(el => el.textContent === "Startup");
  assert.ok(startupLabel && startupSelect.id && startupLabel.htmlFor === startupSelect.id,
    "Startup label must associate with the RD startup select via htmlFor/id");

  const primary = panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']");
  assert.ok(primary, "Expected ModelCombobox trigger button for RD model 1");
  await click(primary);
  const listbox = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  const currentOption = listbox.querySelector<HTMLButtonElement>("[role='option'][aria-selected='true']")!;
  await click(currentOption);
  assert.equal(document.querySelector("[role='listbox']") === null, true);
  assert.equal(save.disabled, true, "Re-selecting the current model must keep Save team disabled");

  await click(primary);
  assert.ok(document.querySelector("[role='listbox'][aria-label='RD model 1']"));
  await act(async () => {
    panel.querySelector(".home-team-heading strong")!.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true }));
  });
  assert.equal(document.querySelector("[role='listbox']") === null, true, "Outside pointerdown closes the ModelCombobox popover");
  assert.ok(view.querySelector("[aria-label='Edit project team']"), "Outside pointerdown keeps ProjectHomeTeam open");
});

test("ProjectHomeTeam uses ModelCombobox to distinguish identical models by flags and custom labels, search flags, swap slots, cap at 5 and layer Escape", async t => {
  const { view, mount } = stage(t);
  const panel = await mount();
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
  assert.equal(document.querySelector("[role='listbox']") === null, true, "First Escape closes only the ModelCombobox popover");
  assert.ok(view.querySelector("[aria-label='Edit project team']"), "ProjectHomeTeam stays open after closing the popover");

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

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']")!);
  const swapList = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  await fill(swapList.querySelector("input")!, "Work");
  await click(swapList.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(panel.querySelector("button[aria-label='RD model 1'] .flag-chip")?.textContent, "-p work");
  assert.equal(panel.querySelector("button[aria-label='RD model 2'] .flag-chip")?.textContent, "-p custom");

  await click(panel.querySelector<HTMLButtonElement>("button[aria-label='Remove RD fallback 4']")!);
  assert.ok(panel.querySelector("button[aria-label='Add RD fallback model']"));

  await escapeKey();
  assert.equal(view.querySelector("[aria-label='Edit project team']") === null, true, "Second Escape closes ProjectHomeTeam");
});

test("ProjectHomeTeam shows Unavailable profile for deleted IDs and keeps Save team disabled until replaced", async t => {
  const { role, mount } = stage(t);
  const panel = await mount([{ roleId: role.id, count: 1, cliOrder: ["p-deleted"], overrides: "", skills: [] }]);
  const primary = panel.querySelector<HTMLButtonElement>("button[aria-label='RD model 1']");
  assert.ok(primary, "Expected ModelCombobox trigger button for RD model 1");
  const save = [...panel.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent === "Save team")!;
  assert.equal(primary.querySelector(".combo-placeholder")?.textContent, "Unavailable profile");
  assert.equal(save.disabled, true);
  await click(primary);
  const list = document.querySelector<HTMLElement>("[role='listbox'][aria-label='RD model 1']")!;
  await fill(list.querySelector("input")!, "custom");
  await click(list.querySelector<HTMLButtonElement>("[role='option']")!);
  assert.equal(primary.querySelector(".flag-chip")?.textContent, "-p custom");
  assert.equal(save.disabled, false);
});
