import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { profileDisplayName } from "../src/cli-flags";
import { ControlClient } from "../src/control-client";
import type { CliProfile, Machine } from "../src/generated/contract";
import { buildModelOptions, formatModelOptionText, ModelCombobox, profileToOption, ProfileModelSpec } from "../src/model-spec";
import { ProfileSwitcher } from "../src/profile-switcher";
import { FakeControl } from "./fake-control";
import { click, fill } from "./org-dom";

const tiered: CliProfile = { id: "profile:1", config: {
  cli: "agy", model: "gemini-4-neon-xhigh", machineId: "machine:worker", name: "Primary", flags: [],
} };
const standalone: CliProfile = { id: "profile:2", config: {
  ...tiered.config, name: "Secondary", model: "gemini-pro-orchestrator-neon",
} };

test("Antigravity display tiers split from the model name unless reasoning is explicit", () => {
  for (const suffix of ["low", "medium", "high", "xhigh", "max", "ultra"]) {
    const model = "gemini-4-neon-" + suffix;
    const option = profileToOption({ ...tiered, config: { ...tiered.config, model } }, [], null);
    assert.deepEqual([option.model, option.tier], ["gemini-4-neon", suffix]);
  }
  const explicit = profileToOption({ ...tiered, config: { ...tiered.config, reasoning: "medium" } }, [], null);
  assert.deepEqual([explicit.model, explicit.tier], ["gemini-4-neon-xhigh", "medium"]);
  const codex = profileToOption({ ...tiered, config: { ...tiered.config, cli: "codex" } }, [], null);
  assert.deepEqual([codex.model, codex.tier], ["gemini-4-neon-xhigh", null]);
});

test("a bound Antigravity profile distinguishes discovered suffix tiers from explicit reasoning", () => {
  const machine: Machine = {
    id: "machine:worker", config: { name: "Worker", canSleep: false }, address: { kind: "ssh", host: "worker" },
    connection: "online", setup: { kind: "ready" }, hcVersionStatus: "supported", toolHealth: [],
    cliHealth: [{ cli: "agy", login: "loggedIn", versionStatus: "supported", models: [
      { model: "gemini-4-neon-xhigh", levels: [] }, { model: "custom-high", levels: ["medium"] },
    ] }],
  };
  const legacy = profileToOption({ ...tiered, config: { ...tiered.config, reasoning: "xhigh" } }, [machine], null);
  assert.deepEqual([legacy.model, legacy.tier], ["gemini-4-neon", "xhigh"]);
  const explicit = profileToOption({ ...tiered, config: { ...tiered.config, model: "custom-high", reasoning: "medium" } },
    [machine], null);
  assert.deepEqual([explicit.model, explicit.tier], ["custom-high", "medium"]);
});

test("the model picker shows a single check on the selected option", async t => {
  const options = buildModelOptions({ cliProfiles: [tiered, standalone], machines: [] }, null);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(async () => root.render(<ModelCombobox value={standalone.id} options={options} onChange={() => {}} />));
  await click(view.querySelector("button")!);
  const list = document.querySelector("[role='listbox']")!;
  const selected = list.querySelector("[role='option'][aria-selected='true']")!;
  const other = list.querySelector("[role='option'][aria-selected='false']")!;
  assert.equal(selected.querySelector(".model-id")?.textContent, standalone.config.model);
  assert.ok(selected.querySelector("svg.combo-selected-check"));
  assert.equal(list.querySelectorAll(".combo-selected-check").length, 1);
  assert.ok(!other.querySelector(".combo-selected-check"));
  assert.ok(!list.querySelector("[aria-label='Verified'], .combo-verified, .combo-selected-dot"));
});

