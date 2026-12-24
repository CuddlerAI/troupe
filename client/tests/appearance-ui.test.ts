import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { restoreAppearanceAfter } from "./appearance-fixture";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

async function workspace(t: TestContext, platform = "darwin") {
  const { view } = await openWorkspace(t, sessionScenario().control, undefined, undefined, {
    windowChrome: { platform, isFullScreen: async () => false, onFullScreenChange: () => () => {} },
  });
  restoreAppearanceAfter(t);
  return view;
}

async function selectCommand(view: Element, label: string) {
  const options = view.querySelectorAll<HTMLElement>('[aria-label="Quick actions"] [role="option"]');
  const option = [...options].find(item => item.querySelector(".palette-option-name")?.textContent === "Theme: " + label);
  assert.ok(option, "Include Theme: " + label + " in Quick actions");
  await act(async () => option.click());
  assert.ok(!view.querySelector("dialog[open]"));
}

test("the Project rail starts with Settings and Control Plane contains only connection and update settings", async t => {
  const view = await workspace(t);
  const footer = view.querySelector(".sidebar-app-foot")!;
  assert.ok(!footer.querySelector(".appearance-trigger, [aria-label=Appearance]"), "Keep Appearance off the Project rail");
  assert.deepEqual([...footer.querySelectorAll("button")].map(el => el.getAttribute("aria-label")), ["Settings", "Keyboard shortcuts"]);
  await press(footer, "Settings");
  const nav = view.querySelector(".settings-nav-list")!;
  await press(nav, /Control Plane/);
  const system = view.querySelector('[aria-label="Settings: Control Plane & Updates"]')!;
  assert.equal(system.querySelector(".settings-topbar-sub")?.textContent, "Connection profiles, desktop updates & setup guide");
  assert.equal(system.querySelector(".settings-system > section")?.getAttribute("aria-label"), "Control Plane Connection");
  assert.doesNotMatch(system.textContent!, /Appearance|Color Theme|Terminal & PCB/);
});

test("Interface follows Agent Capabilities and Appearance keeps two independent local choices", async t => {
  const view = await workspace(t);
  await press(view, "Settings");
  const nav = view.querySelector(".settings-nav-list")!;
  const groups = [...nav.querySelectorAll(".settings-nav-group")];
  assert.deepEqual(groups.slice(-2).map(group => group.querySelector(".settings-nav-heading")?.textContent),
    ["Agent Capabilities", "Interface"], "Put Interface immediately after Agent Capabilities");
  const item = button(groups.at(-1)!, /^Appearance/);
  assert.equal(item.querySelector(".settings-nav-right")?.textContent, "Auto");
  await press(nav, /^Appearance/);
  assert.equal(item.getAttribute("aria-current"), "page");
  const page = view.querySelector('[aria-label="Settings: Appearance"]')!;
  assert.equal(page.querySelector(".settings-topbar-sub")?.textContent, "Color theme & light-mode surface preferences for this device");
  const cards = [...page.querySelectorAll(".settings-surface-card")];
  assert.deepEqual(cards.map(card => card.querySelector(".settings-card-head strong")?.textContent),
    ["Color Theme", "Terminal & PCB surface in Light mode"]);
  const [themes, surfaces] = cards;
  assert.match(themes.textContent!, /Local preference/);
  assert.match(themes.textContent!, /Following OS · (Light|Dark)/);
  assert.match(surfaces.textContent!, /Applies when window is Light/);
  assert.match(surfaces.textContent!, /Quick switch from anywhere/);
  assert.equal(button(themes, "Auto").querySelectorAll(".appearance-mini").length, 2);
  assert.equal(button(surfaces, "Keep dark").getAttribute("aria-pressed"), "true");
  await press(surfaces, "Match theme");
  const icons = new Set<string>();
  for (const label of ["Dark", "Light", "Auto"]) {
    await press(themes, label);
    const selected = button(themes, label);
    assert.equal(selected.getAttribute("aria-pressed"), "true");
    assert.equal(themes.querySelectorAll('[aria-pressed="true"]').length, 1);
    assert.equal(item.querySelector(".settings-nav-right")?.textContent, label);
    const icon = item.querySelector("svg path")!.getAttribute("d")!;
    assert.equal(icon, selected.querySelector("strong svg path")!.getAttribute("d"));
    icons.add(icon);
    if (label !== "Auto") assert.ok(themes.textContent!.includes("Pinned · " + label));
    assert.equal(button(surfaces, "Match theme").getAttribute("aria-pressed"), "true");
    assert.equal(document.documentElement.dataset.terminalSurface, "match-theme");
  }
  assert.equal(icons.size, 3);
  await press(nav, /Control Plane/);
  await press(nav, /^Appearance/);
  const reopened = view.querySelector('[aria-label="Settings: Appearance"]')!;
  assert.equal(button(reopened, "Match theme").getAttribute("aria-pressed"), "true");
  await press(reopened, "Keep dark");
  assert.equal(document.documentElement.dataset.terminalSurface, "dark-island");
  assert.equal(button(reopened, "Auto").getAttribute("aria-pressed"), "true");
});

for (const [platform, shortcut] of [["darwin", "⌘K"], ["linux", "Ctrl+K"]]) {
  test("Appearance opens the " + shortcut + " palette and shows the new preference without leaving Settings", async t => {
    const view = await workspace(t, platform);
    await press(view, "Settings");
    const nav = view.querySelector(".settings-nav-list")!;
    await press(nav, /^Appearance/);
    const page = view.querySelector('[aria-label="Settings: Appearance"]')!;
    await press(page, "Open " + shortcut);
    await selectCommand(view, "Dark");
    assert.ok(page.isConnected);
    assert.equal(button(page, "Dark").getAttribute("aria-pressed"), "true");
    assert.equal(nav.querySelector(".active .settings-nav-right")?.textContent, "Dark");
    await press(view, "Back to app");
    for (const label of ["Light", "Dark", "Auto (Follow System)"]) {
      const event = new window.KeyboardEvent("keydown", {
        key: "k", metaKey: platform === "darwin", ctrlKey: platform !== "darwin", bubbles: true, cancelable: true,
      });
      await act(async () => { document.body.dispatchEvent(event); });
      await selectCommand(view, label);
      const preference = label.split(" ")[0].toLowerCase();
      assert.equal(JSON.parse(window.localStorage.getItem("troupe.appearance.v1")!).preference, preference);
      if (preference !== "auto") assert.equal(document.documentElement.dataset.theme, preference);
      assert.ok(!view.querySelector(".settings-nav-list, .appearance-trigger"));
    }
  });
}
