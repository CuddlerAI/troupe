import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { creationScenario } from "../board-creation";
import { checkUiBaseline, eachWindow } from "./browser";

function stage() {
  const control = creationScenario("development-machine-".repeat(9) + "01");
  const projectId = "project:troupe";
  const path = "/workspace/troupe";
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project",
    value: { id: projectId, directoryKind: "git", hostingAccess: "ready", config: { name: "Troupe",
      primaryMachineId: "machine:m1", repository: path, integrationBranch: "main", repositories: [{ machineId: "machine:m1", path }] } },
  } } });
  for (const name of ["Reviewer", "Designer", "QA", "Documentation", "Release", "Retired"]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role",
      value: { id: "role:" + name.toLowerCase(), config: { name, instructions: "Review the project." } },
    } } });
  }
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team",
    value: { id: "team:release", config: { name: "Release review", roles: ["role:qa", "role:retired"].map(roleId => ({
      roleId, count: 0, cliOrder: ["cli-profile:p1"], overrides: "", skills: [],
    })) } },
  } } });
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "role", id: "role:retired" } } });
  const widgetId = "builtin:ci-health";
  control.handle("projectBoard.get", () => ({ projectId, revision: 0, undoDepth: 0, integrationBranch: "main",
    managers: [], teams: [], approvals: [], customWidgets: [], diagnostics: {},
    widgets: [{ id: widgetId, title: "CI health", modes: ["kpi"] }], layout: [{ widgetId, x: 0, y: 0, w: 1, h: 1, mode: "kpi" }],
    snapshots: { [widgetId]: { status: "ok", kpi: { headline: "Passing", sub: "Latest build" } } },
  }));
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", branch: "main" }));
  control.handle("project.listDirectories", () => {
    const home = "/home/developer";
    const path = home + "/projects/" + "deep-directory/".repeat(8) + "workspace";
    const name = "long-project-name-".repeat(7);
    return {
      home, path, parent: path.slice(0, path.lastIndexOf("/")), truncated: true,
      shortcuts: ["Home", "workspace", "Code", "projects", "Documents"].map(label => ({ label, path: home + "/" + label })),
      entries: [{ name, path: path + "/" + name, kind: "git", branch: "feature/" + name }],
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

async function checkDialog(page: Page, dialog: Locator) {
  const viewport = page.viewportSize()!;
  const box = (await dialog.boundingBox())!;
  assert.ok(await dialog.evaluate(el => el.matches("dialog:modal")), "Open the form in the native modal layer.");
  assert.ok(box.y >= 44 && box.x >= 0 && box.x + box.width <= viewport.width && box.y + box.height <= viewport.height,
    "Keep the complete dialog inside the viewport and below the macOS traffic lights.");
  const scroll = await dialog.locator(".modal-body").evaluate(el => {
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
      const visible = [...dialog.querySelectorAll(".modal-head, .modal-body, .modal-foot, .folder-path-bar, .folder-tools, .folder-shortcuts, .folder-list, [role=option], .modal-foot button")];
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
    if (size === "1280x800") await page.screenshot({ path: join(out, "folder-browser-" + width + ".png"), scale: "css" });
    console.log(size + " folder browser width=" + width + "px aligned, unclipped");
  }
  const edit = browser.getByRole("button", { name: "Edit path", exact: true });
  await edit.click();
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

async function checkRoleSelection(page: Page) {
  await page.getByRole("button", { name: "New team template", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "New team template" });
  await editor.getByLabel("Team template name").fill("Coordination");
  const remove = editor.getByRole("button", { name: "Remove", exact: true });
  const members = await remove.count();
  assert.ok(members > 0);
  for (let i = 0; i < members; i++) await remove.first().click();

  const group = editor.getByRole("group", { name: "Pick roles" });
  const choices = group.getByRole("button");
  await choices.first().press("Tab");
  assert.ok(await choices.nth(1).evaluate(el => el === document.activeElement), "Move focus between adjacent Role choices inside the group.");
  assert.equal(await editor.locator(".field-error").count(), 0, "Keep the valid empty Role selection free of errors while tabbing within Pick roles.");
  assert.ok(await group.evaluate(el => {
    const style = document.createElement("span").style;
    style.color = getComputedStyle(el).getPropertyValue("--red");
    return [el, ...el.querySelectorAll("button")].every(choice => !choice.hasAttribute("aria-invalid")
      && choice.getAttribute("data-invalid") !== "true" && getComputedStyle(choice).borderTopColor !== style.color);
  }), "Keep ordinary Role buttons and their group free of validation attributes and red borders.");
  await editor.getByRole("button", { name: "Save template" }).click();
  await page.getByRole("button", { name: "View team Coordination" }).getByText("Manager only").waitFor();
}

async function checkUnavailableRole(page: Page) {
  await page.getByRole("button", { name: "View team Release review" }).click();
  await page.getByRole("dialog", { name: "Release review" }).getByRole("button", { name: "Edit team" }).click();
  const editor = page.getByRole("dialog", { name: "Edit team template" });
  const row = editor.locator(".member-grid-row").filter({ hasText: "role:retired" });
  const remove = row.getByRole("button", { name: "Remove", exact: true });
  await editor.getByRole("button", { name: "Save template" }).press("Enter");
  assert.ok(await remove.evaluate(el => el === document.activeElement && el.matches(":focus-visible")),
    "Focus the actual Remove action for the deleted Role when submitting the template.");
  assert.equal(await editor.locator('button:not([role])[aria-invalid], [role="button"][aria-invalid], [role="group"][aria-invalid]').count(), 0,
    "Keep aria-invalid off ordinary action buttons and groups, including the invalid Remove action.");
  assert.equal(await remove.getAttribute("data-invalid"), "true");
  const error = row.getByText("Remove this unavailable role before saving.", { exact: true });
  await error.waitFor();
  const errorId = await error.getAttribute("id");
  assert.ok(errorId && (await remove.getAttribute("aria-describedby"))?.split(/\s+/).includes(errorId),
    "Associate the unavailable Role error with its own Remove action.");
  const clearsFocusRing = await remove.evaluate((el, id) => {
    const style = getComputedStyle(el);
    const stroke = parseFloat(style.outlineWidth);
    const outset = stroke + parseFloat(style.outlineOffset);
    const button = el.getBoundingClientRect();
    const text = document.createRange();
    const message = document.getElementById(id)!;
    text.selectNodeContents(message);
    const lines = [...text.getClientRects()];
    return style.outlineStyle !== "none" && stroke > 0 && lines.length > 0
      && el.contains(document.elementFromPoint(button.left + button.width / 2, button.top + button.height / 2))
      && lines.every(line => message.contains(document.elementFromPoint(line.left + line.width / 2, line.top + line.height / 2))
        && (line.right <= button.left - outset || line.left >= button.right + outset
          || line.bottom <= button.top - outset || line.top >= button.bottom + outset));
  }, errorId);
  assert.ok(clearsFocusRing, "Leave a gap between the Remove button's keyboard focus ring and every line of its associated error.");
}

async function evidence(page: Page, size: string, out: string, name: string, ratio: string, geometry?: string) {
  console.log(size + " " + name + " contrast=" + ratio + ":1 focus=visible" + (geometry ? " " + geometry : ""));
  if (size !== "1280x800") return;
  const png = await page.screenshot({ path: join(out, "form-validation-" + name + ".png"), scale: "device" });
  assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [2560, 1600], "Capture the 1280x800 form at DPR 2.");
}

async function check(page: Page, size: string, out: string) {
  await page.locator(".shell.has-traffic-lights").waitFor();
  await page.getByRole("button", { name: "New project", exact: true }).click();
  const create = page.getByRole("dialog", { name: "Create Project & Team" });
  await checkProjectLayout(create);
  await create.getByRole("switch", { name: "Configure a team for this project" }).click();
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
  await page.getByRole("button", { name: /Templates/ }).click();
  await page.getByRole("button", { name: "Local", exact: true }).click();
  await page.getByRole("button", { name: "New team template", exact: true }).click();
  const team = page.getByRole("dialog", { name: "New team template" });
  const templateRatio = await checkField(team, team.locator("#tpl-team-name"), "Save template", "", "Release team", async () => {
    const available = await team.locator('.role-toggle[aria-pressed="false"]').allTextContents();
    for (const name of available) await team.getByRole("button", { name, exact: true }).click();
  });
  await evidence(page, size, out, "template-editor", templateRatio, await checkDialog(page, team));
  await team.getByRole("button", { name: "Cancel" }).click();
  await checkRoleSelection(page);
  await checkUnavailableRole(page);
  console.log(size + " branch Save dy=" + pointer.saveShift + "px, Cancel dy=" + pointer.cancelShift + "px, single-click closed=" + pointer.closed
    + ", Manager-only template saved, deleted Role Remove focus ring clear");
}

eachWindow(stage, check, setup, undefined, 2).catch(error => { console.error(error); process.exitCode = 1; });