test("the model popover aligns with the trigger and clamps to both viewport edges", async t => {
  const options = buildModelOptions({ cliProfiles: [tiered], machines: [] }, null);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const vw = window.innerWidth;
  for (const [align, x, expectedLeft] of [
    [undefined, 300, 300], ["right", 300, 240], ["right", 10, 8], ["right", vw - 200, vw - 268],
  ] as const) {
    await act(async () => root.render(<ModelCombobox align={align} options={options} value={tiered.id} onChange={() => {}} />));
    view.querySelector<HTMLElement>(".combo-wrap")!.getBoundingClientRect = () => new window.DOMRect(x, 100, 200, 27);
    const trigger = view.querySelector("button")!;
    await click(trigger);
    const menu = document.querySelector<HTMLElement>("[role=listbox]")!;
    assert.equal(menu.style.width, "260px");
    assert.equal(menu.style.left, expectedLeft + "px", "Anchor the menu to the requested edge and leave 8px at the viewport boundary.");
    await click(trigger);
  }
});

test("the profile picker separates model details from custom names and the automatic action", async t => {
  const machineName = "gpu-box-01";
  const gemini = { ...profileToOption(tiered, [], null), machineName, connection: "online" as const };
  const names = [undefined, "  ", gemini.model, gemini.fullModel, "GEMINI-4-NEON · XHIGH",
    machineName + " · gemini-4-neon · xhigh", machineName + " · gemini-4-neon-xhigh",
    machineName + " · gemini-4-neon-xhigh · xhigh"];
  const defaults = names.map((profileName, i) => ({ ...gemini, id: "gemini-" + i, profileName }));
  const codex = { ...gemini, id: "codex", cli: "codex" as const, model: "gpt-6.2-astra", fullModel: "gpt-6.2-astra",
    tier: "ultra", profileName: machineName + " · gpt-6.2-astra · ultra" };
  const custom = { ...codex, id: "spare", profileName: "  Spare Codex  ", canSleep: true };
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  let resumed = false;
  await act(async () => root.render(<ModelCombobox profile options={[...defaults, codex, custom]}
    value={codex.id} onChange={() => {}} returnToAuto={() => { resumed = true; }} />));
  const trigger = view.querySelector<HTMLElement>(".profile-trigger")!;
  assert.deepEqual([...trigger.children].map(el => el.textContent), [codex.model, codex.tier]);
  assert.equal(trigger.title, "gpu-box-01 · Codex · gpt-6.2-astra · ultra");
  await click(view.querySelector("button")!);
  const list = document.querySelector<HTMLElement>("[role='listbox'].combo-popover-profile")!;
  assert.equal(list.style.width, "308px");
  assert.equal(list.querySelector<HTMLElement>(".combo-list")!.style.maxHeight, "278px");
  const action = list.querySelector<HTMLButtonElement>(".combo-action")!;
  assert.equal(action.textContent, "Return to automatic");
  assert.ok(action.querySelector("svg[aria-hidden='true']"));
  assert.ok(list.querySelector("[role='separator']") === null, "Hide the decorative divider from the listbox accessibility tree");
  assert.equal(action.nextElementSibling?.matches(".combo-divider[aria-hidden='true']"), true);
  const cards = [...list.querySelectorAll(".combo-item-profile")];
  assert.equal(cards.length, defaults.length + 2);
  assert.ok(!list.querySelector(".host-chip, [role='group']"));
  for (const [i, card] of cards.entries()) {
    const agy = i < defaults.length;
    const model = agy ? gemini.model : codex.model;
    const meta = machineName + (agy ? " · Antigravity" : " · Codex") + (i === cards.length - 1 ? " · Spare Codex" : "");
    assert.equal(card.querySelector(".combo-profile-meta")?.textContent, meta);
    assert.ok(card.querySelector(".dot-green[aria-label='online']"));
    const modelId = card.querySelector<HTMLElement>(".combo-profile-model .model-id")!;
    assert.equal(modelId.textContent, model);
    assert.equal(modelId.title, model);
    assert.equal(card.querySelector(".tier-chip")?.textContent, agy ? gemini.tier : codex.tier);
    assert.ok(card.textContent!.startsWith(meta));
    for (const text of [machineName, model]) assert.equal(card.textContent!.split(text).length, 2);
  }
  assert.ok(cards.at(-1)!.querySelector(".combo-profile-meta [aria-label='Can sleep']"));
  t.mock.getter(window, "innerWidth", () => 232);
  await act(async () => { window.dispatchEvent(new window.Event("resize")); });
  assert.equal(list.style.width, "216px");
  assert.equal(list.style.left, "8px");
  await fill(list.querySelector("input")!, "missing profile");
  assert.ok(list.querySelector(".combo-divider") === null, "Hide the divider when the profile search has no matches");
  await click(action);
  assert.ok(resumed);
});

