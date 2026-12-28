import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { Entity } from "../../src/generated/contract";
import { creationScenario } from "../board-creation";
import { FakeRpcError } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { checkUiBaseline, eachWindow } from "./browser";

function stage() {
  const control = creationScenario("development-machine-".repeat(9) + "01");
  const model = "gpt-5.4-codex-2026-03-05-extra-long-context";
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile",
    value: { id: "cli-profile:p1", config: { name: model, cli: "codex", model, reasoning: "high", flags: [], machineId: "machine:m1" } },
  } } });
  const projectId = "project:troupe";
  const path = "/workspace/troupe";
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project",
    value: { id: projectId, directoryKind: "git", hostingAccess: "ready", config: { name: "Troupe",
      primaryMachineId: "machine:m1", repository: path, integrationBranch: "main", repositories: [{ machineId: "machine:m1", path }] } },
  } } });
  for (const name of ["Reviewer", "Designer", "QA", "Documentation", "Release"]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role",
      value: { id: "role:" + name.toLowerCase(), config: { name, instructions: "Review the project." } },
    } } });
  }
  const widgetId = "builtin:ci-health";
  control.handle("projectBoard.get", () => ({ projectId, revision: 0, undoDepth: 0, integrationBranch: "main",
    managers: [], teams: [], approvals: [], customWidgets: [], diagnostics: {},
    widgets: [{ id: widgetId, title: "CI health", modes: ["kpi"] }], layout: [{ widgetId, x: 0, y: 0, w: 1, h: 1, mode: "kpi" }],
    snapshots: { [widgetId]: { status: "ok", kpi: { headline: "Passing", sub: "Latest build" } } },
  }));
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", branch: "main" }));
  control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  control.handle("project.listDirectories", ({ query }) => {
    const home = "/home/developer";
    const path = home + "/projects/" + "deep-directory/".repeat(8) + "workspace";
    const name = "long-project-name-".repeat(7);
    return {
      home, path, parent: path.slice(0, path.lastIndexOf("/")), truncated: true,
      shortcuts: ["Home", "workspace", "Code", "projects", "Documents"].map(label => ({ label, path: home + "/" + label })),
      entries: [
        { name, path: path + "/" + name, kind: "git", branch: "feature/" + name },
        { name: "project-docs", path: path + "/project-docs", kind: "plain" },
        ...(query ? [] : [{ name: "reports", path: path + "/reports", kind: "plain" as const }]),
      ],
    };
  });
  return control;
}

async function setup(page: Page) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    Object.assign(window, { windowChrome: {
      platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {},
    } });
  });
}

