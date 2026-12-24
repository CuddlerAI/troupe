import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import type { Locator, Page } from "playwright-core";
import type { CliProfile, Event, Layout, Machine, Pane, Project, Role, Worktree } from "../../src/generated/contract";
import { FakeRpcError } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { checkProjectRoleRows, checkSidebarFooter, checkUiBaseline, usesColorToken, withLayoutBrowser } from "./browser";

const client = resolve(__dirname, "../../..");
const args = process.argv.slice(2);
const outAt = args.indexOf("--out");
const out = resolve(outAt >= 0 ? args.splice(outAt, 2)[1] : join(client, "dist/layout"));
const sizes = (args.length ? args : ["800x600", "1280x800", "1440x900"]).map(size => size.split("x").map(Number) as [number, number]);
const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";

const spareFlags = ["-p", "acme-lab", "--label", "workspace-".repeat(12) + "end"];

function stage() {
  const scenario = sessionScenario();
  const { control } = scenario;
  let worktree!: Worktree;
  const emit = control.emit.bind(control);
  control.emit = (event: Event) => {
    if (event.kind === "domainChanged" && event.change.operation === "upsert" && event.change.entity.resource === "worktree")
      worktree = event.change.entity.value;
    emit(event);
  };
  control.controlMachineId = local;
  scenario.start();
  const session = scenario.update({ name: "Profile switching", currentProfileId: "cli-profile:dev", manualProfileId: "cli-profile:dev" });
  function setSecondTask(kind: "idle" | "working" | "remove") {
    const id = "session:second";
    if (kind === "remove") return control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: {
      ...session, id, name: "Second task", phase: "draft", worktreeId: null,
      managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m2" }, managerState: { kind: "known", activity: { kind } },
    } } } });
  }
  control.emit({ kind: "unrecognizedTerminalsChanged", terminals: [{
    terminal: { machineId: "machine:primary", hcTerminalId: "primary/t99" }, label: "troupe-pane=orphan", createdMs: 123,
  }, { terminal: { machineId: local, hcTerminalId: "t7" }, label: "troupe-pane=local", createdMs: 124 },
  { terminal: { machineId: other, hcTerminalId: "spare/t8" }, label: "troupe-pane=other", createdMs: 125 }] });
  const upsert = (entity: { resource: "role"; value: Role } | { resource: "pane"; value: Pane } | { resource: "worktree"; value: Worktree }
    | { resource: "cliProfile"; value: CliProfile }
    | { resource: "machine"; value: Machine } | { resource: "project"; value: Project }) =>
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  let terminal = 0;
  const pane = (name: string, roleId: string | null, activity: "idle" | "working" = "idle"): Pane => ({
    id: "pane:" + name, name, shortId: name, sessionId: worktree.sessionId, worktreeId: worktree.id, machineId: "machine:primary",
    terminal: { machineId: "machine:primary", hcTerminalId: "primary/t" + ++terminal }, automaticModel: true, handoffHistory: [],
    currentProfileId: "cli-profile:dev",
    role: roleId ? { roleId, agent: name } : null, state: { kind: "known", activity: { kind: activity } },
  });
  for (const [id, name] of [["role:reviewer", "Reviewer"], ["role:expert", "Expert"]])
    upsert({ resource: "role", value: { id, config: { name, instructions: "Read-only guidance", writesCode: false } } });
  upsert({ resource: "role", value: { id: "role:writer", config: { name: "Documentation Engineer", instructions: "", writesCode: true } } });
  for (const name of ["quick", "thorough"])
    upsert({ resource: "cliProfile", value: { id: "cli-profile:" + name, config: { name, model: name, cli: "codex", flags: [] } } });
  upsert({ resource: "cliProfile", value: { id: "cli-profile:dev", config: { name: "gpu-box-01 · gemini-4-neon-xhigh",
    model: "gemini-4-neon-xhigh", machineId: "machine:primary", cli: "agy", flags: [] } } });
  upsert({ resource: "cliProfile", value: { id: "cli-profile:spare", config: { name: "Spare Codex · ultra", model: "gpt-6.3-astra", reasoning: "ultra",
    machineId: "machine:spare", cli: "codex", flags: spareFlags } } });
  upsert({ resource: "pane", value: pane("rd", "role:rd", "working") });
  const rd2 = { ...pane("rd2", "role:rd"), automaticModel: false };
  upsert({ resource: "pane", value: rd2 });
  upsert({ resource: "pane", value: pane("reviewer", "role:reviewer", "idle") });
  upsert({ resource: "pane", value: pane("shell", null) });
  control.handle("pane.resumeAutomatic", input => {
    assert.equal(input.id, rd2.id);
    const next = { ...rd2, automaticModel: true };
    upsert({ resource: "pane", value: next });
    return next;
  });
  const expert = { id: "role:expert", config: { name: "Expert", instructions: "Architecture advisory", writesCode: false } };
  const idleRoles = [expert, ...Array.from({ length: 8 }, (_, i) => ({
    ...expert, id: "role:standby" + i, config: { ...expert.config, name: "Standby " + i },
  }))];
  upsert({ resource: "worktree", value: { ...worktree, activity: { kind: "working" },
    addedRoles: idleRoles.map(role => ({ role, member: { roleId: role.id, count: 0, cliOrder: ["cli-profile:dev"], overrides: "", skills: [] }, cliProfiles: [] })),
    layout: { kind: "split", direction: "horizontal", ratio: 0.5,
      first: { kind: "leaf", paneId: "pane:rd" }, second: { kind: "leaf", paneId: "pane:rd2" } } } });
  let nextRd = 3;
  control.handle("pane.create", input => {
    const added = pane(input.role === "role:rd" ? "rd" + nextRd++ : "extra", input.role ?? null, "working");
    if (added.name === "rd3") added.state = { kind: "known", activity: {
      kind: "blocked", reason: "question", message: "Confirm the change", actions: [],
    } };
    upsert({ resource: "pane", value: added });
    return added;
  });
  const machine = (id: string, name: string, connection: Machine["connection"]): Machine => ({ id, config: { name, canSleep: false, profileId: null },
    address: { kind: "ssh", host: name }, hcMachineId: name, hcVersion: "0.1.22", hcVersionStatus: "supported", setup: { kind: "ready" },
    connection, cliHealth: [], toolHealth: [] });
  for (const value of [machine("machine:primary", "gpu-box-01", "online"), machine("machine:spare", "dev-workstation", "online"),
    machine("machine:laptop", "laptop", "offline"), machine("machine:lab", "lab", "online")]) upsert({ resource: "machine", value });
  const project: Project = { id: scenario.projectId, hostingAccess: "ready", config: { name: "Troupe", repository: "troupe", hostingUrl: "",
    integrationBranch: "main", primaryMachineId: "machine:primary", worktreeRoot: "/worktrees",
    rules: Array.from({ length: 30 }, (_, i) => "Check project rule " + (i + 1) + " before starting work.").join("\n"),
    repositories: ["primary", "spare", "laptop"].map(name => ({ machineId: "machine:" + name, path: "/repo" })) } };
  upsert({ resource: "project", value: project });
  let moved: Pane | undefined;
  control.handle("cliProfile.switch", ({ target, profileId }) => {
    assert.equal(target.kind, "pane");
    moved = { ...pane("reviewer", "role:reviewer"), machineId: "machine:spare", terminal: null, currentProfileId: profileId,
      state: { kind: "switching", from: "cli-profile:dev", to: profileId, cause: "machineMove" } };
    upsert({ resource: "pane", value: moved });
    return null;
  });
  const move = {
    finish() {
      upsert({ resource: "pane", value: { ...moved!, terminal: { machineId: moved!.machineId, hcTerminalId: "spare/t1" },
        state: { kind: "known", activity: { kind: "working" } } } });
    },
  };
  const changes: unknown[] = [];
  control.handle("pane.changeRole", input => {
    changes.push(input);
    if (!input.confirmWorking)
      throw new FakeRpcError("rd is working", 1003, { target: { resource: "pane", id: input.paneId }, reason: "rd is working" });
    const next = pane("expert", input.roleId);
    upsert({ resource: "pane", value: { ...pane("rd", "role:rd"), state: { kind: "closed" }, terminal: null, lastScreen: "Previous screen" } });
    upsert({ resource: "pane", value: next });
    const swap = (node: Layout): Layout => node.kind === "leaf" ? (node.paneId === input.paneId ? { kind: "leaf", paneId: next.id } : node)
      : { ...node, first: swap(node.first), second: swap(node.second) };
    const layout = swap(worktree.layout!);
    upsert({ resource: "worktree", value: { ...worktree, layout } });
    return { replacedPaneId: input.paneId, pane: next, layout };
  });
  const longRole = {
    rename() {
      upsert({ resource: "role", value: { id: "role:reviewer", config: { name: "Platform Architecture Reviewer Specialist", instructions: "Read-only guidance", writesCode: false } } });
    },
    restore() {
      upsert({ resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "Read-only guidance", writesCode: false } } });
    },
  };
  const frozen = worktree.frozenTeam;
  function frozenFlags(enabled: boolean) {
    upsert({ resource: "machine", value: machine("machine:primary", enabled ? "gpu-cluster-production-east-01-node-01" : "gpu-box-01", "online") });
    upsert({ resource: "project", value: enabled ? { ...project, config: { ...project.config, rules: "Request a review before merging." } } : project });
    const cliProfiles: CliProfile[] = [{ id: "cli-profile:dev", config: {
      name: "Frozen", model: "gpt-6.3-astra-preview-long-edition", machineId: "machine:primary", cli: "codex",
      flags: ["-p", "acme-lab", "--label", "long".repeat(40)],
    } }];
    const roles = frozen.roles.map(role => ({ ...role, config: { ...role.config, instructions: "Implement and test changes." } }));
    if (enabled) upsert({ resource: "role", value: roles[0] });
    const members = frozen.team.config.roles.map(member => ({ ...member, overrides: "Verify keyboard navigation." }));
    const team = { ...frozen.team, config: { ...frozen.team.config, roles: members } };
    upsert({ resource: "worktree", value: { ...worktree, frozenTeam: enabled ? { team, roles, cliProfiles } : frozen } });
  }
  return { control, changes, move, longRole, setSecondTask, frozenFlags };
}