test("profile triggers lead with the model and tier and keep the live Machine and custom name in the title", async t => {
  const options = buildModelOptions({ cliProfiles: [tiered, standalone], machines: [] }, null);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const render = (value: string, triggerMachine?: string) => act(async () => root.render(
    <ModelCombobox profile showMachine triggerMachine={triggerMachine} options={options} value={value} onChange={() => {}} />));
  await render(tiered.id, "gpu-box-01");
  const trigger = view.querySelector<HTMLElement>(".profile-trigger")!;
  assert.deepEqual([...trigger.children].map(el => el.className), ["dot dot-dim", "model-id", "tier-chip", "profile-trigger-machine"]);
  assert.equal(trigger.firstElementChild?.getAttribute("aria-label"), "unregistered");
  assert.equal(trigger.querySelector(".model-id")?.textContent, "gemini-4-neon");
  assert.equal(trigger.querySelector(".tier-chip")?.textContent, "xhigh");
  assert.equal(trigger.querySelector(".machine-name")?.textContent, "gpu-box-01");
  assert.equal(trigger.querySelector(".model-sep")?.getAttribute("aria-hidden"), "true");
  assert.equal(trigger.title, "gpu-box-01 · Antigravity · Primary · gemini-4-neon · xhigh");
  await render(standalone.id);
  assert.ok(!trigger.querySelector(".tier-chip"));
  assert.equal(trigger.querySelector(".machine-name")?.textContent, options[1].machineName);
});

test("a missing profile shows the live Machine or placeholder without exposing the profile ID", async t => {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  for (const [value, machine] of [["", "Control plane"], ["profile:deleted", "Unregistered machine worker"], ["profile:deleted", ""]]) {
    await act(async () => root.render(<ModelCombobox profile triggerMachine={machine} value={value} options={[]}
      placeholder="No profile" onChange={() => {}} />));
    assert.equal(view.querySelector("button")!.textContent, machine || "No profile");
    assert.equal(view.querySelector<HTMLElement>(".machine-name")!.title, machine || "No profile");
  }
});