function contrast(error: Element) {
  const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
  const layers: CSSStyleDeclaration[] = [];
  for (let el: Element | null = error; el; el = el.parentElement) layers.unshift(getComputedStyle(el));
  function paint(color: string) {
    ctx.fillStyle = color;
    ctx.fillRect(0, 0, 1, 1);
  }
  function luminance() {
    const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, value => {
      const channel = value / 255;
      return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  }
  paint("white");
  for (const layer of layers) {
    if (layer.opacity !== "1" || layer.backgroundImage !== "none") throw Error("Measure the rendered field error over its composited background.");
    paint(layer.backgroundColor);
  }
  const background = luminance();
  const style = getComputedStyle(error);
  ctx.fillStyle = style.getPropertyValue("--red").trim();
  const red = ctx.fillStyle;
  paint(style.color);
  if (ctx.fillStyle !== red || style.fontSize !== style.getPropertyValue("--text-sm").trim()) {
    throw Error("Render inline errors with --red and --text-sm.");
  }
  const text = luminance();
  return (Math.max(text, background) + 0.05) / (Math.min(text, background) + 0.05);
}

async function checkDialog(page: Page, dialog: Locator, scrollSelector = ".modal-body") {
  const viewport = page.viewportSize()!;
  const box = (await dialog.boundingBox())!;
  assert.ok(await dialog.evaluate(el => el.matches("dialog:modal")), "Open the form in the native modal layer.");
  assert.ok(box.y >= 44 && box.x >= 0 && box.x + box.width <= viewport.width && box.y + box.height <= viewport.height,
    "Keep the complete dialog inside the viewport and below the macOS traffic lights.");
  const scroll = await dialog.locator(scrollSelector).evaluate(el => {
    const initial = el.scrollTop;
    const distance = el.scrollHeight - el.clientHeight;
    el.scrollTop = el.scrollHeight;
    const reachable = getComputedStyle(el).overflowY === "auto" && el.clientHeight > 0 && el.scrollWidth <= el.clientWidth + 1
      && Math.abs(distance - el.scrollTop) <= 1;
    el.scrollTop = initial;
    return { reachable, distance };
  });
  assert.ok(scroll.reachable, "Allow the form body to scroll to its last field without horizontal clipping.");
  if (viewport.height === 600) assert.ok(scroll.distance > 0, "Exercise a populated form that needs to scroll in a 600px window.");
  return "dialog y=" + box.y + " scroll=" + scroll.distance;
}

async function checkField(scope: Locator, field: Locator, submit: string, invalid: string, valid: string, prepare?: () => Promise<void>) {
  assert.notEqual(await field.getAttribute("aria-invalid"), "true", "Wait for interaction before marking a pristine field invalid.");
  await field.fill(invalid);
  await field.press("Tab");
  const errorId = await field.evaluate(el => el.getAttribute("aria-describedby")?.split(/\s+/)
    .find(id => document.getElementById(id)?.matches(".field-error")));
  assert.ok(errorId, "Associate the blurred invalid input with its inline field error.");
  const error = scope.locator('.field-error[id=' + JSON.stringify(errorId) + ']');
  assert.equal(await field.getAttribute("aria-invalid"), "true");
  assert.equal(await error.count(), 1);
  assert.ok((await error.innerText()).trim());
  await field.fill(valid);
  await error.waitFor({ state: "detached" });
  assert.notEqual(await field.getAttribute("aria-invalid"), "true", "Clear the inline error as soon as the value is valid.");
  await prepare?.();
  await field.fill(invalid);
  await scope.getByRole("button", { name: submit, exact: true }).press("Enter");
  await error.waitFor();
  assert.ok(await field.evaluate((el, id) => {
    const style = getComputedStyle(el.closest(".folder-input-row") ?? el);
    return style.borderTopWidth === "1px" && style.borderTopStyle === "solid"
      && style.borderTopColor === getComputedStyle(document.getElementById(id)!).color;
  }, errorId), "Give the invalid field a thin red border.");
  assert.ok(await field.evaluate(el => {
    const style = getComputedStyle(el.closest(".folder-input-row") ?? el);
    return el === document.activeElement && el.matches(":focus-visible") && style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0;
  }), "Show the keyboard focus ring on the first invalid field after submission.");
  for (const target of [field, error]) {
    const covered = await target.evaluate(el => {
      const box = el.getBoundingClientRect();
      const x = box.left + box.width / 2, y = box.top + box.height / 2;
      const points = [[box.left + 1, y], [box.right - 1, y], [x, box.top + 1], [x, box.bottom - 1]];
      return points.filter(([x, y]) => !el.contains(document.elementFromPoint(x, y)))
        .map(([x, y]) => ({ x, y, covering: document.elementFromPoint(x, y)?.className, field: el.id }));
    });
    assert.deepEqual(covered, [], "Reveal the focused field and its full error message inside the scrolling form.");
  }
  const ratio = await error.evaluate(contrast);
  assert.ok(ratio >= 4.5, "Increase the contrast of inline validation text on its actual form surface to at least 4.5:1 (measured " + ratio + ").");
  return ratio.toFixed(2);
}

async function checkProjectLayout(create: Locator) {
  const geometry = await create.evaluate(dialog => {
    const box = (selector: string) => dialog.querySelector(selector)!.getBoundingClientRect();
    const name = box("#project-name-input");
    const aux = dialog.querySelector("label[for=project-folder-input] + .field-label-aux")!;
    const model = box('[aria-label="Manager model"]');
    const dot = box(".combo-model-primary .dot");
    const id = box(".combo-model-primary .model-id");
    const folder = box(".folder-input-row");
    return {
      aligned: [folder, box("#run-machine-select"), model].every(el => el.left === name.left && el.right === name.right),
      stacked: box("#run-machine-select").bottom < folder.top && folder.bottom < name.top,
      truncated: aux.scrollWidth > aux.clientWidth && getComputedStyle(aux).textOverflow === "ellipsis"
        && getComputedStyle(aux).whiteSpace === "nowrap",
      dotInset: dot.left - model.left, nameGap: id.left - dot.right,
      modelFits: id.width > 0 && id.right < box(".combo-model-secondary").left,
    };
  });
  assert.ok(geometry.aligned && geometry.stacked, "Align both edges of the stacked machine, folder, name and Manager controls.");
  assert.ok(geometry.truncated, "Truncate long Machine names on one line in the folder label.");
  assert.ok(geometry.modelFits && geometry.dotInset >= 0 && geometry.dotInset <= 14 && geometry.nameGap >= 0 && geometry.nameGap <= 9,
    "Keep the Manager status dot and model name together at the left edge. " + JSON.stringify(geometry));
}

async function checkBrowser(page: Page, create: Locator, size: string, out: string) {
  const original = page.viewportSize()!;
  await create.getByRole("button", { name: "Browse..." }).click();
  const browser = page.locator("dialog.folder-browser-dialog");
  await browser.getByRole("img", { name: "online", exact: true }).waitFor();
  const filter = browser.getByRole("textbox", { name: "Filter folders" });
  await filter.fill("project");
  await filter.press("Enter");
  await browser.getByText(/Showing the first 2 matching folders/).waitFor();
  await checkUiBaseline(page, size + " truncated folder search");
  await page.screenshot({ path: join(out, "folder-search-" + size + ".png"), scale: "css" });
  await filter.clear();
  await browser.getByText(/Showing the first 3 folders/).waitFor();
  await browser.getByRole("option", { name: /long-project-name.*Git · feature/ }).click();
  for (const viewport of [original, { width: 380, height: 600 }]) {
    const { width } = viewport;
    await page.setViewportSize(viewport);
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await checkProjectLayout(create);
    const fits = await browser.evaluate(dialog => {
      const box = dialog.getBoundingClientRect();
      const list = dialog.querySelector(".folder-list")!;
      const crumbs = dialog.querySelector(".folder-crumbs")!;
      const current = crumbs.lastElementChild!.getBoundingClientRect();
      const trail = crumbs.getBoundingClientRect();
      const visible = [...dialog.querySelectorAll(".modal-head, .modal-body, .modal-foot, .folder-path-bar, .folder-tools, .folder-shortcuts, .folder-list, [role=option], .modal-foot button, .folder-limit, .folder-limit button")];
      return dialog.matches(":modal") && box.left >= 0 && box.right <= window.innerWidth && box.top >= 44 && box.bottom <= window.innerHeight
        && current.left >= trail.left - 1 && current.right <= trail.right + 1
        && list.clientHeight >= 60 && visible.every(el => {
          const rect = el.getBoundingClientRect();
          return rect.left >= box.left && rect.right <= box.right && rect.top >= box.top && rect.bottom <= box.bottom
            && rect.height > 0 && el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1;
        });
    });
    assert.ok(fits, "Keep the folder browser and its selected row, toolbar and actions unclipped at " + width + "px.");
    await checkUiBaseline(page, width + "px folder browser");
    if (width === original.width || size === "1280x800") await page.screenshot({ path: join(out, "folder-browser-" + width + ".png"), scale: "css" });
    console.log(size + " folder browser width=" + width + "px aligned, unclipped");
  }
  const edit = browser.getByRole("button", { name: "Edit path", exact: true });
  await browser.getByRole("button", { name: "enter a path", exact: true }).click();
  const input = browser.getByRole("textbox", { name: "Folder path", exact: true });
  await input.fill("/discard");
  const cancel = browser.locator(".folder-path-bar").getByRole("button", { name: "Cancel" });
  assert.ok(await cancel.evaluate(el => {
    const bar = el.parentElement!;
    const box = el.getBoundingClientRect();
    return bar.scrollWidth <= bar.clientWidth + 1 && el.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  }), "Keep the inline Cancel button reachable in a narrow folder browser.");
  await checkUiBaseline(page, "380px Edit path");
  await cancel.click();
  await edit.click();
  await input.press("Escape");
  await edit.waitFor();
  await browser.getByRole("button", { name: "New folder", exact: true }).click();
  const name = browser.getByRole("textbox", { name: "New folder name" });
  await name.waitFor();
  await checkUiBaseline(page, "380px New folder");
  await name.press("Escape");
  await name.waitFor({ state: "detached" });
  assert.ok(await browser.getByRole("option", { selected: true }).isVisible(), "Keep the selection when cancelling either inline editor.");
  await page.keyboard.press("Escape");
  await browser.waitFor({ state: "detached" });
  assert.ok(await create.evaluate(dialog => dialog.matches(":modal")), "Dismiss only the folder browser when no inline editor is open.");
  await page.keyboard.press("Escape");
  await create.waitFor({ state: "detached" });
  await page.setViewportSize(original);
}

async function checkBranchPointer(page: Page, home: Locator) {
  const edit = home.getByRole("button", { name: "Edit integration branch" });
  const branch = home.getByRole("textbox", { name: "Integration branch" });
  const cancel = home.getByRole("button", { name: "Cancel", exact: true });
  const save = home.getByRole("button", { name: "Save branch" });
  const actionTops = () => Promise.all([save, cancel].map(action => action.evaluate(el => el.getBoundingClientRect().y)));
  await edit.click();
  await branch.fill("feature..draft");
  const before = await actionTops();
  await branch.press("Tab");
  await home.locator(".field-error").waitFor();
  const after = await actionTops();

  await cancel.press("Enter");
  await edit.click();
  await branch.fill("feature..draft");
  assert.equal(await home.locator(".field-error").count(), 0, "Exercise the first blur while the pointer is over Cancel.");
  const box = (await cancel.boundingBox())!;
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  const result = { saveShift: after[0] - before[0], cancelShift: after[1] - before[1], closed: !await branch.isVisible() };
  assert.deepEqual(result, { saveShift: 0, cancelShift: 0, closed: true },
    "Keep Save and Cancel at the same y on blur and dismiss the branch editor with one physical click.");
  return result;
}

async function checkRoleSelection(editor: Locator) {
  const group = editor.getByRole("group", { name: "Pick roles" });
  const choices = group.getByRole("button");
  await choices.first().focus();
  await choices.first().press("Tab");
  assert.ok(await choices.nth(1).evaluate(el => el === document.activeElement), "Move focus between adjacent Role choices inside the group.");
  assert.equal(await editor.locator(".field-error").count(), 0, "Keep the valid empty Role selection free of errors while tabbing within catalog roles.");
  assert.ok(await group.evaluate(el => {
    const style = document.createElement("span").style;
    style.color = getComputedStyle(el).getPropertyValue("--red");
    return [el, ...el.querySelectorAll("button")].every(choice => !choice.hasAttribute("aria-invalid")
      && choice.getAttribute("data-invalid") !== "true" && getComputedStyle(choice).borderTopColor !== style.color);
  }), "Keep ordinary Role buttons and their group free of validation attributes and red borders.");
  await group.getByRole("button", { name: "RD", exact: true }).click();
  await group.getByRole("button", { name: "Reviewer", exact: true }).click();
  const startup = editor.getByRole("button", { name: "RD startup" });
  assert.equal(await startup.count(), 1);
  await editor.getByRole("button", { name: "RD model" }).press("Tab");
  assert.ok(await startup.evaluate(el => document.activeElement === el), "Tab from Model to Startup.");
  await startup.press("ArrowDown");
  await editor.getByRole("listbox", { name: "RD startup" }).waitFor();
  await checkUiBaseline(editor.page(), "Create Project Startup before validation");
  await editor.page().keyboard.press("End");
  await editor.page().keyboard.press("Enter");
  assert.equal(await startup.innerText(), "Pre-start ×5");
  assert.equal(await editor.locator(".field-error").count(), 0, "Enter in Startup must not submit or validate the form.");
  await startup.press("Tab");
  assert.ok(await editor.getByRole("button", { name: "Remove RD" }).evaluate(el => document.activeElement === el));
}

async function evidence(page: Page, size: string, out: string, name: string, ratio: string, geometry?: string) {
  console.log(size + " " + name + " contrast=" + ratio + ":1 focus=visible" + (geometry ? " " + geometry : ""));
  if (size !== "1280x800") return;
  const png = await page.screenshot({ path: join(out, "form-validation-" + name + ".png"), scale: "device" });
  assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [2560, 1600], "Capture the 1280x800 form at DPR 2.");
}