async function checkTeamRail(team: Locator) {
  const labels = team.locator(".tree-node-left > span:last-child, .role-strip-main .tree-role-name, .tree-inst-label, .bench-label");
  const starts = await labels.evaluateAll(nodes => nodes.map(node => {
    const text = document.createRange();
    text.selectNodeContents(node);
    return text.getBoundingClientRect().left;
  }));
  assert.equal(starts.length, 5, "Measure Manager, single Role, multi-instance Role, Shell Pane and On call in the same Worktree");
  const spread = Math.max(...starts) - Math.min(...starts);
  assert.ok(spread <= 1, "Give all five labels the same rail inset, slot width and gap: " + JSON.stringify(starts));
  const offsets = await team.evaluate(el => {
    const left = el.closest(".sidebar-task")!.querySelector(".task-status svg")!.getBoundingClientRect().left;
    return [".role-avatar.manager", ".role-strip-main:not(.tree-role-row) .dot", ".aggregate-dot", ".tree-inst-left .dot", ".bench-toggle svg"]
      .map(selector => el.querySelector(selector)!.getBoundingClientRect().left - left);
  });
  assert.deepEqual(offsets, [0, 0, 0, 0, 0], "Align the left edge of every Team marker with the task status icon");
  const statusRight = await team.locator(".role-strip-status").evaluate(el => el.getBoundingClientRect().right);
  const hostRight = await team.locator(".tree-node-host").evaluate(el => el.getBoundingClientRect().right);
  assert.ok(Math.abs(statusRight - hostRight) <= 1, "Reserve the same trailing action space for the single Role status and Manager machine");
  const width = await team.evaluate(el => el.closest(".sidebar")!.getBoundingClientRect().width);
  const expanded = await team.locator(".bench-toggle").getAttribute("aria-expanded");
  console.log(`Sidebar ${width}px, On call ${expanded === "true" ? "expanded" : "collapsed"}: label spread=${spread}px, icon offsets=${offsets}px`);
}