test("the profile switcher omits only a single online primary Machine, including its hc alias", async t => {
  const client = new ControlClient(new FakeControl().open, "desktop");
  client.store.setState({ controlMachineId: "machine:control" });
  const worker: Machine = { id: "machine:worker", hcMachineId: "dev", config: { name: "Worker", canSleep: false },
    address: { kind: "ssh", host: "worker" }, connection: "online", setup: { kind: "ready" },
    hcVersionStatus: "supported", toolHealth: [], cliHealth: [] };
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  async function machineName(machines: Machine[], { machineId = worker.id, fallbackMachineId = worker.id, otherId = "machine:dev" } = {}) {
    const other = { ...standalone, config: { ...standalone.config, machineId: otherId } };
    await act(async () => root.render(<ProfileSwitcher client={client} owner="Manager" target={{ kind: "manager", sessionId: "session:1" }}
      machineId={machineId} fallbackMachineId={fallbackMachineId} machines={machines} profiles={[tiered, other]} current={tiered.id} manual={false} />));
    return view.querySelector(".profile-trigger-machine .machine-name")?.textContent;
  }
  assert.equal(await machineName([worker]), undefined);
  assert.equal(view.querySelectorAll(".profile-trigger .dot").length, 0, "Omit the dot for an online Machine.");
  assert.equal(view.querySelector<HTMLElement>(".profile-trigger")!.title, "Worker · Antigravity · Primary · gemini-4-neon · xhigh");
  assert.equal(await machineName([worker, { ...worker, id: "machine:other" }]), "Worker");
  assert.equal(await machineName([worker], { otherId: "machine:other" }), "Worker");
  const aliasMessage = "Resolve the primary Machine ID and its hcMachineId alias to the same online Machine to avoid repeating its name";
  assert.equal(await machineName([worker], { machineId: "machine:dev" }), undefined, aliasMessage);
  assert.equal(await machineName([worker], { fallbackMachineId: "machine:dev" }), undefined, aliasMessage);
  assert.equal(await machineName([worker], { fallbackMachineId: "machine:other" }), "Worker",
    "Show the running Machine when the primary Machine is unregistered");
  for (const [connection, color] of [["connecting", "amber"], ["offline", "dim"]] as const) {
    assert.equal(await machineName([{ ...worker, connection }]), "Worker");
    assert.ok(view.querySelector(`.profile-trigger > .dot-${color}[aria-label='${connection}'] + .model-id`));
  }
  assert.equal(await machineName([]), "Unregistered machine machine:worker");
  assert.ok(view.querySelector(".profile-trigger > .dot-dim[aria-label='unregistered'] + .model-id"));
});

test("the standard picker keeps the status, model and tier together before CLI, Machine, sleep and caret", async t => {
  const option = { ...profileToOption(tiered, [], null), machineName: "Studio", connection: "online" as const, canSleep: true };
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(async () => root.render(<ModelCombobox triggerMachine="Worker" value={option.id} options={[option]} onChange={() => {}} />));
  const trigger = view.querySelector("button")!;
  assert.ok(!trigger.querySelector(".host-chip, .profile-trigger"));
  assert.ok(trigger.querySelector(".combo-model-primary + .combo-model-secondary + svg.combo-caret"));
  const primary = trigger.querySelector(".combo-model-primary")!;
  assert.ok(primary.querySelector(".dot-green[aria-label='online'] + .model-id + .tier-chip"));
  assert.equal(primary.querySelector(".model-id")?.textContent, option.model);
  assert.equal(primary.querySelector(".tier-chip")?.textContent, option.tier);
  const secondary = trigger.querySelector(".combo-model-secondary")!;
  assert.equal(secondary.textContent, "Antigravity · Studio");
  assert.ok(secondary.querySelector("svg[aria-label='Can sleep']"));
  await click(trigger);
  const list = document.querySelector<HTMLElement>("[role='listbox']")!;
  assert.equal(list.style.width, "260px");
  assert.ok(!list.querySelector(".combo-item-profile"));
  assert.equal(list.querySelector(".combo-group-label")?.textContent, "Studio");
});

test("the standard picker groups Machine aliases, puts Source first and searches the two-line options", async t => {
  const machine: Machine = {
    id: "machine:worker", hcMachineId: "dev", config: { name: "Studio", canSleep: true },
    address: { kind: "ssh", host: "worker" }, connection: "online", setup: { kind: "ready" },
    hcVersionStatus: "supported", toolHealth: [], cliHealth: [],
  };
  const alias = { ...standalone, config: { ...standalone.config, machineId: "machine:dev" } };
  const remote = { ...tiered, id: "remote", config: { ...tiered.config, machineId: "machine:control", cli: "codex" as const } };
  const options = buildModelOptions({ cliProfiles: [remote, tiered, alias], machines: [machine] }, "machine:control");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const change = t.mock.fn();
  await act(async () => root.render(<ModelCombobox compact options={options} preferredMachineId={machine.id}
    value={tiered.id} onChange={change} />));
  await click(view.querySelector("button")!);
  const list = document.querySelector("[role=listbox]")!;
  const labels = () => [...list.querySelectorAll(".combo-group-label")].map(label => label.textContent);
  assert.deepEqual(labels(), ["Studio (Source)", "Control plane"]);
  const source = list.querySelector("[role=group][aria-label='Studio (Source)']")!;
  assert.ok(source.querySelector(".combo-group-label .dot-green"));
  const cards = [...source.querySelectorAll("[role=option]")];
  assert.deepEqual(cards.map(card => card.querySelector(".model-id")?.textContent), ["gemini-4-neon", standalone.config.model]);
  assert.ok(cards[0].querySelector("svg.combo-selected-check"));
  assert.equal(cards[0].querySelector(".combo-model-primary + .combo-model-secondary")?.textContent, "Antigravity · Primary");
  const input = list.querySelector("input")!;
  await fill(input, "codex");
  assert.deepEqual(labels(), ["Control plane"]);
  await fill(input, "Antigravity");
  assert.deepEqual(labels(), ["Studio (Source)"]);
  await fill(input, "secondary");
  assert.equal(list.querySelectorAll("[role=option]").length, 1);
  await click(list.querySelector("[role=option]")!);
  assert.deepEqual(change.mock.calls[0].arguments, [alias.id]);
  assert.ok(!document.querySelector("[role=listbox]"));
});