async function check(page: Page, size: string, out: string) {
  await page.locator(".shell.has-traffic-lights").waitFor();
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  await page.getByRole("button", { name: "New project", exact: true }).click();
  const create = page.getByRole("dialog", { name: "Create Project & Team" });
  await checkProjectLayout(create);
  await checkRoleSelection(create);
  const folder = create.locator("#project-folder-input");
  const createRatio = await checkField(create, folder, "Create & Start Chat", "", "/workspace/app");
  await evidence(page, size, out, "create-project", createRatio, await checkDialog(page, create));
  await checkProjectLayout(create);
  await checkBrowser(page, create, size, out);

  await page.locator(".tree-project-row").click();
  const home = page.getByRole("main", { name: "Project home" });
  const pointer = await checkBranchPointer(page, home);
  await home.getByRole("button", { name: "Edit integration branch" }).click();
  const branch = home.getByRole("textbox", { name: "Integration branch" });
  const branchRatio = await checkField(home, branch, "Save branch", "feature..draft", "feature/draft");
  await evidence(page, size, out, "project-branch", branchRatio);

  await page.locator(".settings-trigger").click();
  await page.getByRole("button", { name: /^Roles/ }).click();
  await page.getByRole("button", { name: "New role", exact: true }).click();
  const role = page.getByRole("dialog", { name: "Global Roles" });
  const roleRatio = await checkField(role, role.locator("#tpl-role-name"), "Save role", "", "Release");
  await checkUiBaseline(page, size + " role form validation");
  await evidence(page, size, out, "role-editor", roleRatio, await checkDialog(page, role, ".home-team-detail-scroll"));
  await role.getByRole("button", { name: "Close", exact: true }).click();
  await role.waitFor({ state: "hidden" });
  console.log(size + " branch Save dy=" + pointer.saveShift + "px, Cancel dy=" + pointer.cancelShift + "px, single-click closed=" + pointer.closed
    + ", role selection and validation passed");
}

