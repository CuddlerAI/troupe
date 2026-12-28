import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { Entity, Session } from "../../src/generated/contract";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkUiBaseline, dragSeparator, eachWindow, measureContrast, usesColorToken } from "./browser";
import { checkRailFooter } from "./desktop-updates";
import { addProfile, showcaseScenario } from "./workspace-showcase";

const machine = "gpu-box-01-prod-01-accelerator-remote-machine";
const model = "gpt-5.4-codex-2026-03-05";
const project = "Troupe desktop navigation and delivery infrastructure";
const waiting = "Check multi-instance release status and recovery paths · Verify release readiness for every target";
const blockedError = "Diagnose worktree prepare failure across remote build machines";
const archiveName = "Verify cross-platform delivery and review the final integration notes";
const archiveDate = (day: number) => new Date(2026, 11, day, 15, 47).toISOString();

function busyWorkspace() {
  const scenario = sessionScenario();
  scenario.start();
  const control = showcaseScenario(scenario, { machine, model });
  control.emit({ kind: "unrecognizedTerminalsChanged", terminals: [{
    terminal: { machineId: "machine:primary", hcTerminalId: "primary/t99" }, label: "troupe-pane=orphan", createdMs: 123,
  }] });
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const base = scenario.update({ currentProfileId: "cli-profile:dev" });
  const worktree = scenario.updateWorktree({});
  const { team } = worktree.frozenTeam;
  const draft: Session = { ...base, teamId: "team:other", phase: "draft", managerTerminal: null, worktreeId: null, managerState: { kind: "closed" },
    conversationState: { kind: "stopped" } };
  publish({ resource: "project", value: { id: scenario.projectId, hostingAccess: "loginRequired",
    config: { name: project, integrationBranch: "integration/desktop-navigation", primaryMachineId: "machine:primary", repositories: [] } } });

  for (let index = 1; index < 20; index++) {
    const id = "session:rail-" + index;
    const name = index === 1 ? waiting : index === 7 ? blockedError : "Review cross-platform release notes and integration status · Release history " + index;
    if (index % 3 === 0) {
      publish({ resource: "session", value: { ...draft, id, name } });
      continue;
    }
    const worktreeId = "wt:rail-" + index;
    const delivered = index % 3 === 2;
    const count = index === 1 || index === 4 ? 5 : 1;
    publish({ resource: "session", value: { ...base, id, name, worktreeId, phase: delivered ? "delivered" : "executing",
      managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/manager-" + index } } });
    const roles = [{ ...team.config.roles[0], count }];
    if (index === 1) {
      roles.push(team.config.roles[1]);
      publish({ resource: "pane", value: { ...pane("pane:shell", "shell", "primary/shell"), sessionId: id, worktreeId } });
    }
    publish({ resource: "worktree", value: { ...worktree, id: worktreeId, sessionId: id,
      frozenTeam: { ...worktree.frozenTeam, team: { ...team, config: { ...team.config, roles } } },
      activity: { kind: delivered ? "done" : "working" },
      deliveryBranches: [{ branch: "rd/release-" + index, state: delivered ? "merged" : "open",
        prUrl: "https://github.com/example/desktop/pull/" + (12344 + index) }] } });
    for (let i = 1; i <= count; i++) {
      const agent = "rd-" + index + "-" + i;
      const activity = index === 1 && i === 5
        ? { kind: "blocked" as const, reason: "question" as const, message: "Ship this build?", actions: ["openTerminal" as const] }
        : index === 7
          ? { kind: "blocked" as const, reason: "error" as const, message: "Prepare exited 1", actions: ["openTerminal" as const] }
          : { kind: delivered ? "done" as const : "working" as const };
      publish({ resource: "pane", value: { ...pane("pane:" + agent, agent, "primary/" + agent), sessionId: id, worktreeId,
        role: { roleId: "role:rd", agent }, state: { kind: "known", activity } } });
    }
  }
  function archive(id: string, name: string, archivedAt?: string, managerId = draft.managerId) {
    publish({ resource: "session", value: { ...draft, id, name, managerId, phase: "archived" } });
    publish({ resource: "archive", value: { sessionId: id, archivedAt, outcome: "merged",
      pending: [], leftovers: [], files: [], prs: [], screens: [], summary: [] } });
  }
  archive("session:legacy-build", "Old build");
  archive("session:previous", "Ship update", archiveDate(16));
  archive("session:today", archiveName, archiveDate(17));
  archive("session:older", "Release", new Date(2025, 11, 15).toISOString());
  publish({ resource: "project", value: { id: "project:empty", hostingAccess: "ready",
    config: { name: "Empty", primaryMachineId: "machine:primary", repositories: [] } } });
  for (const key of ["docs", "build", "legacy"]) {
    const projectId = "project:" + key;
    const managerId = "manager:" + key;
    const closed = key === "legacy";
    publish({ resource: "project", value: { id: projectId, closed, hostingAccess: "ready",
      config: { name: key + " · Cross-team deployment and release archive", primaryMachineId: "machine:primary", repositories: [] } } });
    publish({ resource: "manager", value: { id: managerId, projectId,
      config: { name: "Editor", scope: "", cliOrder: ["cli-profile:dev"], handbook: "", defaultTeamId: "" } } });
    publish({ resource: "session", value: { ...draft, id: "session:" + key, name: key + " release", managerId, teamId: "",
      phase: closed ? "archived" : "draft" } });
  }
  archive("session:guide", "Guide", archiveDate(14), "manager:docs");
  archive("session:old-guide", "Guide update", archiveDate(16), "manager:legacy");
  return control;
}

async function checkRail(rail: Locator, width: number) {
  const bounds = (await rail.boundingBox())!;
  const tileSize = width === 200 ? 30 : 32;
  assert.equal(bounds.width, width === 200 ? 36 : 42, "Use the compact Project rail only at narrow sidebar widths");
  const active = rail.locator(".project-tile[aria-current]");
  assert.ok(await usesColorToken(active, "backgroundColor", "--card-elevated"), "Highlight the focused Project on the rail");
  assert.deepEqual(await active.evaluate(el => {
    const bar = getComputedStyle(el, "::before");
    return [bar.left, bar.width];
  }), width === 200 ? ["-3px", "2px"] : ["-4px", "3px"], "Keep the active bar within the Project rail");
  const scroll = rail.locator(".rail-scroll");
  const projects = scroll.locator(".rail-projects .project-tile");
  assert.equal(await projects.count(), 4, "Keep all open Projects in the scrollable rail, including one without a Manager");
  const rings = scroll.locator(".rail-progress");
  assert.equal(await rings.count(), 4, "Show a progress ring for each open Project");
  assert.ok(await rings.evaluateAll(nodes => nodes.every(node => {
    const tile = node.closest("button")!.getBoundingClientRect();
    const ring = node.getBoundingClientRect();
    return ring.left === tile.left + 1 && ring.top === tile.top + 1 && ring.right === tile.right - 1 && ring.bottom === tile.bottom - 1;
  })), "Inset every progress ring by 1px on all four sides of its Project button");
  const separator = await rail.locator(".rail-sep").boundingBox();
  assert.ok(separator && separator.width === 20 && separator.height === 1
    && Math.abs(separator.x + separator.width / 2 - bounds.x - bounds.width / 2) <= 0.5,
    "Center a 20×1px separator inside the Project rail");
  await checkRailFooter(rail.page(), width);
  assert.ok(await rail.locator("button").evaluateAll((nodes, size) => nodes.every(node => {
    const box = node.getBoundingClientRect();
    return box.width === size && box.height === size;
  }), tileSize), "Keep all Project rail buttons at " + tileSize + "px square");
  const last = (await projects.last().boundingBox())!;
  const add = (await scroll.getByRole("button", { name: "New project" }).boundingBox())!;
  const footer = (await rail.locator(".sidebar-app-foot").boundingBox())!;
  const gap = add.y - (last.y + last.height);
  assert.ok(gap === 6 && add.y + add.height <= footer.y,
    "Place New project immediately after the final Project, above the fixed footer icons");
  assert.equal(bounds.y + bounds.height - footer.y - footer.height, 6, "Keep the icon stack 6px above the bottom of the rail");
}

async function checkFilterContrast(toolbar: Locator) {
  const minimum = await toolbar.evaluate(row => {
    const input = row.querySelector("input")!;
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    function paint(color: string) {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, channel => {
        const c = channel / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    return Math.min(...[...row.querySelectorAll("input, button")].map(node => {
      const group = node.closest(".task-grouping");
      paint(getComputedStyle(row.closest(".sidebar")!).backgroundColor);
      if (group || node.closest(".tree-filter-field")) paint(getComputedStyle(group ?? input).backgroundColor);
      const bg = paint(getComputedStyle(node).backgroundColor);
      const fg = paint(node === input ? getComputedStyle(input, input.value ? null : "::placeholder").color
        : getComputedStyle(node.querySelector("svg")!).stroke);
      return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
    }));
  });
  assert.ok(minimum >= 4.5, `Keep filter text and icons at 4.5:1 or higher (measured ${minimum}:1)`);
}

async function checkFilter(sidebar: Locator, size: string, width: number, mode: "project" | "no-manager" | "all") {
  const page = sidebar.page();
  const toolbar = sidebar.locator(".tree-filter");
  const input = toolbar.getByRole("searchbox", { name: "Filter projects and tasks" });
  const search = toolbar.locator(".tree-filter-field .tree-search-trigger");
  const create = toolbar.getByRole("button", { name: "New task in " + project });
  const compact = width < 260;
  assert.equal(await sidebar.locator('.project-focus-header [aria-label^="New task in "]').count(), 0, "Move New task out of the header");
  assert.equal(await toolbar.locator(":scope > button").count(), mode === "project" ? 1 : 0);
  assert.equal(await toolbar.locator(".task-grouping").count(), mode === "all" ? 0 : 1);
  assert.equal(await search.count(), 1, "Embed Search workspace inside the filter field");
  const row = (await toolbar.boundingBox())!;
  const box = (await input.boundingBox())!;
  const lens = (await search.boundingBox())!;
  const gap = compact ? 2 : 4;
  const start = mode === "project" ? (compact ? 25 : 27) + gap : 0;
  const end = mode === "all" ? 0 : (await toolbar.locator(".task-grouping").boundingBox())!.width + gap;
  assert.deepEqual([row.height, box.y, box.height, box.x, box.width], [27, row.y, 27, row.x + start, row.width - start - end],
    "Fill the toolbar between visible controls without empty columns or extra gaps in " + mode);
  assert.ok(box.width >= 83, "Keep the input usable at 200px");
  assert.deepEqual(lens, { x: box.x + 2, y: box.y + 2, width: compact ? 21 : 24, height: 23 });
  const padding = () => input.evaluate(el => [getComputedStyle(el).paddingLeft, getComputedStyle(el).paddingRight]);
  assert.deepEqual(await padding(), [compact ? "23px" : "26px", width < 210 ? "3px" : "6px"]);
  assert.ok(await input.evaluate((el: HTMLInputElement) => {
    const style = getComputedStyle(el);
    const placeholder = getComputedStyle(el, "::placeholder");
    const ctx = document.createElement("canvas").getContext("2d")!;
    ctx.font = placeholder.font;
    ctx.letterSpacing = placeholder.letterSpacing;
    const available = el.getBoundingClientRect().width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)
      - parseFloat(style.borderLeftWidth) - parseFloat(style.borderRightWidth);
    return ctx.measureText(el.placeholder).width <= available;
  }), "Fit the entire placeholder beside the search icon in " + mode);
  await checkFilterContrast(toolbar);
  if (mode === "project") {
    assert.deepEqual(await create.boundingBox(), { ...row, width: compact ? 25 : 27 }, "Align New task to the left edge");
    assert.ok(await usesColorToken(create, "backgroundColor", "--card-elevated") && await usesColorToken(create, "color", "--foreground")
      && await usesColorToken(create, "borderTopColor", "--border-strong"));
    await page.emulateMedia({ reducedMotion: "reduce" });
    await create.hover();
    assert.equal(await create.evaluate(el => getComputedStyle(el).transitionDuration), "0s");
    assert.ok(await usesColorToken(create, "backgroundColor", "--primary") && await usesColorToken(create, "color", "--primary-foreground")
      && await usesColorToken(create, "borderTopColor", "--primary"));
    await checkFilterContrast(toolbar);
    await checkUiBaseline(page, size + " " + width + " New task hover");
    await page.mouse.move(0, 0);
    await page.emulateMedia({ reducedMotion: "no-preference" });
  }
  await input.click();
  await input.fill("release");
  const clear = toolbar.getByRole("button", { name: "Clear search text" });
  const cross = (await clear.boundingBox())!;
  assert.ok(cross.x >= box.x + box.width - 25 && cross.x + cross.width <= box.x + box.width
    && Math.abs(cross.y + cross.height / 2 - (box.y + box.height / 2)) <= 0.5, "Center Clear inside the right padding");
  assert.deepEqual(await padding(), [compact ? "23px" : "26px", "25px"]);
  await checkFilterContrast(toolbar);
  await search.click();
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.waitFor();
  await page.keyboard.press("Escape");
  await palette.waitFor({ state: "detached" });
  assert.equal(await input.inputValue(), "release");
  await clear.click();
  assert.equal(await input.inputValue(), "");
  assert.ok(await input.evaluate(el => el === document.activeElement), "Return focus to the field after clearing");
}

async function checkRows(sidebar: Locator, state: string) {
  const problems = await sidebar.evaluate(root => {
    const compact = root.clientWidth < 260;
    const indent = compact ? 4 : 8;
    const caretWidth = compact ? 16 : 20;
    const issues: string[] = [];
    const containers = [
      ".project-rail", ".rail-scroll", ".rail-projects", ".sidebar-app-foot", ".project-focus-pane", ".project-focus-header", ".tree-hosting-row",
      ".sidebar-progress-card", ".progress-filters button", ".tree-filter", ".tree-filter-field", ".session-sidebar", ".task-lane-header",
      ".tree-action-row", ".tree-task-row", ".task-indicators", ".task-pr", ".task-reason-chip", ".mini-role-dots", ".tree-team-block", ".role-strip-main",
      ".instance-pill", ".role-summary-pill", ".overview-blocked", ".overview-project-heading", ".overview-counts", ".sidebar-task", ".bench-toggle", ".bench-bar",
      ".bench-panel", ".bench-list", ".session-sidebar details > summary", ".archive-bucket-head", ".archive-bucket-rows", ".archived-time",
    ];
    for (const node of root.querySelectorAll(containers.join(","))) {
      if (node.scrollWidth > node.clientWidth + 1) issues.push(node.className + " needs " + node.scrollWidth + "px in " + node.clientWidth + "px");
      if (node.matches("summary") && getComputedStyle(node).listStyleType !== "none") {
        issues.push("Hide the native disclosure marker for " + node.textContent);
      }
    }
    for (const row of root.querySelectorAll(".tree-filter, .tree-action-row, .tree-task-row, .task-indicators, .mini-role-dots, .tree-hosting-row, .inline-pills")) {
      const outer = row.getBoundingClientRect();
      if (!outer.width) continue;
      let end = outer.left;
      for (const item of row.children) {
        const box = item.getBoundingClientRect();
        if (item.matches(".task-indicators:empty") || (item.matches(".archived-project-tag, .task-reason-chip, .task-indicators, .inline-pills, .role-grid-button, .role-summary-pill")
          && getComputedStyle(item).display === "none")) continue;
        if (!box.width || box.left < end - 1 || box.right > outer.right + 1 || box.top < outer.top - 1 || box.bottom > outer.bottom + 1
          || Math.abs(box.top + box.height / 2 - outer.top - outer.height / 2) > 1) {
          issues.push(row.className + " / " + item.getAttribute("class") + " clipped, overlapping or off center");
        }
        end = box.right;
      }
    }
    for (const row of root.querySelectorAll(".tree-task-header, .tree-task-row, .sidebar-task:not(.expanded)")) {
      if (row.getBoundingClientRect().height !== 28) issues.push(row.className + " must be 28px high");
    }
    const list = root.querySelector(".session-sidebar")!;
    for (const task of list.querySelectorAll(".sidebar-task")) {
      const lane = task.closest(".task-lane")?.querySelector(".task-lane-header");
      const header = task.querySelector(".tree-task-header")!.getBoundingClientRect();
      const team = task.querySelector(".tree-team-block");
      const caret = task.querySelector(".tree-caret-btn, .tree-caret-spacer")!.getBoundingClientRect();
      const icon = task.querySelector(".task-status svg")!.getBoundingClientRect();
      if (caret.width !== caretWidth || icon.left !== caret.right + (compact ? 1 : 4)) {
        issues.push("Keep the task caret and spacer equally wide and inset the task icon consistently");
      }
      const expected = lane || team ? indent : 0;
      if (header.left - (lane ?? list).getBoundingClientRect().left !== expected) {
        issues.push((lane ? "Grouped" : "Flat") + " task header must start " + expected + "px inside its parent");
      }
      const rail = getComputedStyle(task, "::before");
      if (!team) {
        if (rail.content !== "none") issues.push("Only draw the status rail for expanded tasks");
        continue;
      }
      const box = task.getBoundingClientRect();
      const style = getComputedStyle(task);
      const drawer = getComputedStyle(team);
      if (style.backgroundColor !== "rgba(0, 0, 0, 0)" || style.boxShadow !== "none" || style.borderWidth !== "0px"
        || style.borderRadius !== "0px" || style.marginBlock !== "4px 8px" || header.top !== box.top
        || box.right !== header.right || box.bottom !== team.getBoundingClientRect().bottom) {
        issues.push("Keep expanded tasks transparent and unframed with 4px above, 8px below and only a left inset");
      }
      if (team.getBoundingClientRect().top - header.bottom !== 2 || drawer.paddingTop !== "0px" || drawer.paddingLeft !== "0px"
        || drawer.borderTopWidth !== "0px" || drawer.borderLeftWidth !== "0px" || drawer.gap !== "1px"
        || parseFloat(drawer.marginLeft) !== caretWidth) {
        issues.push("Indent Team rows without top or left borders, leaving 2px after the header and 1px between rows");
      }
      for (const marker of team.querySelectorAll(".tree-rail-slot > *")) {
        const offset = marker.getBoundingClientRect().left - icon.left;
        if (offset !== 0) issues.push(marker.getAttribute("class") + " is " + offset + "px away from the task icon's left edge");
      }
      for (const row of team.querySelectorAll(".role-strip-row:has(.inline-pills)")) {
        const pills = row.querySelector(".inline-pills")!;
        const grid = row.querySelector(".role-grid-button")!;
        const summary = row.querySelector(".role-summary-pill")!;
        if (pills.checkVisibility() === compact || grid.checkVisibility() === compact || summary.checkVisibility() !== compact) {
          issues.push("Switch between the summary and the separate instance pills and grid at 260px");
        }
        const label = row.querySelector(".tree-role-name")!;
        const name = label.getBoundingClientRect();
        const text = document.createElement("canvas").getContext("2d")!;
        text.font = getComputedStyle(label).font;
        const gap = (compact ? summary : pills).getBoundingClientRect().left - name.right;
        if (name.width < text.measureText("RD…").width || gap < (compact ? 2 : 3)) {
          issues.push("Keep RD readable before the ellipsis and separate from the pills. Role width " + name.width + "px, gap " + gap + "px");
        }
      }
      if (style.position !== "relative" || rail.position !== "absolute" || rail.content === "none" || rail.width !== "2px"
        || rail.top !== "4px" || rail.bottom !== "4px" || rail.borderRadius !== "999px" || rail.left !== (indent === 4 ? "0px" : "1px")
        || box.left + parseFloat(rail.left) + parseFloat(rail.width) >= caret.left) {
        issues.push("Inset the 2px status rail vertically by 4px and leave space before the task chevron");
      }
      if (rail.backgroundColor !== getComputedStyle(task.querySelector(".task-status")!).color) {
        issues.push("Match the rail to the " + task.getAttribute("data-status") + " status icon");
      }
      for (const node of team.querySelectorAll(".bench-bar, .bench-panel")) {
        const bench = getComputedStyle(node);
        if (bench.borderWidth !== "0px" || bench.boxShadow !== "none" || bench.backgroundColor !== "rgba(0, 0, 0, 0)") {
          issues.push("Keep On call open without a nested frame or divider");
        }
      }
    }
    for (const pill of root.querySelectorAll(".task-pr, .mini-role-dots, .mini-role-dots > span, .task-reason-chip")) {
      if (getComputedStyle(pill).display === "none") continue;
      const range = document.createRange();
      range.selectNodeContents(pill);
      if (!pill.checkVisibility({ opacityProperty: true, visibilityProperty: true })
        || pill.scrollHeight > pill.clientHeight + 1
        || (pill.matches(".task-pr, .task-reason-chip") && range.getClientRects().length !== 1)) {
        issues.push(pill.className + " is hidden or wraps vertically");
      }
    }
    for (const team of root.querySelectorAll(".tree-team-block")) {
      const manager = team.querySelector(".tree-node-left > span:last-child")!.getBoundingClientRect();
      for (const role of team.querySelectorAll(".tree-role-name, .tree-inst-label, .bench-label")) {
        const label = role.getBoundingClientRect();
        if (!label.width) issues.push("Reserve space for Role and On call labels");
        if (!role.closest(".bench-panel") && Math.abs(manager.left - label.left) > 1) {
          issues.push("Align active Role names and On call with Manager");
        }
      }
    }
    return [...new Set(issues)];
  });
  assert.deepEqual(problems, [], state + ": keep sidebar controls aligned and badges fully visible on one line");
}

async function check(page: Page, size: string, out: string) {
  const sidebar = page.getByRole("complementary", { name: "App sidebar" });
  const list = sidebar.getByRole("navigation", { name: "Projects and Tasks" });
  const rail = sidebar.locator(".project-rail");
  const header = sidebar.locator(".project-focus-header");
  const card = sidebar.locator(".sidebar-progress-card");
  const width = size === "800x600" ? 200 : 308;
  const capture = async (state: string) => {
    await checkRows(sidebar, size + " " + state);
    await checkUiBaseline(page, size + " sidebar " + state);
    await page.screenshot({ path: join(out, "sidebar-rail-" + state + "-" + size + ".png"), animations: "disabled" });
  };
  const captureThemes = async (state: string, verify: () => Promise<void>) => {
    for (const theme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.locator(`html[data-theme="${theme}"]`).waitFor();
      await verify();
      await capture(`${state}-${theme}`);
    }
    await page.emulateMedia({ colorScheme: null, reducedMotion: "no-preference" });
  };
  const empty = rail.getByRole("button", { name: "Focus project: Empty" });
  const docs = rail.getByRole("button", { name: "Focus project: docs · Cross-team deployment and release archive" });
  const checkWait = async (count: number) => {
    const icon = list.locator(".task-status.progress-idle svg").first();
    const heading = list.locator(".task-lane-header").first();
    const number = card.getByRole("button", { name: "Wait " + count, exact: true }).locator("strong");
    assert.deepEqual(await heading.locator("span").allTextContents(), ["Waiting", String(count)]);
    assert.ok(await usesColorToken(icon, "color", "--amber"), "Use amber for the dashed circle");
    assert.ok(await icon.evaluate(el => getComputedStyle(el).stroke === getComputedStyle(el).color));
    assert.ok(await usesColorToken(heading, "color", "--amber"), "Use amber for the Waiting heading");
    assert.ok(await usesColorToken(number, "color", "--amber"), "Use amber for the Wait count");
    assert.ok(await usesColorToken(card.locator(".sidebar-progress-bar .progress-wait"), "backgroundColor", "--amber"));
    const { ratio } = await measureContrast(icon);
    console.log(size + " " + await page.locator("html").getAttribute("data-theme") + " Wait " + count + " dashed circle contrast: " + ratio);
    assert.ok(ratio >= 4.5, "Keep the dashed circle legible over the task row");
  };
  await rail.getByRole("button", { name: "Focus project: " + project }).click();
  if (width === 200) await page.getByRole("separator", { name: "Resize sidebar" }).press("Home");
  assert.equal((await sidebar.boundingBox())!.width, width);
  await checkRail(rail, width);
  assert.equal(await header.locator(".project-meta span").last().getAttribute("title"), machine);
  assert.equal(await page.locator(".topbar .model-id").textContent(), model);
  await header.getByRole("button", { name: "Check hosting access for " + project }).click({ trial: true });
  assert.equal(await card.locator(".sidebar-progress-heading strong").textContent(), "6/20 done · 30%");
  assert.equal(await list.locator(".sidebar-task").count(), 20);
  assert.deepEqual(await list.locator(".task-lane-header span:first-of-type").allTextContents(), ["Waiting", "Running", "Done"]);
  await page.mouse.move(0, 0);
  const chevrons = list.locator(".task-lane-header .tree-caret-btn .troupe-icon");
  assert.equal(await chevrons.count(), 3, "Give each task lane a disclosure arrow");
  assert.ok(await chevrons.evaluateAll(nodes => nodes.every(icon =>
    getComputedStyle(icon).stroke === getComputedStyle(icon.closest(".task-lane-header")!).color)),
    "Inherit each lane's status color on its arrow when not hovered");
  const waitFilter = card.getByRole("button", { name: "Wait 8", exact: true });
  assert.equal(await rail.locator("[aria-current] .rail-blocked").textContent(), "2");
  assert.equal(await sidebar.locator(".pending-pill").textContent(), "2 waiting");
  await empty.hover();
  assert.ok(await usesColorToken(empty, "color", "--foreground"));
  await checkUiBaseline(page, size + " empty Project hover");
  await page.mouse.move(0, 0);
  assert.equal(await list.locator(".task-indicators span", { hasText: /^Draft$/ }).count(), 0, "Remove trailing Draft labels");
  assert.equal(await list.locator(".archived-sessions summary").textContent(), "Archived (4)");
  const multi = list.locator(".sidebar-task").filter({ hasText: waiting });
  const errorTask = list.locator(".sidebar-task").filter({ hasText: blockedError });
  const workingMulti = list.locator(".sidebar-task").filter({ hasText: "Release history 4" });
  assert.equal(await multi.locator(".task-pr.open").textContent(), "#12345");
  assert.equal(await list.locator(".task-pr.merged").filter({ hasText: "#12346" }).count(), 1);
  assert.equal(await multi.locator(".task-reason-chip").textContent(), "Question");
  assert.equal(await multi.locator(".task-reason-chip").isVisible(), width >= 260, "Hide task reason chips below 260px");
  assert.equal(await multi.locator(".mini-role-dots").count(), 0, "Replace mini-role-dots with reason chip on blocked rows");
  assert.equal(await errorTask.locator(".task-reason-chip.is-error").textContent(), "Error");
  assert.equal(await errorTask.locator(".task-reason-chip.is-error").isVisible(), width >= 260);
  assert.equal(await workingMulti.locator(".mini-role-dots .dot").count(), 4);
  assert.equal(await workingMulti.locator(".mini-role-dots").textContent(), "+1");
  assert.deepEqual(await list.locator(".task-lane").first().locator(".sidebar-task").evaluateAll(nodes =>
    nodes.slice(0, 3).map(node => node.getAttribute("data-status"))), ["blocked", "blocked", "idle"],
    "Pin blocked tasks ahead of idle tasks inside Waiting");
  assert.equal(await list.locator(".tree-team-block").count(), 0);
  await captureThemes("grouped", async () => {
    await checkWait(8);
    assert.ok(await usesColorToken(empty, "color", "--dim-foreground"));
    assert.equal(await empty.locator("circle").count(), 1);
    assert.ok(await usesColorToken(docs, "color", "--foreground"));
    const arc = docs.locator("circle.progress-wait");
    assert.ok(await usesColorToken(arc, "color", "--amber"));
    assert.ok(await arc.evaluate(el => getComputedStyle(el).stroke === getComputedStyle(el).color));
    assert.equal(await docs.locator(".rail-blocked").count(), 0);
  });
  await errorTask.locator(".tree-task-row").hover();
  await checkUiBaseline(page, size + " blocked error hover");
  await page.mouse.move(0, 0);
  await checkFilter(sidebar, size, width, "project");

  await waitFilter.click();
  assert.equal(await list.locator(".sidebar-task").count(), 8, "Wait filter includes both blocked and idle tasks");
  const laneToggle = list.getByRole("button", { name: "Toggle Waiting tasks" });
  assert.ok(await laneToggle.isDisabled(), "Disable lane toggles while filtering");
  await laneToggle.hover();
  assert.ok(await laneToggle.evaluate(button => {
    const icon = button.querySelector(".troupe-icon")!;
    const lane = button.closest(".task-lane-header")!;
    return button.matches(":hover") && getComputedStyle(button).backgroundColor === "rgba(0, 0, 0, 0)"
      && getComputedStyle(icon).color === getComputedStyle(lane).color;
  }), "Do not highlight disabled lane chevrons on hover while filtering");
  await capture("filtered-hover");
  await waitFilter.click();

  const pinned = async () => Promise.all([header.boundingBox(), card.boundingBox()]);
  const before = await pinned();
  const atBottom = await list.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    return el.scrollTop > 0 && Math.abs(el.scrollHeight - el.scrollTop - el.clientHeight) <= 1;
  });
  assert.ok(atBottom, "Scroll the task list to its bottom independently of the Project header");
  assert.deepEqual(await pinned(), before, "Keep the Project header and progress card fixed when scrolling tasks");
  const [top, summary] = before;
  const viewport = (await list.boundingBox())!;
  assert.ok(top && summary && top.y >= 0 && top.y + top.height <= summary.y && summary.y + summary.height <= viewport.y,
    "Keep the Project header and progress summary above the scrollable list");
  for (const fixed of [header, card]) {
    assert.ok(await fixed.evaluate(el => {
      const { left, top, width, height } = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(left + width / 2, top + height / 2));
    }), "Do not let scrolled tasks cover pinned content");
  }
  await list.locator(".archived-sessions summary").click({ trial: true });
  await capture("bottom");

  await multi.locator(".tree-caret-btn").click();
  const team = multi.locator(".tree-team-block");
  await team.scrollIntoViewIfNeeded();
  await checkRows(sidebar, size + " expanded");
  assert.ok(await usesColorToken(multi.locator(".tree-task-row"), "color", "--foreground"), "Brighten the expanded task title");
  assert.equal(await team.locator(".instance-pill").count(), 5);
  assert.equal(await team.locator(".instance-pill").last().textContent(), "+1");
  await page.emulateMedia({ reducedMotion: "reduce" });
  const opacity = () => multi.evaluate(el => getComputedStyle(el, "::before").opacity);
  await page.mouse.move(0, 0);
  assert.equal(await opacity(), "0.95", "Brighten the rail while the chevron has focus");
  await sidebar.getByRole("button", { name: "Grouped", exact: true }).focus();
  assert.equal(await opacity(), "0.62", "Dim an inactive rail");
  await team.locator(".role-grid-button:visible, .role-summary-pill:visible").hover();
  assert.equal(await opacity(), "0.95", "Brighten the rail on Team hover");
  assert.equal(await multi.evaluate(el => getComputedStyle(el, "::before").transitionDuration), "0s");
  await capture("team");
  const widths = size === "800x600" ? [200] : size === "1280x800" ? [259, 260, 277, 284, 285, 308] : [420, 308];
  for (const target of widths) {
    const delta = target - (await sidebar.boundingBox())!.width;
    if (delta) await dragSeparator(page, "Resize sidebar", delta);
    assert.equal((await sidebar.boundingBox())!.width, target);
    const compact = target < 260;
    const summary = team.locator(".role-summary-pill");
    assert.deepEqual(await team.locator(".instance-pill:visible").allTextContents(), compact ? [] : ["1", "2", "3", "4", "+1"]);
    assert.equal(await team.locator(".role-grid-button").isVisible(), !compact);
    assert.equal(await summary.isVisible(), compact);
    await multi.scrollIntoViewIfNeeded();
    await (compact ? summary : team.locator(".role-grid-button")).hover();
    assert.equal(await team.locator(".role-strip-row > :is(.tree-more, .role-add):visible").count(), 2);
    for (const theme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.locator(`html[data-theme="${theme}"]`).waitFor();
      if (compact) {
        assert.equal(await summary.textContent(), "5");
        assert.equal(await summary.getAttribute("data-activity"), "blocked");
        assert.ok(await usesColorToken(summary, "backgroundColor", "--amber-soft"));
        const warning = summary.locator("svg");
        assert.ok(await warning.evaluate(el => getComputedStyle(el).stroke === getComputedStyle(el).color
          && el.getBoundingClientRect().width === 12), "Pair the count with a visible warning icon");
        const text = await measureContrast(summary);
        const icon = await measureContrast(warning);
        console.log(`${target}px ${theme} summary contrast: text=${text.ratio}, icon=${icon.ratio}`);
        assert.ok(Math.min(text.ratio, icon.ratio) >= 4.5, "Keep the count and warning legible over the hovered row");
      }
      await capture(`team-${theme}-${target}`);
    }
  }
  await page.emulateMedia({ colorScheme: null });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await multi.locator(".tree-caret-btn").click();
  const single = list.getByRole("button", { name: "Toggle Workspace navigation team" });
  await single.click();
  await list.locator(".tree-team-block .role-strip-status").scrollIntoViewIfNeeded();
  const reviewer = list.locator(".role-strip-main", { hasText: "Reviewer" });
  assert.equal(await reviewer.locator(".role-strip-status").innerText(), width < 260 ? "Run" : "Working");
  assert.ok(await reviewer.locator(".tree-role-name, .role-strip-status").evaluateAll(nodes =>
    nodes.every(node => node.scrollWidth <= node.clientWidth)), "Fit the single Reviewer name and status beside both actions");
  await capture("single");
  await list.getByRole("button", { name: /^On call/ }).click();
  await list.locator(".bench-bar").scrollIntoViewIfNeeded();
  await capture("on-call");
  await single.click();
  await sidebar.getByRole("button", { name: "Flat", exact: true }).click();
  assert.equal(await list.locator(".task-lane").count(), 0);
  assert.equal(await list.locator(".sidebar-task").count(), 20);
  await list.evaluate(el => { el.scrollTop = 0; });
  await capture("flat");
  await multi.locator(".tree-caret-btn").click();
  await multi.scrollIntoViewIfNeeded();
  await capture("flat-expanded");

  await header.getByRole("button", { name: "Project actions: " + project }).click();
  await page.getByRole("menuitem", { name: "Expand all tasks" }).click();
  await page.mouse.move(0, 0);
  await list.evaluate(el => { el.scrollTop = 0; });
  assert.equal(await list.locator(".sidebar-task.expanded").count(), 20);
  for (const [status, token] of Object.entries({ blocked: "--amber", working: "--blue", done: "--green", idle: "--amber" })) {
    const task = list.locator(`.sidebar-task.expanded[data-status="${status}"]`).first();
    assert.ok(await task.count(), "Expand a " + status + " task");
    assert.ok(await usesColorToken(task.locator(".task-status"), "color", token), "Use " + token + " for " + status);
  }
  await capture("flat-all-expanded");
  await sidebar.getByRole("button", { name: "Grouped", exact: true }).click();
  await list.evaluate(el => { el.scrollTop = 0; });
  assert.equal(await list.locator(".task-lane > .sidebar-task.expanded").count(), 20);
  await capture("grouped-all-expanded");
  assert.equal(await list.locator(".sidebar-task:has(.tree-task-row.active)").evaluate(el => getComputedStyle(el, "::before").opacity),
    "0.95", "Keep the selected task's rail bright after hover and focus leave");

  await rail.getByRole("button", { name: "All projects overview" }).click();
  assert.equal(await sidebar.locator(".overview-heading").textContent(), "All Projects");
  assert.equal(await card.locator(".sidebar-progress-heading strong").textContent(), "6/22 done · 27%");
  assert.equal(await card.getByRole("button", { name: "Wait 10", exact: true }).getAttribute("title"), "Wait: 10");
  assert.deepEqual(await list.locator("h3").allTextContents(), ["Needs input", "Projects"]);
  assert.deepEqual(await list.locator(".overview-blocked .tree-task-name").allTextContents(), [waiting, blockedError]);
  assert.equal(await list.locator(".overview-project .sidebar-progress-bar").count(), 4);
  const docsCard = list.locator(".overview-project", { hasText: "docs ·" });
  assert.equal(await list.locator(".closed-projects summary").textContent(), "Closed Projects (1)");
  await list.locator(".overview-blocked .tree-task-row").first().hover();
  await captureThemes("all", async () => {
    assert.ok(await usesColorToken(list.getByText("8 wait", { exact: true }), "color", "--amber"));
    assert.ok(await usesColorToken(docsCard.getByText("1 wait", { exact: true }), "color", "--amber"));
    assert.ok(await usesColorToken(docsCard.locator(".sidebar-progress-bar > span"), "backgroundColor", "--amber"));
    for (const label of ["0 run", "0 done"]) {
      assert.ok(await usesColorToken(docsCard.getByText(label, { exact: true }), "color", "--dim-foreground"));
    }
  });
  const warning = list.locator(".tree-unrecognized > summary");
  const warningColor = await warning.evaluate(el => getComputedStyle(el).color);
  await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await warning.hover();
  assert.equal(await warning.evaluate(el => getComputedStyle(el).color), warningColor, "Keep the terminal warning color on hover");
  await capture("summaries");
  await checkFilter(sidebar, size, width, "all");
  const archive = list.locator(".archived-sessions");
  await archive.locator("summary").click();
  assert.deepEqual(await archive.locator(".archive-bucket-head").allTextContents(), ["Today1", "Yesterday1", "Last 7 days1", "Older2"]);
  assert.deepEqual(await archive.locator("time").allTextContents(), ["15:47", "15:47", "Dec 14", "2025-12", "No date"]);
  assert.equal(await archive.locator(".archived-project-tag:visible").count(), width === 200 ? 0 : 5);
  assert.ok(await archive.locator(".archive-bucket-rows").evaluateAll(rows => rows.every(row =>
    getComputedStyle(row).borderLeftWidth === "1px" && getComputedStyle(row).borderLeftStyle === "solid")));
  const first = archive.locator(".tree-task-row").first();
  assert.equal(await first.getAttribute("title"), archiveName + " · Dec 17, 2026, 15:47");
  await archive.evaluate(el => el.scrollIntoView({ block: "center" }));
  await first.hover();
  assert.ok(await archive.locator("time").evaluateAll(times => {
    const right = times[0].getBoundingClientRect().right;
    return times.every(time => {
      const name = time.parentElement!.querySelector(".tree-task-name")!;
      return Math.abs(time.getBoundingClientRect().right - right) < 1 && getComputedStyle(time).whiteSpace === "nowrap"
        && time.scrollWidth <= time.clientWidth && name.clientWidth >= 48 && getComputedStyle(name).textOverflow === "ellipsis";
    });
  }), "Keep archive dates aligned and reserve space for long task titles");
  await capture("archives");
  await first.press("Shift+F10");
  await page.getByRole("menuitem", { name: "View archive", exact: true }).waitFor();
  await page.keyboard.press("Escape");
  const closed = list.locator(".closed-projects");
  await closed.locator("summary").click();
  await closed.locator(".closed-project-row").click();
  assert.deepEqual(await closed.locator("time").allTextContents(), ["Yest", "No date"]);
  assert.equal(await closed.locator(".archive-bucket-rows").count(), 0);
  await closed.locator(".tree-task-row").last().hover();
  await capture("closed-archives");
  await first.click();
  const time = page.locator(".archive-summary-bar time");
  assert.equal(await time.textContent(), "Dec 17, 2026, 15:47");
  assert.equal(await time.getAttribute("datetime"), archiveDate(17));
  await archive.evaluate(el => el.scrollIntoView({ block: "center" }));
  const today = archive.locator('.archive-bucket[aria-label="Today"]');
  const toggle = today.locator(".archive-bucket-head");
  const selected = today.locator('.tree-task-row[aria-current="true"] .tree-task-name');
  assert.equal(await selected.textContent(), archiveName);
  assert.ok(await toggle.isEnabled(), "Allow collapsing Today while its archive is selected");
  await toggle.click();
  assert.equal(await toggle.getAttribute("aria-expanded"), "false");
  assert.equal(await today.locator(".tree-task-row").count(), 0);
  assert.ok(await time.isVisible());
  await capture("archive-collapsed");
  await toggle.click();
  assert.equal(await toggle.getAttribute("aria-expanded"), "true");
  assert.ok(await selected.isVisible());
  assert.equal(await selected.textContent(), archiveName);
  await capture("archive-summary");

  await docs.click();
  await page.mouse.move(0, 0);
  await captureThemes("wait", async () => {
    await checkWait(1);
    for (const name of ["Run 0", "Done 0"]) {
      assert.ok(await usesColorToken(card.getByRole("button", { name }).locator("strong"), "color", "--dim-foreground"));
    }
  });

  await empty.click();
  assert.ok(await page.locator(".project-home").isVisible());
  await checkFilter(sidebar, size, width, "no-manager");
  await captureThemes("empty", async () => {
    assert.ok(await usesColorToken(empty, "color", "--foreground"));
    assert.equal(await card.locator(".sidebar-progress-bar > span").count(), 0);
    assert.equal(await card.locator(".progress-zero").count(), 3);
    assert.ok(await usesColorToken(card.getByRole("button", { name: "All 0" }).locator("strong"), "color", "--foreground"));
  });
  await rail.getByRole("button", { name: "Focus project: " + project }).click();
  assert.equal(await page.locator(".topbar-task").textContent(), "Workspace navigation");
  assert.equal(await list.locator(".tree-task-row.active .tree-task-name").textContent(), "Workspace navigation");
  await list.evaluate(el => { el.scrollTop = 0; });
  await capture("switch-back");
  await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await sidebar.locator(".pending-pill").click();
  const selectedPill = team.locator(width < 260 ? ".role-summary-pill[aria-current]" : ".instance-pill[aria-current]");
  await selectedPill.waitFor();
  assert.ok(await selectedPill.evaluate(el => {
    const viewport = el.closest(".session-sidebar")!.getBoundingClientRect();
    const pill = el.getBoundingClientRect();
    return pill.top >= viewport.top && pill.bottom <= viewport.bottom;
  }), "Scroll the visible control for the fifth blocked instance into view");
  console.log(size + " passed 20 tasks at " + width + "px, pinned progress, Team, Flat, All and hosting warning");
}

async function checkDeliveryCi() {
  let scenario: ReturnType<typeof sessionScenario>;
  const pr = { branch: "rd/desktop-checks", prUrl: "https://github.com/example/desktop/pull/473", state: "open" } as const;
  await eachWindow(() => {
    scenario = sessionScenario();
    scenario.start();
    addProfile(scenario, { machine, model });
    scenario.update({ name: "Build", currentProfileId: "cli-profile:dev", managerState: { kind: "known", activity: { kind: "idle" } } });
    scenario.updateWorktree({ activity: { kind: "idle" }, deliveryBranches: [pr] });
    const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" },
      state: { kind: "known", activity: { kind: "done" } } as const };
    scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
    scenario.transcribe({ user: "Check the desktop build." }, { kind: "manager", options: [], text: "PR #473 is open for review." });
    return scenario.control;
  }, async (page, size, out) => {
    const sidebar = page.getByRole("complementary", { name: "App sidebar" });
    const width = size === "800x600" ? 200 : 308;
    await sidebar.locator(".task-pr.open").waitFor();
    if (width === 200) await page.getByRole("separator", { name: "Resize sidebar" }).press("Home");
    assert.equal((await sidebar.boundingBox())!.width, width);
    assert.equal(await sidebar.locator(".project-meta span").last().getAttribute("title"), machine);
    assert.equal(await page.locator(".topbar .model-id").textContent(), model);
    const title = sidebar.locator(".tree-task-name");
    const available = (await title.boundingBox())!.width;
    const runningWidths = { dark: 0, light: 0 };
    for (const ciStatus of ["running", "failed"] as const) {
      const status = ciStatus === "running" ? "working" : "idle";
      scenario.updateWorktree({ deliveryBranches: [{ ...pr, ciStatus }] });
      const tag = sidebar.locator(`.sidebar-task[data-status="${status}"] .task-pr[data-ci="${ciStatus}"]`);
      await tag.waitFor();
      assert.equal(await tag.textContent(), "#473");
      assert.equal(await tag.getAttribute("aria-label"), "#473 · CI " + ciStatus);
      assert.ok((await title.boundingBox())!.width >= available - 1, "Keep the same space for the task name when CI changes");
      assert.ok(await title.evaluate(el => el.scrollWidth <= el.clientWidth + 1), "Keep the Build title visible");
      assert.equal(await sidebar.locator(".rail-blocked, .pending-pill, .task-reason-chip, .row-blocked-tint").count(), 0);
      const strip = page.locator(".closure-strip");
      assert.equal(await strip.getAttribute("data-state"), status);
      assert.equal(await strip.locator(".closure-pr").getAttribute("title"), "PR #473 · CI " + ciStatus);
      if (ciStatus === "running") assert.doesNotMatch(await strip.innerText(), /0 running|Archive/);
      for (const theme of ["dark", "light"] as const) {
        await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
        await page.locator(`html[data-theme="${theme}"]`).waitFor();
        const name = `sidebar-rail-ci-${ciStatus}-${size}-${theme}`;
        const tagWidth = (await tag.boundingBox())!.width;
        if (ciStatus === "running") {
          runningWidths[theme] = tagWidth;
        } else {
          const shadow = await tag.evaluate(el => getComputedStyle(el).boxShadow);
          assert.deepEqual(shadow.match(/-?[\d.]+px|inset/g), ["0px", "0px", "0px", "1px", "inset"],
            name + " must use a uniform 1px inset stroke without the 0px -2px offset");
          assert.ok(Math.abs(tagWidth - runningWidths[theme]) <= 1, name + " must keep #473 within 1px of its running width");
        }
        await checkRows(sidebar, name);
        await checkUiBaseline(page, name);
        await page.screenshot({ path: join(out, name + ".png"), animations: "disabled" });
        console.log(name + " passed");
      }
    }
  });
}

void checkDeliveryCi().then(() => eachWindow(busyWorkspace, check, page => page.clock.setFixedTime(new Date(2026, 11, 17, 16)))).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