test("the model picker and message header render and search Antigravity tier suffixes", async t => {
  const profiles = [tiered, standalone];
  const options = buildModelOptions({ cliProfiles: profiles, machines: [] }, null);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(async () => root.render(<>
    <ModelCombobox value={tiered.id} options={options} onChange={() => {}} />
    {profiles.map(profile => <ProfileModelSpec key={profile.id} profileId={profile.id} profiles={profiles} machines={[]} controlMachineId={null} />)}
  </>));
  const parts = (element: Element) => [element.querySelector(".model-id")?.textContent, element.querySelector(".tier-chip")?.textContent];
  assert.deepEqual([...view.querySelectorAll(".combo-model-primary, .model-spec")].map(parts), [
    ["gemini-4-neon", "xhigh"], ["gemini-4-neon", "xhigh"], ["gemini-pro-orchestrator-neon", undefined],
  ]);
  await click(view.querySelector("button")!);
  const list = document.querySelector("[role='listbox']")!;
  const search = list.querySelector("input")!;
  for (const query of ["gemini-4-neon-xhigh", "gemini-4-neon xhigh", "xhigh"]) {
    await fill(search, query);
    assert.deepEqual([...list.querySelectorAll("[role='option']")].map(parts), [["gemini-4-neon", "xhigh"]]);
  }
  await fill(search, "orchestrator-neon");
  assert.deepEqual([...list.querySelectorAll("[role='option']")].map(parts), [["gemini-pro-orchestrator-neon", undefined]]);
});

test("both model pickers support hyphen-prefixed searches and show flags on triggers, options and profile specs", async t => {
  const flagged: CliProfile = { id: "cli-profile:work", config: { ...tiered.config, name: "Work",
    machineId: "dev-box", cli: "codex", model: "gpt-5.4", flags: ["-p", "acme-lab"] } };
  const profiles = [flagged, { id: "cli-profile:default", config: { ...tiered.config, model: "gemini-high" } }];
  const options = buildModelOptions({ cliProfiles: profiles, machines: [] }, null);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  for (const profile of [false, true]) {
    await act(async () => root.render(<>
      <ModelCombobox value={flagged.id} options={options} onChange={() => {}} profile={profile} />
      <ProfileModelSpec profileId={flagged.id} profiles={profiles} machines={[]} controlMachineId={null} />
    </>));
    await click(view.querySelector("button")!);
    const list = document.querySelector("[role='listbox']")!;
    for (const query of ["AcMe-LaB", "-p", "-5.4", "-high", "-box"]) {
      await fill(list.querySelector("input")!, query);
      assert.deepEqual([...list.querySelectorAll("[role='option'] .model-id")].map(el => el.textContent),
        [query === "-high" ? "gemini" : "gpt-5.4"],
        "Search visible model and Machine names for " + query + " without matching the internal cli-profile ID");
      if (query !== "-high") assert.equal(list.querySelector(".flag-chip")?.getAttribute("title"), "-p acme-lab");
    }
    assert.equal(view.querySelectorAll(".flag-chip[title='-p acme-lab']").length, 2);
    await click(list.querySelector("button")!);
  }
});