function plainStage() {
  const control = creationScenario("dev-workstation-01-long-machine-name");
  const task = sessionScenario(control);
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const model = "gpt-5.4-codex-2026-03-05-extra-long-context";
  for (const id of ["worker", "empty"]) {
    publish({ resource: "machine", value: {
      id: "machine:" + id, hcMachineId: id, address: { kind: "ssh", host: id },
      config: { name: id + "-remote-long-machine-name", canSleep: false },
      connection: "online", setup: { kind: "ready" }, hcVersion: "0.1.22", hcVersionStatus: "supported", cliHealth: [], toolHealth: [],
    } });
  }
  for (const [id, machineId] of [["cli-profile:p1", "machine:m1"], ["cli-profile:dev", "machine:worker"]]) {
    publish({ resource: "cliProfile", value: { id, config: { name: model, cli: "codex", model, reasoning: "high", flags: [], machineId } } });
  }
  publish({ resource: "project", value: { id: task.projectId, directoryKind: "plain", hostingAccess: "unsupported",
    config: { name: "Troupe", primaryMachineId: "machine:m1", repository: "/workspace/notes", repositories: [] } } });
  task.update({ managerTerminal: null, currentProfileId: "cli-profile:dev", managerMachineId: "machine:worker",
    conversationState: { kind: "stopped" }, managerState: { kind: "known", activity: { kind: "blocked", reason: "error",
      message: "Cross-Machine execution requires a Git repository", actions: ["relaunch"] } } });
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "plain", hasDotTroupe: false }));
  return control;
}