async function checkProfileTrigger(button: Locator, model: string, tier: string) {
  assert.equal(await button.locator(".model-id").textContent(), model);
  assert.equal(await button.locator(".tier-chip").textContent(), tier);
  const metrics = await button.evaluate(el => {
    const bar = el.closest(".session-topbar, .view-subbar, .mosaic-head")!;
    const bounds = bar.getBoundingClientRect();
    const rect = el.getBoundingClientRect();
    const grid = bar.classList.contains("mosaic-head");
    const style = getComputedStyle(bar);
    const width = bar.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const machine = el.querySelector(".machine-name")!;
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    function paint(color: string) {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
    }
    function luminance() {
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, value => {
        const c = value / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    const parts = [...el.querySelectorAll(".model-id, .tier-chip, .machine-name")].filter(node => node.getClientRects().length);
    const contrast = parts.map(node => {
      paint(getComputedStyle(el).backgroundColor);
      paint(getComputedStyle(node).backgroundColor);
      const background = luminance();
      paint(getComputedStyle(node).color);
      const foreground = luminance();
      return (Math.max(background, foreground) + 0.05) / (Math.min(background, foreground) + 0.05);
    });
    const fits = rect.left >= bounds.left && rect.right <= bounds.right && rect.top >= bounds.top && rect.bottom <= bounds.bottom
      && [bar, el].every(node => node.scrollWidth <= node.clientWidth + 1)
      && parts.every(node => {
        const r = node.getBoundingClientRect();
        return r.left >= rect.left && r.right <= rect.right && r.height <= rect.height
          && Math.abs(r.top + r.height / 2 - rect.top - rect.height / 2) <= 1 && getComputedStyle(node).whiteSpace === "nowrap";
      });
    const id = el.querySelector(".model-id")!;
    const chip = el.querySelector(".tier-chip")!;
    ctx.font = getComputedStyle(machine).font;
    const readableMachine = machine.clientWidth >= Math.min(ctx.measureText(machine.textContent!).width - 1,
      ctx.measureText(machine.textContent![0] + "…").width);
    const separator = el.querySelector(".model-sep")!.getBoundingClientRect().width;
    ctx.font = getComputedStyle(id).font;
    return { fits, contrast, separator, readableMachine, modelWidth: id.clientWidth, tierWidth: chip.clientWidth,
      modelFits: grid || (width <= 420 && el.querySelector(".flag-chip")) ? id.clientWidth >= ctx.measureText(id.textContent!.slice(0, 4) + "…").width : id.scrollWidth <= id.clientWidth + 1,
      tierFits: chip.clientWidth > 0 && chip.scrollWidth <= chip.clientWidth + 1,
      machineVisible: machine.clientWidth > 0, expectMachine: !grid && width > (bar.classList.contains("session-topbar") ? 720 : 420) };
  });
  console.log(button.page().viewportSize()!.width, await button.getAttribute("aria-label"), model, tier, JSON.stringify(metrics));
  assert.ok(metrics.fits && metrics.modelFits && metrics.tierFits, "Keep the model and complete tier on one line inside the profile trigger");
  assert.ok(!metrics.separator || metrics.readableMachine, "A visible separator · must be followed by a readable Machine name");
  assert.equal(metrics.machineVisible, metrics.expectMachine, "Show secondary Machine text only in wide headers");
  assert.ok(Math.min(...metrics.contrast) >= 4.5, "Give every visible profile label at least 4.5:1 contrast");
  if (metrics.machineVisible) {
    assert.ok(metrics.contrast[2] >= 6.0, "Keep the secondary Machine readable on the button background");
    const machine = button.locator(".machine-name");
    assert.ok(await usesColorToken(machine, "color", "--profile-machine"));
    await button.hover();
    assert.ok(await usesColorToken(machine, "color", "--muted-foreground"));
  }
}

async function checkProfileWidths(button: Locator) {
  const machine = button.locator(".machine-name");
  const label = button.locator(".profile-trigger-machine");
  await label.evaluate(el => el.style.setProperty("--profile-machine", "red"));
  assert.ok(!await usesColorToken(machine, "color", "--profile-machine"), "Compare colors against :root even when a component overrides the token");
  await label.evaluate(el => el.style.removeProperty("--profile-machine"));
  for (const attr of ["disabled", "aria-disabled"]) {
    await button.evaluate((el, attr) => el.setAttribute(attr, "true"), attr);
    await button.hover();
    assert.ok(await usesColorToken(machine, "color", "--profile-machine"), "Hovering a " + attr + " trigger must not brighten the Machine name");
    await button.page().mouse.move(0, 0);
    await button.evaluate((el, attr) => el.removeAttribute(attr), attr);
  }
  const widths = await button.evaluate(el => {
    const switcher = el.closest<HTMLElement>(".profile-switcher")!;
    const trigger = el.querySelector(".profile-trigger")!;
    const id = trigger.querySelector(".model-id")!;
    const tier = trigger.querySelector(".tier-chip")!;
    const name = trigger.querySelector(".machine-name")!;
    const dot = trigger.querySelector(".model-sep")!;
    const model = id.textContent;
    const base = el.getBoundingClientRect().width - (trigger.getBoundingClientRect().right - tier.getBoundingClientRect().right);
    function measure(width: number) {
      switcher.style.width = width + "px";
      return { model: id.clientWidth, full: id.scrollWidth, name: name.clientWidth, dot: dot.clientWidth,
        gap: trigger.getBoundingClientRect().right - tier.getBoundingClientRect().right };
    }
    const narrow = [-10, 0, 4, 9, 14, 20].map(extra => measure(base + extra));
    id.textContent = "claude-sonnet-4-5-20250929";
    const long = measure(280);
    id.textContent = model;
    switcher.style.removeProperty("width");
    const machine = name.textContent;
    const group = name.closest<HTMLElement>(".profile-trigger-machine")!;
    name.textContent = group.dataset.machine = "lab";
    const shortFits = name.clientWidth > 0 && name.scrollWidth <= name.clientWidth && dot.clientWidth > 0;
    name.textContent = group.dataset.machine = machine!;
    return { narrow, long, shortFits };
  });
  assert.ok(widths.narrow.every(m => !m.dot && !m.name), "Hide the separator and Machine together when the remaining width is unreadable");
  assert.equal(widths.narrow[0].gap, 0, "Give the model all space up to the tier when the Machine collapses");
  assert.ok(widths.long.model >= widths.long.full - 1 && !widths.long.dot && !widths.long.name,
    "Keep claude-sonnet-4-5-20250929 intact at 280px instead of reserving space for the Machine separator");
  assert.ok(widths.shortFits, "Let short Machine names such as lab set a readable minimum for the label");
  assert.ok(await machine.isVisible(), "Restore the Machine when the trigger expands again");
}

async function checkGridFocus(head: Locator) {
  const focus = head.getByRole("button", { name: "Focus", exact: true });
  assert.equal(await focus.getAttribute("aria-label"), "Focus", "Give icon-only Focus buttons an explicit aria-label");
  assert.equal(await focus.getAttribute("title"), null, "Avoid a duplicate native tooltip when Focus is visible");
  await head.locator(".combo-trigger").focus();
  await head.page().keyboard.press("Tab");
  assert.ok(await focus.evaluate(el => {
    if (!el.matches(":focus-visible")) return false;
    const hint = getComputedStyle(el, "::before");
    const tile = el.closest(".mosaic-tile")!;
    if (tile.clientWidth > 232) return el.querySelector("span")!.clientWidth > 0 && hint.content === "none";
    const box = tile.getBoundingClientRect();
    const button = el.getBoundingClientRect();
    const right = button.right - el.clientLeft - parseFloat(hint.right);
    const top = button.top + el.clientTop + parseFloat(hint.top);
    const width = parseFloat(hint.width) + parseFloat(hint.paddingLeft) + parseFloat(hint.paddingRight);
    const height = parseFloat(hint.height) + parseFloat(hint.paddingTop) + parseFloat(hint.paddingBottom);
    return hint.content === '"Focus"' && hint.visibility === "visible" && hint.display !== "none" && width > 0 && height > 0
      && right <= Math.min(box.right, innerWidth) && right - width >= Math.max(box.left, 0)
      && top >= button.bottom && top + height <= Math.min(box.bottom, innerHeight);
  }), "When Focus is icon-only, show its keyboard hint fully inside both the tile and the viewport");
}

async function check(page: Page, size: string, { changes, move, longRole, setSecondTask, frozenFlags }: ReturnType<typeof stage>) {
  const step = (text: string) => console.log(size + " passed " + text);
  const shot = (name: string) => page.screenshot({ path: join(out, name + "-" + size + ".png") });
  const subbarFits = (split: Locator) => split.locator(".view-subbar").evaluate(bar => {
    const barRect = bar.getBoundingClientRect();
    const title = bar.querySelector("strong");
    if (!title) return false;
    const range = document.createRange();
    range.selectNodeContents(title);
    const lines = new Set([...range.getClientRects()].map(r => Math.round(r.top)));
    const titleRect = title.getBoundingClientRect();
    const trigger = bar.querySelector(".profile-switcher .combo-trigger")?.getBoundingClientRect();
    return lines.size === 1
      && (!trigger || (trigger.left >= titleRect.right && trigger.top <= titleRect.top && trigger.bottom >= titleRect.bottom))
      && titleRect.top >= barRect.top - 1
      && titleRect.bottom <= barRect.bottom + 1
      && titleRect.right <= barRect.right + 1
      && bar.scrollWidth <= bar.clientWidth + 1;
  });

  const inside = (locator: Locator, container?: string) => locator.evaluate((el, container) => {
    const item = el.getBoundingClientRect();
    const view = container ? el.closest(container)!.getBoundingClientRect()
      : { top: 0, bottom: window.innerHeight, left: 0, right: window.innerWidth };
    return item.width > 0 && item.height > 0 && item.top >= Math.max(view.top, 0) - 1 && item.bottom <= Math.min(view.bottom, window.innerHeight) + 1
      && item.left >= Math.max(view.left, 0) - 1 && item.right <= Math.min(view.right, window.innerWidth) + 1;
  }, container);

  async function checkFlagFocus(button: Locator, name: string) {
    const chip = button.locator(".flag-chip");
    const text = spareFlags.join(" ");
    assert.equal(await chip.getAttribute("title"), text);
    assert.ok(await chip.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).whiteSpace === "nowrap"),
      "Exercise a genuinely truncated single-line chip");
    const width = (await button.boundingBox())!.width;
    const tip = page.locator('[role="tooltip"].combo-flags-tooltip');
    assert.equal(await tip.count(), 0);
    await button.focus();
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    assert.ok(await button.evaluate(el => el.matches(":focus-visible")), "Tab should reach the flagged " + name);
    const message = "Keyboard focus on a truncated ModelCombobox chip must reveal the full flags without clipping or horizontal overflow";
    assert.equal(await tip.count(), 1, message);
    assert.equal(await tip.innerText(), text, message);
    assert.ok(await tip.isVisible() && await inside(tip) && await tip.evaluate(el =>
      el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight
      && document.documentElement.scrollWidth <= innerWidth
      && getComputedStyle(el).getPropertyValue("-webkit-app-region") === "no-drag"), message);
    assert.ok(await tip.evaluate(el => [...document.querySelectorAll(".toast-stack")].every(stack =>
      Number(getComputedStyle(stack).zIndex) < Number(getComputedStyle(el).zIndex))),
      "Keep the focused flags above transient notifications so the first arguments remain readable");
    assert.equal(await button.getAttribute("aria-describedby"), await tip.getAttribute("id"));
    assert.equal((await button.boundingBox())!.width, width, "Keep the focused button width stable");
    await checkUiBaseline(page, size + " flags " + name + " focus");
    await shot("flags-" + name + "-focus");
    await page.keyboard.press("Shift+Tab");
    assert.equal(await tip.count(), 0, "Dismiss the flags tooltip on blur");
    step("Keyboard focus reveals complete launch flags on the " + name);
  }

  async function checkRoleConfig(split: Locator, name: string) {
    const toggle = split.getByRole("button", { name: "Role config", exact: true });
    await toggle.click();
    const drawer = split.locator(".role-config-drawer");
    await drawer.waitFor();
    const fits = await drawer.evaluate(el => {
      const panel = el.closest(".right-split")!;
      const bounds = panel.getBoundingClientRect();
      const bar = panel.querySelector(".view-subbar")!.getBoundingClientRect();
      const rect = el.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && rect.top >= Math.max(0, bar.bottom) - 1
        && rect.left >= Math.max(0, bounds.left) - 1 && rect.right <= Math.min(window.innerWidth, bounds.right) + 1
        && rect.bottom <= Math.min(window.innerHeight, bounds.bottom) + 1 && el.scrollWidth <= el.clientWidth + 1;
    });
    assert.ok(fits, name + " drawer clips the split header or overflows the panel");
    const hideSidebar = page.getByRole("button", { name: "Hide right sidebar", exact: true });
    assert.ok(await inside(toggle, ".view-subbar"), name + " drawer clips the config button");
    assert.ok(await inside(hideSidebar, ".right-sidebar-bar"), name + " drawer clips the sidebar toggle");
    await toggle.click({ trial: true });
    await hideSidebar.click({ trial: true });
    const close = drawer.getByRole("button", { name: /close/i });
    await close.focus();
    await page.keyboard.press("Shift+Tab");
    assert.ok(await split.locator(".view-subbar").evaluate(el => el.contains(document.activeElement)),
      name + " Shift+Tab from the drawer should reach the header above the covered controls");
    await close.focus();
    const headerTop = await close.evaluate(el => el.getBoundingClientRect().top);
    if (name === "active") {
      assert.equal(await drawer.locator("ol .flag-chip").count(), 1, "Display frozen tier flags");
      assert.equal(await drawer.locator("ul .flag-chip").count(), 2, "Display flags on each active instance");
      assert.ok(await drawer.locator(".flag-chip").evaluateAll(chips => chips.every(el => el.clientWidth > 50
        && el.scrollWidth > el.clientWidth && getComputedStyle(el).whiteSpace === "nowrap" && el.getAttribute("title")?.startsWith("-p acme-lab"))));
      await checkUiBaseline(page, size + " Role flags");
      assert.deepEqual(await drawer.locator(".role-config-layer strong").allTextContents(),
        ["1 · Global role", "2 · Project rules", "3 · Project role rules"]);
      assert.deepEqual(await drawer.locator(".role-config-layer .badge").allTextContents(),
        ["Frozen", "Live · read on pane launch", "Frozen"]);
      const models = drawer.locator(".role-config-list").first();
      assert.match(await models.innerText(), /gpu-cluster-production-east-01-node-01.*gpt-6.3-astra-preview-long-edition/s);
      const scroll = drawer.locator(".role-config-scroll");
      assert.ok(await scroll.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
      const layers = drawer.getByRole("heading", { name: "Prompt layers" });
      for (const theme of ["dark", "light"] as const) {
        await page.emulateMedia({ colorScheme: theme });
        await page.locator("html[data-theme=" + theme + "]").waitFor();
        await scroll.evaluate(el => { el.scrollTop = 0; });
        await page.screenshot({ path: join(out, `role-config-models-${theme}-${size}.png`), scale: "css" });
        await layers.evaluate(el => el.scrollIntoView({ block: "start" }));
        await checkUiBaseline(page, size + " Role config " + theme);
        await page.screenshot({ path: join(out, `role-config-layers-${theme}-${size}.png`), scale: "css" });
      }
      await scroll.evaluate(el => { el.scrollTop = 0; });
    }
    await shot(name + "-role-config");
    const copy = drawer.getByRole("button", { name: "Copy prompt", exact: true });
    await copy.scrollIntoViewIfNeeded();
    assert.ok(await inside(copy, ".role-config-drawer"), name + " drawer actions are clipped");
    assert.ok(Math.abs(await close.evaluate(el => el.getBoundingClientRect().top) - headerTop) <= 1,
      name + " drawer header moved while scrolling to its actions");
    await close.click();
    await drawer.waitFor({ state: "detached" });
    step(name + " Role config drawer fits below the split header, scrolls independently, and keeps close controls accessible");
  }

  await checkSidebarFooter(page);
  const manager = page.getByRole("button", { name: "Switch CLI Profile for Manager" });
  await checkProfileTrigger(manager, "gemini-4-neon", "xhigh");
  await page.mouse.move(0, 0);
  if (await manager.locator(".machine-name").isVisible()) {
    await checkProfileWidths(manager);
    step("Profile widths preserve the model, hide unreadable Machine labels and keep disabled hover dim");
  }
  await shot("manager-profile");
  await manager.click();
  const managerList = page.getByRole("listbox", { name: "Switch CLI Profile for Manager" });
  assert.ok(await inside(managerList), "Keep the Manager profile list inside the viewport");
  await shot("manager-profile-open");
  await managerList.getByLabel("Search models").fill("acme-lab");
  assert.equal(await managerList.locator(".flag-chip").count(), 1, "Find the flagged CLI Profile by its arguments");
  assert.ok(await inside(managerList.locator(".flag-chip"), ".combo-item"));
  const caption = await managerList.locator(".combo-model-caption").innerText();
  assert.ok(caption.includes("Spare Codex") && !caption.includes("ultra"), "Keep the short label and show ultra only in the tier chip");
  await checkUiBaseline(page, size + " Manager flags");
  await managerList.getByLabel("Search models").fill("-p");
  assert.equal(await managerList.locator(".combo-item-profile").count(), 1, "Exclude cli-profile IDs when searching for -p");
  await shot("flags-picker");
  await checkFlagFocus(managerList.locator(".combo-item-profile"), "option");
  await page.keyboard.press("Escape");
  await managerList.waitFor({ state: "detached" });
  const unrecognized = page.locator("details.tree-unrecognized");
  await unrecognized.waitFor();
  assert.equal(await unrecognized.evaluate(el => (el as HTMLDetailsElement).open), false, "Unrecognized terminals should start collapsed");
  await unrecognized.locator("summary").click();
  const unknown = page.getByRole("region", { name: "Unrecognized terminals" });
  await unknown.waitFor();
  for (const text of ["gpu-box-01 · primary/t99 troupe-pane=orphan", "Control plane · t7 troupe-pane=local", "Unregistered machine " + other + " · spare/t8 troupe-pane=other"]) {
    const row = unknown.locator("span").filter({ hasText: text });
    await row.scrollIntoViewIfNeeded();
    assert.ok(await inside(row, ".session-sidebar"), text + " clipped in sidebar");
  }
  assert.equal((await unknown.textContent())!.includes(local), false, "Sidebar leaked local hc core ID");
  await unrecognized.locator("summary").click();
  step("Sidebar footer and collapsed Unrecognized terminals render cleanly without horizontal overflow");

  const sidebar = page.getByRole("navigation", { name: "Projects and Tasks" });
  const running = sidebar.locator(".task-status.progress-working");
  const halos = running.locator(".running-halo");
  assert.equal(await running.locator(".troupe-icon").evaluate(icon => getComputedStyle(icon).animationName), "none",
    "Keep the Running icon stationary and animate only its halo");
  assert.equal(await halos.count(), 1);
  assert.equal(await halos.evaluate(halo => getComputedStyle(halo).animationName), "task-running-breathe");
  assert.equal(await running.locator("circle:not(.running-halo)").evaluate(core => getComputedStyle(core).animationName),
    "none", "Keep the Running icon's center still while the halo breathes");
  const dots = sidebar.locator(".mini-role-dots .dot");
  assert.equal(await sidebar.locator(".mini-role-dots .dot.dot-blue").count(), 1);
  assert.ok(await dots.evaluateAll(nodes => nodes.every(dot => getComputedStyle(dot).animationName === "none")),
    "Keep collapsed Role dots static, including working Panes");
  await page.emulateMedia({ reducedMotion: "reduce" });
  assert.deepEqual(await halos.evaluate(halo => {
    const style = getComputedStyle(halo);
    return [style.animationName, style.opacity, style.transform];
  }), ["none", "0.65", "none"], "Keep the halo visible and still for reduced motion");
  await page.emulateMedia({ reducedMotion: null });
  setSecondTask("idle");
  await sidebar.locator(".task-status.progress-idle").waitFor();
  await halos.evaluate(async halo => { await halo.getAnimations()[0].ready; });
  setSecondTask("working");
  await running.nth(1).waitFor();
  assert.deepEqual(await halos.evaluateAll(async nodes => {
    const animations = nodes.map(halo => halo.getAnimations()[0]);
    await Promise.all(animations.map(animation => animation.ready));
    await new Promise(requestAnimationFrame);
    return animations.map(animation => animation.startTime);
  }), [0, 0], "Align both halos to the document timeline even when tasks start at different times");
  setSecondTask("remove");
  await running.nth(1).waitFor({ state: "detached" });
  step("Running halos stay in sync after reduced motion and staggered starts, with static collapsed Role dots");
  const teamToggle = sidebar.getByRole("button", { name: "Toggle Profile switching team" });
  await teamToggle.click();
  const team = sidebar.locator(".tree-team-block").filter({ has: page.locator(".tree-role-row") });
  assert.equal(await team.locator(".tree-node-host").textContent(), "", "Hide the Manager's duplicate primary Machine name");
  const bench = sidebar.getByRole("button", { name: /^On call/ });
  assert.equal(await bench.getAttribute("aria-expanded"), "false", "Measure the shared rail with On call initially collapsed");
  await checkTeamRail(team);
  await bench.click();
  await sidebar.getByPlaceholder("Filter roles...").waitFor();
  await checkSidebarFooter(page);
  const settings = page.locator(".sidebar-foot").getByRole("button", { name: /Settings/ });
  assert.ok(await settings.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return [rect.left + 6, rect.right - 6].every(x => [rect.top + 6, rect.bottom - 6].every(y =>
      el.contains(document.elementFromPoint(x, y))));
  }), "Expanded on-call list covers Settings");
  for (const [row, title, submit] of [
    [".tree-project-row", "Edit project settings", "Save changes"],
    [".tree-task-row", "Rename task", "Rename task"],
  ]) {
    await page.locator("aside.sidebar").locator(row).click({ button: "right" });
    await page.getByRole("menuitem", { name: title + "...", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: title, exact: true });
    await dialog.waitFor();
    assert.ok(await inside(dialog), title + " dialog overflows the viewport");
    const body = dialog.locator(".modal-body");
    assert.ok(await body.evaluate(el => el.scrollWidth <= el.clientWidth + 1), title + " fields overflow horizontally");
    const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
    const actions = [dialog.getByRole("button", { name: "Close", exact: true }), dialog.getByRole("button", { name: submit, exact: true }), cancel];
    for (const button of actions) assert.ok(await inside(button, "[role='dialog']"), title + " action is clipped on opening");
    await shot(title === "Edit project settings" ? "edit-project" : "rename-task");
    if (title === "Edit project settings") {
      const scroll = await body.evaluate(el => {
        el.scrollTop = el.scrollHeight;
        return { overflow: getComputedStyle(el).overflowY, offset: el.scrollTop, remaining: el.scrollHeight - el.clientHeight - el.scrollTop };
      });
      assert.ok(["auto", "scroll"].includes(scroll.overflow), "The project form must allow user scrolling");
      assert.ok(scroll.remaining <= 1, "The last project fields cannot be reached by scrolling");
      if (size === "800x600") assert.ok(scroll.offset > 0, "The project form should scroll in the smallest viewport");
      await dialog.getByRole("tab", { name: "Team & roles" }).click();
      for (const name of ["Reviewer", "Documentation Engineer"]) {
        await dialog.getByRole("button", { name, exact: true }).click();
      }
      assert.deepEqual(await dialog.locator(".member-role-access").allTextContents(), ["Read-only", "Code"]);
      await checkProjectRoleRows(dialog, size === "800x600");
      if (size === "800x600") {
        await page.setViewportSize({ width: 480, height: 600 });
        await checkProjectRoleRows(dialog, true);
        await page.setViewportSize({ width: 800, height: 600 });
      } else if (size === "1280x800") {
        await dialog.evaluate(el => { el.style.maxWidth = "480px"; });
        await checkProjectRoleRows(dialog, true);
        await dialog.evaluate(el => { el.style.maxWidth = ""; });
      }
      const model = dialog.getByRole("button", { name: "Reviewer model", exact: true });
      const list = dialog.getByRole("listbox", { name: "Reviewer model", exact: true });
      for (const escape of ["keyboard", "cancel"]) {
        await model.click();
        await list.waitFor();
        if (escape === "keyboard") await page.keyboard.press("Escape");
        else await dialog.dispatchEvent("cancel", { cancelable: true });
        await list.waitFor({ state: "detached" });
        assert.ok(await dialog.isVisible(), "Keep Edit project settings open when dismissing its model picker via " + escape);
      }
      await model.click();
      const primary = list.getByRole("group", { name: "gpu-box-01", exact: true });
      await primary.waitFor();
      await checkUiBaseline(page, size + " Reviewer model");
      await primary.getByRole("option", { name: /thorough/ }).click();
      assert.match(await model.innerText(), /thorough/, "Keep the model options clickable inside the project dialog");
      await dialog.getByText("Project role rules & skills", { exact: true }).first().click();
      assert.ok(await inside(dialog), "Fit Team & roles inside the viewport with the role details expanded");
      assert.ok(await dialog.evaluate(el => [el, el.querySelector(".modal-body")!, document.documentElement]
        .every(part => part.scrollWidth <= part.clientWidth + 1)), "Wrap Team & roles fields inside the dialog without horizontal scrolling");
      await shot("edit-project-team");
      const reachedBottom = await body.evaluate(el => {
        el.scrollTop = el.scrollHeight;
        return el.scrollHeight - el.clientHeight - el.scrollTop <= 1;
      });
      assert.ok(reachedBottom && await inside(dialog.getByText("Applies to new tasks. Running Worktrees keep their frozen team."), ".modal-body"),
        "Keep the Team & roles footer note reachable by scrolling the dialog body");
      step("Team & roles fits the viewport and allows model selection after Escape and dialog cancel dismiss the picker");
    }
    for (const button of actions) {
      assert.ok(await inside(button, "[role='dialog']"), title + " action is clipped");
      await button.click({ trial: true });
    }
    await cancel.click();
    await dialog.waitFor({ state: "detached" });
    step(title + " dialog fits the viewport and both actions are clickable");
  }
  const managerNodeOk = await sidebar.locator("button.tree-node").first().evaluate(node => {
    const left = node.querySelector(".tree-node-left")!.getBoundingClientRect();
    const host = node.querySelector(".tree-node-host")!.getBoundingClientRect();
    return host.left >= left.right + 4 && host.right <= node.getBoundingClientRect().right + 1;
  });
  assert.ok(managerNodeOk, "Manager node label collides with host label in sidebar");

  longRole.rename();
  const reviewer = sidebar.getByTitle(/^reviewer · /);
  await reviewer.getByText("Platform Architecture Reviewer Specialist", { exact: true }).waitFor();
  await reviewer.scrollIntoViewIfNeeded();
  await page.mouse.move(0, 0);
  assert.ok(await reviewer.evaluate(button => {
    const main = button.getBoundingClientRect();
    const status = button.querySelector(".role-strip-status")!.getBoundingClientRect();
    return [[main.left + 2, main.top + main.height / 2], [status.right - 1, status.top + status.height / 2]].every(([x, y]) =>
      button.contains(document.elementFromPoint(x, y)));
  }), "Keep the single-instance name and status inside the terminal button");
  await reviewer.hover();
  const more = sidebar.getByRole("button", { name: "Role actions: Platform Architecture Reviewer Specialist" });
  assert.ok(await more.evaluate(button => {
    const row = button.closest(".role-strip-row")!.getBoundingClientRect();
    const last = button.getBoundingClientRect();
    return last.right <= row.right && button.contains(document.elementFromPoint(last.right - 2, last.top + last.height / 2));
  }), "Reserve a clickable trailing menu button on the single-instance Role row");
  await sidebar.getByRole("button", { name: "Add Platform Architecture Reviewer Specialist pane" }).click({ trial: true });
  await page.mouse.move(0, 0);
  const nameRect = await reviewer.getByText("Platform Architecture Reviewer Specialist", { exact: true }).boundingBox();
  const statusRect = await reviewer.getByText("Idle", { exact: true }).boundingBox();
  const hostRect = await sidebar.locator(".tree-node-host").boundingBox();
  assert.ok(nameRect && statusRect && hostRect && nameRect.x + nameRect.width <= statusRect.x + 1
    && Math.abs(statusRect.x + statusRect.width - hostRect.x - hostRect.width) <= 1,
    "Keep a long single-instance Role name clear of its status and align the status with the Manager machine");
  longRole.restore();
  await reviewer.getByText("Reviewer", { exact: true }).waitFor();

  const expertChip = sidebar.getByRole("button", { name: "Expert", exact: true });
  await expertChip.scrollIntoViewIfNeeded();
  await expertChip.click();
  const standby = page.getByRole("region", { name: "Expert standby" });
  await standby.waitFor();
  assert.equal(await standby.locator(".pane-screen").count(), 0);
  const dispatchBtnOk = await standby.locator(".dispatch-row button[type='submit']").evaluate(btn => {
    const r = btn.getBoundingClientRect();
    return r.width > 0 && r.height >= 30 && btn.scrollWidth <= btn.clientWidth + 1;
  });
  assert.ok(dispatchBtnOk, "Dispatch button is squeezed or clips text");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Idle standby pane overflows horizontally");
  await shot("idle-standby");
  step("Expanded on-call list keeps Settings visible and opens the standby dispatch card");
  await checkRoleConfig(standby, "idle");

  const rdRole = sidebar.locator("button.tree-role-row", { hasText: "RD frontend" });
  await rdRole.scrollIntoViewIfNeeded();
  await rdRole.click();
  const grid = page.getByRole("region", { name: "RD frontend Terminals Grid" });
  await grid.waitFor();
  if (size === "800x600") {
    assert.ok(await manager.evaluate(el => {
      const bar = el.closest(".session-topbar")!;
      const css = getComputedStyle(bar);
      const width = bar.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
      return width <= 330 && el.querySelector(".model-id")!.clientWidth > 0 && !el.querySelector(".tier-chip")!.clientWidth
        && !el.querySelector(".machine-name")!.clientWidth && [bar, el].every(n => n.scrollWidth <= n.clientWidth + 1);
    }), "In a split at 800×600, keep the model visible and hide the tier and Machine without overflowing the ≤330px Session header");
  }
  assert.equal(await grid.locator(".mosaic-tile").count(), 2);
  assert.ok(await subbarFits(grid), "Role grid subbar title wrapped or clipped");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Role grid overflows horizontally");
  await shot("role-grid");
  const sidebarResize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  if (size === "800x600") {
    await sidebarResize.press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  frozenFlags(true);
  await checkRoleConfig(grid, "active");
  frozenFlags(false);
  if (size !== "800x600") await sidebarResize.press("Home");
  const rdRow = sidebar.locator(".role-strip-row").filter({ has: page.getByRole("button", { name: "RD frontend", exact: true }) });
  const pills = rdRow.getByRole("button", { name: /^rd\d* \(/ });
  const gridButton = rdRow.locator(".role-grid-button");
  const summary = rdRow.locator(".role-summary-pill");
  assert.equal(await summary.innerText(), "2");
  assert.equal(await summary.locator("svg").count(), 0);
  assert.equal(await summary.getAttribute("aria-current"), "true");
  assert.equal(await pills.count(), 0, "Only expose the summary to keyboard and assistive technology below 260px");
  await sidebarResize.dblclick();
  await page.mouse.move(0, 0);
  assert.equal(await gridButton.getAttribute("aria-current"), "true");
  const iconSize = await gridButton.locator("svg").evaluate(svg => [svg.getAttribute("width"), svg.getAttribute("height")]);
  assert.deepEqual(iconSize, ["14", "14"], "Size the grid icon to match the adjacent sidebar actions");
  const gridBox = (await gridButton.boundingBox())!;
  const trackBox = (await rdRow.locator(".inline-pills").boundingBox())!;
  const gridSize = size === "800x600" ? 18 : 20;
  assert.ok(gridBox.height === gridSize && gridBox.width === gridSize && Math.abs(trackBox.height - gridBox.height) <= 2,
    "Keep the grid button square and aligned with the instance strip");
  assert.equal(await pills.count(), 2);
  assert.ok(await pills.evaluateAll(buttons => buttons.every(button => button.querySelector(".dot")?.getBoundingClientRect().width === 5)),
    "Keep regular instance status rings 5px wide");
  assert.ok(await pills.evaluateAll(buttons => buttons.every(button => {
    const style = getComputedStyle(button);
    const expected = document.createElement("span").style;
    expected.color = style.getPropertyValue("--dim-foreground");
    expected.fontFamily = style.getPropertyValue("--font-sans");
    return !button.hasAttribute("aria-current") && style.color === expected.color && style.fontWeight === "400"
      && style.fontFamily === expected.fontFamily && style.fontVariantNumeric === "tabular-nums";
  })), "Use the dim foreground and regular-weight tabular sans-serif numerals on both instance pills when the grid is selected");
  const idlePill = rdRow.locator(".instance-pill[data-activity='idle']:not([aria-current])");
  const contextMenu = page.getByRole("menu", { name: "Tree context menu" });
  await page.mouse.move(0, 0);
  await idlePill.press("Shift+F10");
  await contextMenu.waitFor();
  assert.equal(await idlePill.getAttribute("data-context-active"), "true");
  assert.ok(await usesColorToken(idlePill, "color", "--foreground"),
    "Highlight .instance-pill[data-context-active] with var(--foreground) so contrast on var(--accent) stays >= 4.5:1");
  await page.keyboard.press("Escape");
  await contextMenu.waitFor({ state: "hidden" });
  assert.ok(await usesColorToken(idlePill, "color", "--dim-foreground"), "Restore the dim foreground after closing the context menu");
  step("Unselected instance text highlights with the keyboard context menu open and dims again on Escape");
  assert.ok(await rdRole.locator(".tree-role-name").evaluate(el => el.scrollWidth <= el.clientWidth),
    "Keep the full two-instance RD frontend name visible at the default sidebar width");
  for (let count = 3; count <= 5; count++) {
    await grid.getByRole("button", { name: "+ Add", exact: true }).click();
    await grid.getByText(`RD frontend Terminals (${count})`, { exact: true }).waitFor();
    if (count === 4) {
      const headers = grid.locator(".mosaic-head");
      assert.equal(await headers.count(), 4);
      assert.equal(await headers.getByRole("button", { name: "Focus", exact: true }).count(), 4);
      for (const head of await headers.all()) {
        await checkProfileTrigger(head.locator(".combo-trigger"), "gemini-4-neon", "xhigh");
        assert.ok(await head.evaluate(el => {
          const parts = [...el.querySelectorAll("strong, button")].map(node => node.getBoundingClientRect());
          const center = parts[1].top + parts[1].height / 2;
          return parts.every((r, i) => r.width > 0 && r.top <= center && r.bottom >= center && (!i || r.left >= parts[i - 1].right));
        }), "Keep the instance name, profile and Focus button on one row without overlap");
      }
      await page.locator(".toast-stack").waitFor({ state: "hidden" });
      await page.mouse.move(0, 0);
      await shot("grid-profiles");
      await checkGridFocus(headers.nth(1));
      step("Tab reaches Focus with a visible label or a keyboard hint inside the rightmost tile");
      await shot("grid-focus");
    }
  }
  await rdRow.getByText("+1", { exact: true }).waitFor();
  assert.equal(await pills.count(), 4, "Show four instance pills before the overflow control");
  assert.ok(await pills.evaluateAll(buttons => buttons.every(button => (button.querySelector(".dot")?.getBoundingClientRect().width ?? 0) >= 4)),
    "Keep dense instance status rings at least 4px wide");
  await rdRow.hover();
  await rdRow.getByRole("button", { name: "Add RD frontend pane", exact: true }).click({ trial: true });
  const controlsFit = () => rdRow.evaluate(row => {
    const bounds = row.closest("nav")!.getBoundingClientRect();
    const buttons = [...row.querySelectorAll("button")].filter(button => button.checkVisibility()).map(button => button.getBoundingClientRect());
    const { top, height } = row.getBoundingClientRect();
    const center = top + height / 2;
    return row.scrollWidth <= row.clientWidth + 1 && buttons.every((b, i) => b.width > 0 && b.left >= bounds.left - 1
      && b.right <= bounds.right + 1 && b.top <= center && b.bottom >= center && (!i || b.left >= buttons[i - 1].right - 1));
  });
  assert.ok(await controlsFit(), "Keep the Role name, four pills, overflow, grid, Add and menu on one non-overlapping sidebar row");
  const spacing = await rdRow.evaluate(row => {
    const label = row.querySelector(".tree-role-name")!;
    const name = label.getBoundingClientRect();
    const text = document.createElement("canvas").getContext("2d")!;
    text.font = getComputedStyle(label).font;
    const track = row.querySelector(".inline-pills")!.getBoundingClientRect();
    const pill = getComputedStyle(row.querySelector(".instance-pill")!);
    return {
      sidebar: row.closest(".sidebar")!.getBoundingClientRect().width, nameWidth: name.width, gap: track.left - name.right,
      prefixWidth: text.measureText("RD…").width,
      padding: Math.min(parseFloat(pill.paddingLeft), parseFloat(pill.paddingRight)),
      gridMargin: parseFloat(getComputedStyle(row.querySelector(".role-grid-button")!).marginLeft),
    };
  });
  assert.equal(spacing.sidebar, size === "800x600" ? 260 : 308, "Run the regular spacing check before narrowing the sidebar");
  assert.ok(spacing.nameWidth >= Math.max(20, spacing.prefixWidth),
    "Reserve at least 20px and enough room to read RD before the ellipsis in the five-instance Role name: " + JSON.stringify(spacing));
  assert.ok(spacing.gap >= 3, "Leave at least 3px between the Role name and the instance strip: " + JSON.stringify(spacing));
  assert.ok(spacing.sidebar <= 284 ? spacing.padding >= 1 : spacing.padding >= 2 && spacing.gridMargin > 0,
    "Allow tighter padding and grid spacing only on compact five-instance rows: " + JSON.stringify(spacing));
  step(`${spacing.sidebar}px sidebar: five-instance Role name ${spacing.nameWidth}px, gap ${spacing.gap}px, pill padding ${spacing.padding}px per side`);
  await checkTeamRail(team);
  const pulse = () => rdRow.locator(".aggregate-dot").evaluate(el => getComputedStyle(el).animationName);
  await page.emulateMedia({ reducedMotion: "reduce" });
  assert.equal(await pulse(), "none", "Disable the aggregate activity pulse when reduced motion is requested");
  await page.emulateMedia({ reducedMotion: "no-preference" });
  assert.notEqual(await pulse(), "none", "Pulse the blocked aggregate using the same animation as the blocked Pane");
  await teamToggle.click();
  assert.equal(await sidebar.locator(".task-reason-chip").textContent(), "Question",
    "Show the compact blocked reason chip instead of Role dots on a collapsed blocked task");
  assert.equal(await sidebar.locator(".mini-role-dots").count(), 0);
  await teamToggle.click();
  await sidebarResize.press("ArrowLeft");
  assert.ok(await controlsFit() && await rdRole.locator(".tree-role-name").evaluate(el => el.getBoundingClientRect().width > 0),
    "Switch to compact spacing before the five segments squeeze out the Role name when resizing the sidebar");
  await sidebarResize.press("Home");
  await checkTeamRail(team);
  assert.ok(await controlsFit(), "Keep the Role summary and action buttons inside the 200px sidebar without overlap");
  assert.ok(await summary.isVisible() && !await gridButton.isVisible() && !await rdRow.locator(".inline-pills").isVisible());
  assert.equal(await summary.getAttribute("aria-current"), "true");
  await summary.click();
  await grid.waitFor();
  await rdRow.locator(".tree-more").click();
  await contextMenu.getByRole("menuitem", { name: "Open terminals grid", exact: true }).click();
  await grid.waitFor();
  const compact = await rdRow.evaluate(row => ({
    sidebarWidth: row.closest(".sidebar")!.getBoundingClientRect().width,
    overflow: row.scrollWidth - row.clientWidth,
    nameWidth: row.querySelector(".tree-role-name")!.getBoundingClientRect().width,
  }));
  assert.ok(compact.sidebarWidth === 200 && compact.overflow <= 1 && compact.nameWidth > 0,
    "Reserve space for the Role name, summary and menu at the minimum sidebar width: " + JSON.stringify(compact));
  await sidebarResize.dblclick();
  await gridButton.waitFor();
  assert.ok(!await summary.isVisible(), "Restore the grid button and hide the summary at 260px or above");
  await rdRow.hover();
  await shot("inline-role-pills");
  step("Five instances fit in one sidebar row while the Role grid supports adding panes");

  const blocked = rdRow.locator(".instance-pill[data-activity='blocked']");
  await blocked.click();
  await page.mouse.move(0, 0);
  assert.ok(await blocked.evaluate(el => {
    const style = getComputedStyle(el);
    const amber = document.createElement("span").style;
    amber.backgroundColor = style.getPropertyValue("--amber-soft");
    return el.getAttribute("aria-current") === "true" && style.boxShadow.includes("inset") && style.backgroundColor === amber.backgroundColor;
  }), "Keep the selected inset stroke and amber background together on a blocked instance");
  await pills.first().hover();
  const normalHover = await pills.first().evaluate(el => getComputedStyle(el).backgroundColor);
  await blocked.hover();
  assert.ok(await blocked.evaluate((el, neutral) => getComputedStyle(el).backgroundColor !== neutral
    && getComputedStyle(el).boxShadow.includes("inset"), normalHover) && await usesColorToken(blocked, "color", "--activity-amber"),
    "Keep the amber highlight and selected inset stroke when hovering a blocked instance");
  await pills.nth(1).press("Tab");
  assert.ok(await blocked.evaluate(el => el.matches(":focus-visible") && getComputedStyle(el).outlineStyle !== "none"
    && Number(getComputedStyle(el).zIndex) > 0), "Paint the keyboard focus outline above the adjacent segments");
  step("Blocked selection keeps its amber hover, inset selection stroke and raised keyboard focus outline");

  await rdRow.getByTitle(/^rd · /).click();
  const rdSplit = page.getByRole("region", { name: "Pane rd", exact: true });
  await rdSplit.waitFor();
  await rdSplit.getByRole("tab", { name: "Handoff", exact: true }).click();
  const selectedPill = rdRow.locator(".instance-pill[aria-current]");
  assert.ok(await usesColorToken(selectedPill, "color", "--foreground")
    && await selectedPill.evaluate(button => getComputedStyle(button).fontWeight === "500"),
    "Highlight the selected instance with the foreground color and medium weight after hover leaves");
  await rdSplit.getByLabel("Change role for rd").selectOption("role:expert");
  await rdSplit.getByRole("button", { name: "Change role", exact: true }).click();
  const confirmRole = page.getByRole("dialog", { name: "Change role" });
  await confirmRole.getByText("Reassigning rd will stop its running CLI process.").waitFor();
  assert.ok(await inside(confirmRole), "Keep the entire confirmation visible");
  assert.equal(await confirmRole.getByRole("button", { name: "Cancel" }).evaluate(button => document.activeElement === button), true);
  await confirmRole.getByRole("button", { name: "Change role" }).click();
  await sidebar.getByTitle(/^expert · /).waitFor();
  assert.deepEqual(changes, [{ paneId: "pane:rd", roleId: "role:expert" }, { paneId: "pane:rd", roleId: "role:expert", confirmWorking: true }]);
  step("Instance Handoff tab changes role with working confirmation");

  await rdRow.getByTitle(/^rd2 · /).click();
  const rd2Split = page.getByRole("region", { name: "Pane rd2", exact: true });
  await rd2Split.waitFor();
  await rd2Split.getByRole("tab", { name: "Model", exact: true }).click();
  const resumeAuto = rd2Split.getByRole("button", { name: "Return to automatic", exact: true });
  await resumeAuto.waitFor();
  await resumeAuto.click();
  await resumeAuto.waitFor({ state: "detached" });
  step("Instance Model tab returns manual pane to automatic tier");

  await reviewer.click();
  const revSplit = page.getByRole("region", { name: "Pane reviewer", exact: true });
  await revSplit.waitFor();
  const instanceHeader = revSplit.locator(".view-subbar");
  for (const name of ["Role config", "+ Add"]) {
    const button = instanceHeader.getByRole("button", { name, exact: true });
    assert.ok(await inside(button, ".view-subbar"), name + " must fit within the instance header and viewport");
    await button.click({ trial: true });
  }
  assert.ok(await instanceHeader.locator("button").evaluateAll(buttons => {
    const rects = buttons.map(button => button.getBoundingClientRect());
    return rects.every((a, i) => rects.slice(i + 1).every(b =>
      a.right <= b.left + 1 || b.right <= a.left + 1 || a.bottom <= b.top + 1 || b.bottom <= a.top + 1));
  }), "Keep instance tabs and actions clear of each other");
  await checkRoleConfig(revSplit, "instance");
  await revSplit.getByRole("tab", { name: "Model", exact: true }).click();
  const moveBtn = revSplit.getByRole("button", { name: "Switch CLI Profile for reviewer", exact: true });
  await moveBtn.waitFor();
  assert.ok(await subbarFits(revSplit), "Keep the idle Pane name and profile on the same row");
  await page.mouse.move(0, 0);
  await checkProfileTrigger(moveBtn, "gemini-4-neon", "xhigh");
  await shot("role-profile");
  await moveBtn.click();
  const profileList = page.getByRole("listbox", { name: "Switch CLI Profile for reviewer" });
  const profileBox = (await profileList.boundingBox())!;
  assert.ok(profileBox.width >= Math.min(300, page.viewportSize()!.width - 16) && await inside(profileList),
    "Keep the profile picker wide enough for model details and entirely inside the viewport");
  const cards = profileList.locator(".combo-item-profile");
  assert.ok(await cards.evaluateAll(items => items.every(item => {
    const meta = item.querySelector<HTMLElement>(".combo-profile-meta")!;
    const metaText = meta.querySelector<HTMLElement>("span")!;
    const model = item.querySelector<HTMLElement>(".combo-profile-model")!;
    const text = model.querySelector<HTMLElement>(".model-id")!;
    return meta.getBoundingClientRect().bottom <= model.getBoundingClientRect().top
      && [meta, metaText, model, text].every(el => el.offsetHeight > 0 && el.offsetHeight <= 24 && el.scrollWidth <= el.clientWidth + 1);
  })), "Stack fully readable single-line machine metadata, model, and tier without ellipsis truncation or overflow");
  const chosenMeta = profileList.locator("[aria-selected='true'] .combo-profile-meta");
  const spare = profileList.getByRole("option", { name: /Spare Codex/ });
  const spareMeta = spare.locator(".combo-profile-meta");
  await page.mouse.move(0, 0);
  await shot("role-profile-open");
  assert.ok(await usesColorToken(chosenMeta, "color", "--muted-foreground"), "Brighten metadata on the selected profile");
  assert.ok(await usesColorToken(spareMeta, "color", "--dim-foreground"), "Use the dim foreground for idle profile metadata");
  await spare.hover();
  assert.ok(await usesColorToken(spareMeta, "color", "--muted-foreground"), "Brighten profile metadata on hover");
  step("Profile picker fits the viewport with two readable lines per option and brighter metadata on selection and hover");
  await spare.click();
  await revSplit.getByText(/Switching/).waitFor();
  move.finish();
  await revSplit.getByText(/Switching/).waitFor({ state: "detached" });
  await page.mouse.move(0, 0);
  await shot("flags-role-trigger");
  assert.equal(await moveBtn.locator(".flag-chip").count(), 1, "Show flags on the Role trigger after switching");
  assert.ok(await inside(moveBtn.locator(".flag-chip"), ".combo-trigger"));
  await checkFlagFocus(moveBtn, "trigger");
  assert.ok(await moveBtn.locator(".flag-chip").evaluate(el => el.clientWidth >= 30 && getComputedStyle(el).whiteSpace === "nowrap"));
  await checkUiBaseline(page, size + " Role profile trigger");
  await checkProfileTrigger(moveBtn, "gpt-6.3-astra", "ultra");
  assert.ok(await subbarFits(revSplit), "Keep the working Pane name and profile on the same row");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Instance Model tab overflows horizontally");
  if (size === "1440x900") {
    assert.ok(await revSplit.locator(".subbar-left strong").evaluate(el => el.scrollWidth <= el.clientWidth),
      "Let the profile shrink before shortening the Pane name beside the 308px Project sidebar");
  }
  await shot("pane-model-split");
  step("Role selects the spare Machine CLI Profile in its header");

  await expertChip.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await revSplit.waitFor({ state: "detached" });
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Closing split overflows horizontally");
  step("Split closes cleanly across all viewport widths");

  await reviewer.scrollIntoViewIfNeeded();
  const menu = page.getByRole("menu").filter({ has: page.getByRole("menuitem", { name: "Switch CLI Profile" }) });
  const destination = page.getByRole("menuitem", { name: /gpu-box-01 ·/ }).first();
  const submenu = page.getByRole("menu").filter({ has: destination });
  for (const viewportCorner of [false, true]) {
    await reviewer.focus();
    if (viewportCorner) {
      await reviewer.evaluate(row => {
        const rect = row.getBoundingClientRect();
        const sidebar = row.closest<HTMLElement>("aside")!;
        sidebar.style.translate = (innerWidth - rect.right - 4) + "px " + (innerHeight - rect.bottom - 4) + "px";
        sidebar.style.zIndex = "1";
      });
    }
    const rect = (await reviewer.boundingBox())!;
    await reviewer.click({ button: "right", position: { x: rect.width - 2, y: rect.height - 2 } });
    const moveItem = menu.getByRole("menuitem", { name: "Switch CLI Profile" });
    await moveItem.hover();
    await submenu.waitFor();
    assert.ok(await moveItem.evaluate(item => document.activeElement === item), "Hover must keep keyboard focus on Switch CLI Profile");
    await moveItem.click();
    await destination.waitFor();
    assert.ok(await destination.evaluate(item => document.activeElement === item), "Click must focus the first Profile in the open submenu");
    for (const popup of [menu, submenu]) {
      assert.ok(await inside(popup), "Tree menu overflows the viewport");
      assert.ok(await popup.evaluate(el => {
        const rect = el.getBoundingClientRect();
        return [rect.left + 8, rect.right - 8].every(x => [rect.top + 8, rect.bottom - 8].every(y =>
          el.contains(document.elementFromPoint(x, y))));
      }), "Tree menu is clipped or covered at an edge");
    }
    if (viewportCorner) {
      const rootRect = (await menu.boundingBox())!;
      const childRect = (await submenu.boundingBox())!;
      const opener = (await moveItem.boundingBox())!;
      assert.ok(rootRect.x + rootRect.width <= rect.x + rect.width && rootRect.y + rootRect.height <= rect.y + rect.height,
        "Tree menu must flip left and up at the lower-right corner");
      assert.ok(childRect.x + childRect.width <= opener.x + 1, "Move submenu must open left of its item");
      await shot("tree-menu-viewport-corner");
      await destination.click();
    } else {
      await page.keyboard.press("Escape");
    }
    await menu.waitFor({ state: "detached" });
  }
  step("Tree menu and CLI Profile submenu fit at the sidebar edge and flip at the viewport corner");
}

async function main() {
  await withLayoutBrowser(out, async browser => {
    for (const [width, height] of sizes) {
      const size = width + "x" + height;
      const fixture = stage();
      const { control } = fixture;
      const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
      page.setDefaultTimeout(8000);
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      const pipes = new Map<number, ReturnType<typeof control.open>>();
      let sending = Promise.resolve();
      const toPage = (fn: (values: never) => void, ...values: unknown[]) => {
        sending = sending.then(() => page.evaluate(fn, values as never)).catch(() => {});
      };
      await page.exposeFunction("openPipe", (id: number) => {
        pipes.set(id, control.open(
          bytes => toPage(([id, bytes]: [number, number[]]) => (window as any).pipes[id]?.receive(Uint8Array.from(bytes)), id, [...bytes]),
          detail => toPage(([id, detail]: [number, string]) => (window as any).pipes[id]?.ended(detail), id, detail)));
      });
      await page.exposeFunction("writeFrame", (id: number, bytes: number[]) => pipes.get(id)?.write(Uint8Array.from(bytes)));
      await page.exposeFunction("closePipe", (id: number) => { pipes.get(id)?.close(); pipes.delete(id); });
      await page.addInitScript(() => {
        const page = window as any;
        page.pipes = {};
        let next = 0;
        page.troupe = {
          readPreparation: async () => "",
          readManagerTerminal: async () => "",
          files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
          machines: {
            localHc: async () => ({ supported: true, version: "0.1.22" }),
            localName: async () => "Desktop",
            installLocalHc: async () => {},
            register: async () => ({ kind: "ready", id: "local" }),
            remove: async () => {},
            login: () => ({ write() {}, close() {} }),
          },
          panes: { attach(request: any, events: any) {
            setTimeout(() => { events.paint(request.cols, request.rows); events.data(new TextEncoder().encode("$ " + request.paneId + "\r\n"), performance.now()); }, 10);
            return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
          } },
          open(receive: unknown, ended: unknown) {
            const id = ++next;
            page.pipes[id] = { receive, ended };
            page.openPipe(id);
            return { write: (bytes: Uint8Array) => page.writeFrame(id, [...bytes]), close() { delete page.pipes[id]; page.closePipe(id); } };
          },
        };
      });
      await page.goto(pathToFileURL(join(client, "dist/index.html")).href);
      await check(page, size, fixture);
      await checkUiBaseline(page, size);
      assert.deepEqual(errors, []);
      await sending;
      await page.close();
    }
  });
}

main().catch(error => { console.error(error); process.exitCode = 1; });