test("both model pickers omit auto-generated flagged names from captions and trigger titles", async t => {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const machineName = "dev-box";
  const message = "customProfileName must omit auto-generated flagged display names from option captions and trigger titles";
  for (const config of [
    { cli: "codex" as const, model: "gpt-5.4", reasoning: "high", flags: ["-p", "acme-lab"] },
    { cli: "agy" as const, model: "gemini-4-neon-xhigh", flags: ["--verbose"] },
  ]) {
    const option = profileToOption({ id: "cli-profile:work", config: {
      ...config, machineId: machineName, name: profileDisplayName(machineName, config),
    } }, [], null);
    const cli = config.cli === "codex" ? "Codex" : "Antigravity";
    for (const profile of [false, true]) {
      await act(async () => root.render(<ModelCombobox profile={profile} value={option.id} options={[option]} onChange={() => {}} />));
      const title = view.querySelector(profile ? ".profile-trigger" : ".combo-model-caption")?.getAttribute("title");
      assert.equal(title, profile ? [machineName, cli, option.model, option.tier, option.flagsText].join(" · ")
        : cli + " · " + machineName, message);
      await click(view.querySelector("button")!);
      const item = document.querySelector("[role='option']")!;
      assert.equal(item.querySelector(".combo-model-caption")?.textContent, profile ? machineName + " · " + cli : cli, message);
      await click(item as HTMLButtonElement);
    }
  }
});

test("formatModelOptionText distinguishes default, auto-named flagged and custom-labeled profiles on the same machine", () => {
  const machine: Machine = {
    id: "machine:gpu", config: { name: "gpu-box-01", canSleep: false }, address: { kind: "ssh", host: "gpu-box-01" },
    connection: "online", setup: { kind: "ready" }, hcVersionStatus: "supported", toolHealth: [], cliHealth: [],
  };
  const worker: Machine = { ...machine, id: "machine:worker", config: { name: "worker", canSleep: false } };
  const simple: CliProfile = { id: "p0", config: {
    name: "fast-model", machineId: worker.id, cli: "codex", model: "fast-model", flags: [],
  } };
  const plain: CliProfile = { id: "p1", config: {
    name: "gpu-box-01 · gpt-6.3-astra · max", machineId: machine.id, cli: "codex", model: "gpt-6.3-astra", reasoning: "max", flags: [],
  } };
  const autoFlagged: CliProfile = { id: "p2", config: {
    ...plain.config, flags: ["-p", "custom"],
    name: profileDisplayName("gpu-box-01", { cli: "codex", model: "gpt-6.3-astra", reasoning: "max", flags: ["-p", "custom"] }),
  } };
  const workLabel: CliProfile = { id: "p3", config: {
    ...plain.config, flags: ["-p", "custom"], name: "Work · max",
  } };
  const customLabel: CliProfile = { id: "p4", config: {
    ...plain.config, flags: ["-p", "custom"], name: "custom · max",
  } };
  const format = (profile: CliProfile) => formatModelOptionText(profileToOption(profile, [machine, worker], null));
  assert.equal(format(simple), "worker · fast-model");
  assert.equal(format(plain), "gpu-box-01 · gpt-6.3-astra · max");
  assert.equal(format(autoFlagged), "gpu-box-01 · gpt-6.3-astra · max · -p custom");
  assert.equal(format(workLabel), "gpu-box-01 · gpt-6.3-astra · max · -p custom · Work");
  assert.equal(format(customLabel), "gpu-box-01 · gpt-6.3-astra · max · -p custom · custom");
  assert.equal(new Set([plain, autoFlagged, workLabel, customLabel].map(format)).size, 4);
});