async function checkPlain(page: Page, size: string, out: string) {
  const card = page.getByRole("region", { name: "Recover Manager" });
  await card.waitFor();
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  async function capture(scene: string, panel: Locator) {
    for (const theme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.locator('html[data-theme="' + theme + '"]').waitFor();
      const label = `plain-${size}-${theme}-${scene}`;
      assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1), label + " must fit horizontally");
      for (const control of await panel.locator(".combo-model-trigger, [role='listbox']").all()) {
        assert.ok(await control.evaluate(el => el.scrollHeight <= el.clientHeight + 1
          && Array.from(el.querySelectorAll(".model-id, .combo-model-caption")).every(label =>
            label.scrollWidth <= label.clientWidth + 1 && label.scrollHeight <= label.clientHeight + 1)),
        label + " must keep model and Machine names inside their controls");
      }
      await checkUiBaseline(page, label);
      await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
      console.log(label);
    }
  }
  await capture("chat", card);
  await page.getByRole("button", { name: "New project", exact: true }).click();
  const create = page.getByRole("dialog", { name: "Create Project & Team" });
  await create.locator("#project-folder-input").fill("/workspace/notes");
  await create.getByText(/Plain folder mode/).waitFor();
  await capture("source", create.locator(".modal-body"));
  const role = create.getByRole("button", { name: "RD", exact: true });
  if (await role.getAttribute("aria-pressed") !== "true") await role.click();
  await create.locator(".role-match-note").scrollIntoViewIfNeeded();
  await capture("alignment", create.locator(".modal-body"));
  const dismiss = create.locator("button[aria-label='Dismiss alignment notice']");
  const noticeHeight = () => create.locator(".alignment-notice").evaluate(el => el.getBoundingClientRect().height);
  const height = await noticeHeight();
  await dismiss.click();
  assert.ok(await dismiss.isDisabled());
  assert.equal(await noticeHeight(), height);
  assert.equal(await dismiss.evaluate(el => { el.focus(); return document.activeElement === el; }), false);
  const manager = create.getByRole("button", { name: "Manager model", exact: true });
  await manager.click();
  const list = create.getByRole("listbox", { name: "Manager model" });
  const locked = list.locator('[role="option"][aria-disabled="true"]');
  await locked.click({ force: true });
  await list.getByText(/Choose a model on the source Machine/).waitFor();
  await locked.scrollIntoViewIfNeeded();
  await capture("locked", list);
  await manager.click();
  await create.locator("#run-machine-select").selectOption("machine:empty");
  await create.getByText(/No models enabled on/).scrollIntoViewIfNeeded();
  assert.ok(await create.getByRole("button", { name: "Create & Start Chat" }).isDisabled());
  await capture("empty", create.locator(".modal-body"));
  await create.getByRole("button", { name: "Cancel", exact: true }).click();
  await page.locator(".tree-project-row").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Edit project settings...", exact: true }).click();
  const alert = page.locator("dialog .alignment-alert");
  await alert.waitFor();
  await capture("settings", page.locator("dialog .modal-body"));
  await alert.getByRole("button", { name: /Align models/ }).click();
  await alert.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await page.locator(".tree-project-row").click();
  const home = page.getByRole("main", { name: "Project home" });
  await home.locator(".alignment-alert").waitFor();
  await capture("home", home.locator(".alignment-alert"));
  await home.getByRole("button", { name: "Edit roles" }).click();
  await alert.waitFor();
  await capture("team", alert);
  const dialog = page.locator("dialog.home-team-dialog");
  await alert.getByRole("button", { name: /Align models/ }).click();
  await dialog.getByRole("tab", { name: /Global role/ }).click();
  await dialog.getByRole("button", { name: "Default model for RD" }).click();
  const worker = dialog.getByRole("group", { name: "worker-remote-long-machine-name" }).getByRole("option");
  await worker.scrollIntoViewIfNeeded();
  assert.ok(await worker.isEnabled());
  await capture("global", dialog);
  await worker.click();
  await dialog.getByRole("tab", { name: /Models/ }).click();
  await dialog.getByRole("button", { name: "RD model 1" }).click();
  await worker.scrollIntoViewIfNeeded();
  assert.equal(await worker.getAttribute("aria-disabled"), "true");
  await capture("project", dialog);
}

eachWindow(stage, check, setup, undefined, 2)
  .then(() => eachWindow(plainStage, checkPlain, async page => {
    await setup(page);
    await page.addInitScript(() => localStorage.setItem("troupe.roleDefaultModels", JSON.stringify({ "role:rd": "cli-profile:dev" })));
  }))
  .catch(error => { console.error(error); process.exitCode = 1; });
