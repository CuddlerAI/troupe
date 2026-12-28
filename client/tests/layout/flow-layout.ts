import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import type { Locator, Page } from "playwright-core";
import type { CliProfile, Machine, Session } from "../../src/generated/contract";
import { RESIZE_KEY_LARGE_STEP } from "../../src/pane-resize";
import { FakeControl, FakeRpcError, type TranscriptRecord } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkBrandMark, checkSidebarFooter, checkUiBaseline, eachWindow, taskMenuItem, usesColorToken, withLayoutBrowser } from "./browser";
import { addProfile } from "./workspace-showcase";

const client = resolve(__dirname, "../../..");
const args = process.argv.slice(2);
const outAt = args.indexOf("--out");
const out = resolve(outAt >= 0 ? args.splice(outAt, 2)[1] : join(client, "dist/layout"));
const sizes = (args.length ? args : ["800x600", "1280x800", "1440x900"]).map(size => size.split("x").map(Number) as [number, number]);
const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
const screen = Array.from({ length: 55 }, (_, line) => "$ line " + (line + 1)).join("\r\n") + "\r\n● Which next?\r\n❯ 1. Fix build\r\n  2. Write docs\r\n\r\nEnter select · Esc cancel";

async function checkComboboxNotClipped(page: Page, trigger: Locator, whenOpen?: (menu: Locator) => Promise<void>) {
  await trigger.scrollIntoViewIfNeeded();
  await trigger.click();
  const popover = page.locator(".combo-popover");
  await popover.waitFor();
  assert.equal(await popover.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag",
    "Set -webkit-app-region: no-drag on .combo-popover so the title bar cannot intercept the model menu.");
  const ok = await popover.evaluate(el => {
    const rect = el.getBoundingClientRect();
    if (rect.height < 40 || rect.width < 120) return false;
    let visibleTop = Math.max(0, rect.top);
    let visibleBottom = Math.min(window.innerHeight, rect.bottom);
    let visibleLeft = Math.max(0, rect.left);
    let visibleRight = Math.min(window.innerWidth, rect.right);
    for (let parent = el.parentElement; parent && parent !== document.documentElement; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      if (/(hidden|clip|auto|scroll)/.test(style.overflow + " " + style.overflowY + " " + style.overflowX)) {
        const pr = parent.getBoundingClientRect();
        visibleTop = Math.max(visibleTop, pr.top);
        visibleBottom = Math.min(visibleBottom, pr.bottom);
        visibleLeft = Math.max(visibleLeft, pr.left);
        visibleRight = Math.min(visibleRight, pr.right);
      }
      if (parent.matches("dialog[open]")) break;
    }
    const visibleHeight = Math.max(0, visibleBottom - visibleTop);
    const visibleWidth = Math.max(0, visibleRight - visibleLeft);
    return visibleHeight >= rect.height - 2 && visibleWidth >= rect.width - 2;
  });
  assert.ok(ok, "ModelCombobox popover clipped by ancestor overflow; remove overflow:hidden or render popover in a portal");
  await whenOpen?.(popover);
  await checkUiBaseline(page, `${page.viewportSize()!.width}px ${await popover.getAttribute("aria-label")}`);
  await page.keyboard.press("Escape");
  await popover.waitFor({ state: "detached" });
}

async function checkComposerContrast(composer: Locator) {
  const minimum = await composer.evaluate(box => {
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    function paint(color: string) {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, channel => {
        const value = channel / 255;
        return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    const parts = box.querySelectorAll(".composer-send, .composer-plus, .composer-queue-hint kbd, .model-id, .tier-chip, .machine-name, .combo-caret");
    return Math.min(...[...parts].filter(node => node.getClientRects().length).map(node => {
      paint(getComputedStyle(box).backgroundColor);
      const trigger = node.closest(".combo-trigger");
      if (trigger) paint(getComputedStyle(trigger).backgroundColor);
      const style = getComputedStyle(node);
      if (style.opacity !== "1") return 0;
      const background = paint(style.backgroundColor);
      const foreground = paint(style.color);
      return (Math.max(foreground, background) + 0.05) / (Math.min(foreground, background) + 0.05);
    }));
  });
  assert.ok(minimum >= 4.5, `Keep composer labels and controls at 4.5:1 contrast or higher (measured ${minimum}:1).`);
  return minimum;
}

async function checkComposerRow(composer: Locator) {
  const layout = await composer.evaluate(el => {
    const box = el.getBoundingClientRect();
    const foot = el.querySelector(".composer-foot")!.getBoundingClientRect();
    const [attach, trigger, action] = [".composer-plus", ".combo-trigger", ".composer-send"].map(selector => el.querySelector(selector)!);
    const [plus, combo, send] = [attach, trigger, action].map(node => node.getBoundingClientRect());
    const model = trigger.querySelector(".model-id")!;
    const tier = trigger.querySelector(".tier-chip")!;
    const machine = trigger.querySelector(".machine-name")!;
    const center = (rect: DOMRect) => rect.top + rect.height / 2;
    const status = el.querySelector(".manager-status");
    const statusRect = status?.getBoundingClientRect();
    const inline = statusRect && statusRect.top < send.bottom;
    return {
      inViewport: [box, plus, combo, send].every(rect => rect.top >= 0 && rect.bottom <= innerHeight && rect.left >= 0 && rect.right <= innerWidth),
      inlineStatusWidth: inline ? statusRect.width : null,
      statusRow: !statusRect || inline || Math.abs(statusRect.width - foot.width) <= 1,
      statusFits: !status || !statusRect || (status.scrollWidth <= status.clientWidth + 1 && statusRect.right <= box.right && statusRect.left >= box.left
        && (!inline || (statusRect.left >= plus.right && statusRect.right <= combo.left))),
      controlsFit: [plus, combo, send].every(rect => rect.width > 0 && rect.left >= box.left && rect.right <= box.right
        && rect.top >= box.top && rect.bottom <= box.bottom && Math.abs(center(rect) - center(send)) <= 1)
        && plus.right < combo.left && Math.abs(send.left - combo.right - 8) <= 1 && Math.abs(send.right - foot.right) <= 1,
      buttonsFit: plus.width === 28 && plus.height === 28 && send.width === 30 && send.height === 30
        && [attach, action].every(node => getComputedStyle(node).borderRadius === "8px"),
      pickerFits: combo.width <= 340 && combo.height === 28 && trigger.scrollWidth <= trigger.clientWidth + 1
        && (foot.width <= 264 ? model.clientWidth >= 48 && !tier.getClientRects().length
          : [model, tier].every(node => node.clientWidth > 0 && node.scrollWidth <= node.clientWidth + 1)),
      machineFits: foot.width <= 560 ? !machine.getClientRects().length : machine.clientWidth > 0 && machine.scrollWidth <= machine.clientWidth + 1,
    };
  });
  assert.ok(layout.inViewport, "Keep .composer-box and its controls inside the viewport by wrapping the status below the controls when space is limited.");
  assert.ok(layout.inlineStatusWidth === null || layout.inlineStatusWidth >= 120,
    `Wrap .manager-status onto its own row whenever inline space is below 120px (measured ${layout.inlineStatusWidth}px).`);
  assert.ok(layout.statusRow, "Give the Manager status the full row when it wraps below the controls.");
  assert.ok(layout.statusFits && layout.controlsFit, "Keep Attach and the status on the left, align the model picker 8px before Send at the right edge, and fit all controls on the same row inside the composer.");
  assert.ok(layout.buttonsFit, "Use a 28px Attach button and a 30px action button, both with 8px corners.");
  assert.ok(layout.pickerFits, "Fit the model and tier inside the 28px trigger. At 264px or less, hide the tier and leave the model at least 48px.");
  assert.ok(layout.machineFits, "Show the full Machine on wide composers and hide it at 560px or below before truncating the model.");
}

async function checkComposerPicker(page: Page, model: Locator, scenario: ReturnType<typeof sessionScenario>, size: string) {
  assert.equal(await model.locator(".host-chip, .dot").count(), 0, "Omit the host chip and online dot from the collapsed CLI Profile.");
  assert.equal(await model.locator(".model-id").textContent(), "gemini-4-neon");
  assert.equal(await model.locator(".tier-chip").textContent(), "xhigh");
  const width = await model.evaluate(el => el.getBoundingClientRect().width);
  const colors = () => model.evaluate(el => [getComputedStyle(el).backgroundColor, getComputedStyle(el).borderColor]);
  const transparent = "rgba(0, 0, 0, 0)";
  const hover = await model.evaluate(() => {
    const style = document.createElement("span").style;
    style.backgroundColor = getComputedStyle(document.documentElement).getPropertyValue("--hover-soft");
    return style.backgroundColor;
  });
  assert.deepEqual(await colors(), [transparent, transparent], "Remove visible fill and border from the resting composer picker.");
  assert.ok(await usesColorToken(model.locator(".model-id"), "color", "--foreground"));
  assert.ok(await usesColorToken(model.locator(".tier-chip"), "color", "--muted-foreground"));
  assert.equal(await model.locator(".tier-chip").evaluate(el => getComputedStyle(el).borderTopWidth), "0px");
  if (await model.locator(".machine-name").isVisible()) {
    assert.ok(await usesColorToken(model.locator(".machine-name"), "color", "--dim-foreground"));
  }
  await model.hover();
  assert.deepEqual(await colors(), [hover, transparent]);
  await checkComboboxNotClipped(page, model, async menu => {
    await page.mouse.move(0, 0);
    assert.deepEqual(await colors(), [hover, transparent], "Keep the open picker highlighted after the pointer leaves.");
    assert.ok(await menu.locator(".combo-profile-main .dot-green").isVisible());
    assert.ok(await menu.locator(".combo-profile-main [aria-label='offline']").isVisible());
    const right = await model.evaluate(el => el.getBoundingClientRect().right);
    assert.ok(await menu.evaluate((el, right) => {
      const rect = el.getBoundingClientRect();
      return Math.abs(rect.right - Math.max(8 + rect.width, Math.min(right, innerWidth - 8))) <= 1;
    }, right), "Align the menu's right edge to the composer model picker unless the 8px viewport gutter requires shifting it.");
    await page.screenshot({ path: join(out, "composer-model-open-" + size + ".png") });
  });
  scenario.update({ currentProfileId: "cli-profile:demo2", managerTerminal: { machineId: "machine:laptop", hcTerminalId: "laptop/m1" },
    contextUsage: { usedTokens: 80000, contextWindow: 100000, updatedAt: new Date().toISOString() } });
  await model.locator("[aria-label='offline'] + .model-id").waitFor();
  assert.ok(await model.evaluate(el => el.getBoundingClientRect().width) < width, "Shrink the trigger when switching to a shorter model.");
  const usage = page.locator(".composer-context-usage");
  assert.ok(await usage.evaluate(el => el.nextElementSibling?.matches(".composer-combo") && getComputedStyle(el, "::after").width === "1px"),
    "Draw the usage divider with CSS and keep the model picker adjacent.");
  scenario.update({ currentProfileId: "cli-profile:dev", managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" }, contextUsage: null });
  await model.locator(".model-id", { hasText: "gemini-4-neon" }).waitFor();
}

function publishComposerProfile(control: FakeControl, long = false) {
  const name = long ? "gpu-box-01-prod-01-accelerator-remote-machine" : "gpu-box-01";
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:primary", config: { name, canSleep: false }, address: { kind: "ssh", host: "primary" },
    connection: "online", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
    id: "cli-profile:dev", config: { machineId: "machine:primary", flags: [], ...(long
      ? { name: "Sonnet", cli: "claude", model: "claude-sonnet-4-5-20250929", reasoning: "xhigh" }
      : { name: "Gemini", cli: "agy", model: "gemini-4-neon-xhigh" }) },
  } } } });
}

async function checkComposerStatusWidths(page: Page, scenario: ReturnType<typeof sessionScenario>) {
  const composer = page.locator(".composer-box");
  const input = page.getByLabel("Message to Manager");
  const usage = composer.locator(".composer-context-usage");
  const status = composer.getByText("Manager stopped", { exact: true });
  publishComposerProfile(scenario.control, true);
  await composer.locator(".model-id", { hasText: "claude-sonnet-4-5-20250929" }).waitFor();
  for (const stash of [false, true]) {
    if (stash) {
      for (const draft of ["First draft", "Second draft"]) {
        await input.fill(draft);
        await input.press("ControlOrMeta+s");
      }
      await composer.getByRole("button", { name: "Stash (2)" }).waitFor();
    }
    for (const withUsage of [false, true]) {
      scenario.update({ conversationState: { kind: "stopped" }, contextUsage: withUsage
        ? { usedTokens: 80000, contextWindow: 100000, updatedAt: new Date().toISOString() } : null });
      await status.waitFor();
      await usage.waitFor({ state: withUsage ? "visible" : "detached" });
      const samples = await composer.evaluate((box: HTMLElement) => {
        const foot = box.querySelector(".composer-foot")!;
        const right = foot.querySelector(".composer-foot-right")!;
        const first = [...right.children].find(node => node.getClientRects().length)!;
        const status = foot.querySelector(".manager-status")!;
        const trigger = foot.querySelector(".combo-trigger")!;
        const model = foot.querySelector(".model-id")!;
        const machine = foot.querySelector(".machine-name")!;
        const samples = [];
        for (let width = 460; width <= 700; width++) {
          box.style.width = width + "px";
          const row = foot.getBoundingClientRect();
          const group = right.getBoundingClientRect();
          const label = status.getBoundingClientRect();
          samples.push({
            width: box.getBoundingClientRect().width, content: row.width, gap: first.getBoundingClientRect().left - group.left,
            statusWidth: label.width, inlineStatusWidth: label.top < group.bottom ? label.width : null,
            fullRow: Math.abs(label.width - row.width) <= 1 && Math.abs(label.left - row.left) <= 1,
            modelFits: trigger.getBoundingClientRect().width <= 340 && model.clientWidth + 1 >= model.scrollWidth,
            machineClipped: machine.clientWidth > 0 && machine.scrollWidth > machine.clientWidth,
          });
        }
        box.style.removeProperty("width");
        return samples;
      });
      for (const { width, content, gap, statusWidth, inlineStatusWidth, fullRow, modelFits, machineClipped } of samples) {
        const context = `Composer ${width}px (content ${content}px, usage=${withUsage}, stash=${stash})`;
        assert.ok(Math.abs(gap) <= 1, `${context}: right group gap ${gap}px. Check .composer-combo max-width and status wrap thresholds.`);
        assert.ok(inlineStatusWidth === null ? fullRow : inlineStatusWidth >= 120,
          `${context}: status width ${statusWidth}px. Check .composer-combo max-width and wrap .manager-status onto a full row below 120px.`);
        if (content > 560) assert.ok(modelFits && machineClipped, `${context}: cap the trigger at 340px and truncate the Machine before the model.`);
      }
      for (const width of [470, 562, 700]) assert.ok(samples.some(sample => sample.width === width), `Exercise a ${width}px composer.`);
      const maxGap = Math.max(...samples.map(sample => Math.abs(sample.gap)));
      const inline = samples.flatMap(sample => sample.inlineStatusWidth ?? []);
      const minimum = inline.length ? Math.min(...inline) + "px" : "full row";
      console.log(`1280x800 passed ${samples.length} composer widths 460–700px including 470/562/700px, usage=${withUsage}, stash=${stash}, max gap=${maxGap}px, minimum inline status=${minimum}`);
    }
    scenario.update({ conversationState: { kind: "ready" }, contextUsage: null });
    await status.waitFor({ state: "detached" });
  }
  await input.press("ControlOrMeta+s");
  await input.press("Enter");
  await input.fill("");
  await input.press("ControlOrMeta+s");
  await input.fill("");
  await composer.locator(".stash-badge").waitFor({ state: "detached" });
  scenario.update({ currentProfileId: "cli-profile:missing" });
  await composer.locator(".combo-trigger > .machine-name").waitFor();
  assert.ok(await composer.locator(".combo-trigger").evaluate(el => {
    const style = getComputedStyle(el);
    return style.overflowX === "hidden" && style.fontSize === style.getPropertyValue("--text-sm").trim();
  }), "Clip the Machine fallback and use --text-sm when the active CLI Profile is missing.");
  publishComposerProfile(scenario.control);
  scenario.update({ currentProfileId: "cli-profile:dev" });
  await composer.locator(".model-id", { hasText: "gemini-4-neon" }).waitFor();
}

async function checkStepPanel(panel: Locator, overflowing = false) {
  assert.ok(await panel.evaluate((el, overflowing) => {
    const bounds = el.getBoundingClientRect();
    if (bounds.height <= 0 || bounds.height > Math.min(320, innerHeight * 0.45) + 1
      || el.scrollWidth > el.clientWidth + 1 || bounds.left < 0 || bounds.right > innerWidth + 1) return false;
    if (!overflowing) return true;
    const oldTop = el.scrollTop;
    el.scrollTop = el.scrollHeight;
    const scrolls = el.scrollTop > 0 && ["auto", "scroll"].includes(getComputedStyle(el).overflowY);
    el.scrollTop = oldTop;
    return scrolls;
  }, overflowing), "Keep the step list within min(320px, 45vh), wrap long details and let excess steps scroll inside the panel.");
}

async function checkSuggestionBounds(menu: Locator) {
  assert.ok(await menu.evaluate(el => {
    const bounds = el.getBoundingClientRect();
    const input = document.querySelector(".composer-box")!.getBoundingClientRect();
    const points = [
      [bounds.left + 8, bounds.top + 8], [bounds.right - 8, bounds.top + 8],
      [bounds.left + 8, bounds.bottom - 8], [bounds.right - 8, bounds.bottom - 8],
    ];
    return bounds.width > 0 && bounds.height > 0 && bounds.top >= 0 && bounds.bottom <= input.top + 1
      && bounds.left >= Math.max(0, input.left) - 1 && bounds.right <= Math.min(innerWidth, input.right) + 1
      && el.scrollWidth <= el.clientWidth + 1
      && points.every(([x, y]) => el.contains(document.elementFromPoint(x, y)));
  }), "Keep every corner of the suggestions above the composer, inside the viewport and clear of clipping or overlays.");
  assert.equal(await menu.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag",
    "Set -webkit-app-region: no-drag on the suggestions so the desktop title bar cannot intercept clicks.");
}

async function checkJumpPosition(jump: Locator) {
  assert.ok(await jump.evaluate(el => {
    const box = el.getBoundingClientRect();
    const view = document.querySelector(".conversation-scroll")!;
    const chat = view.getBoundingClientRect();
    const composer = document.querySelector(".composer-box")!.getBoundingClientRect();
    const x = box.left + box.width / 2;
    const y = box.top + box.height / 2;
    const overlaps = (rect: DOMRect) => Math.max(rect.left, box.left, chat.left) < Math.min(rect.right, box.right, chat.right)
      && Math.max(rect.top, box.top, chat.top) < Math.min(rect.bottom, box.bottom, chat.bottom);
    return box.width > 0 && box.height > 0 && Math.abs(x - (chat.left + chat.width / 2)) <= 2
      && box.top >= chat.top && box.bottom <= composer.top && box.bottom <= innerHeight
      && el.contains(document.elementFromPoint(x, y))
      && [...view.querySelectorAll("button")].every(action => !overlaps(action.getBoundingClientRect()));
  }), "Center Jump to latest on the conversation column and keep it clickable without covering the composer or message actions.");
}

async function checkModelTierRow(parent: Locator) {
  const row = parent.locator(".model-row").filter({ hasText: "gpt-5.4" });
  await row.getByRole("img", { name: "Verified", exact: true }).waitFor();
  await row.getByText("142ms", { exact: true }).waitFor();
  const tiers = row.locator("button[aria-pressed]");
  assert.deepEqual(await tiers.allTextContents(), ["low", "medium", "high", "xhigh", "max", "ultra"]);
  assert.ok(await row.getByRole("group").evaluate(strip => strip.scrollWidth <= strip.clientWidth + 1),
    "All six reasoning tiers must fit without horizontal scrolling");
  await row.scrollIntoViewIfNeeded();
  assert.ok(await row.evaluate(el => {
    const bounds = el.getBoundingClientRect();
    const parts = Array.from(el.querySelectorAll("label, button, .verify-ok"), part => part.getBoundingClientRect());
    if (innerWidth <= 960) {
      return el.scrollWidth <= el.clientWidth + 1 && parts.every((part, i) => part.width > 0
        && part.left >= bounds.left && part.right <= bounds.right + 1 && part.bottom <= bounds.bottom
        && parts.slice(0, i).every(prev => prev.bottom <= part.top || part.bottom <= prev.top || prev.right <= part.left || part.right <= prev.left));
    }
    const middle = bounds.top + bounds.height / 2;
    return bounds.left >= 0 && bounds.right <= innerWidth && el.scrollWidth <= el.clientWidth + 1
      && parts.every((part, i) => part.width > 0 && part.top < middle && part.bottom > middle
        && part.left >= (i ? parts[i - 1].right : bounds.left) - 1 && part.right <= bounds.right + 1);
  }), "Keep the model label, six tier buttons, verification and Retest inside the row and on one line above 960px");
}


async function checkFlaggedProfile(page: Page, size: string, control: FakeControl, machine: Machine, settings: Locator) {
  const shot = (name: string) => page.screenshot({ path: join(out, name + "-" + size + ".png"), animations: "disabled" });
  const health = machine.cliHealth[0];
  const model = health.models![0].model;
  const extra = "--label " + "long-argument-".repeat(12);
  const saved = new Map<string, CliProfile>();
  let index = 0;
  const upsert = (value: CliProfile) => {
    saved.set(value.id, value);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value } } });
    return value;
  };
  const remove = (id: string) => {
    saved.delete(id);
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "cliProfile", id } } });
    return null;
  };
  control.handle("cliProfile.list", () => [...saved.values()]);
  control.handle("cliProfile.create", config => upsert({ id: "cli:flagged-" + ++index, config }));
  control.handle("cliProfile.update", upsert);
  control.handle("cliProfile.delete", ({ id }) => remove(id));
  const rows = settings.locator(".model-row");
  assert.equal(await settings.getByText("~/.codex: acme-lab, qa").count(), 1, "Show detected Codex profiles in the CLI heading");
  if (size !== "800x600") {
    const positions = await rows.locator(".model-tiers").evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().left));
    assert.equal(positions.length, 2);
    assert.equal(positions[0], positions[1], "Align reasoning columns for short and long model IDs");
  }
  const editor = page.locator("dialog.cli-profile-editor[open]");
  const flags = editor.getByLabel("Launch flags", { exact: true });
  const name = editor.getByLabel("Short label", { exact: true });
  const submit = editor.locator("[type=submit]");
  const aligned = async () => {
    const headings = await editor.evaluate(dialog => {
      const style = (el: Element) => {
        const { fontSize, fontWeight, color } = getComputedStyle(el);
        return { fontSize, fontWeight, color };
      };
      return {
        label: style(dialog.querySelector(".field-label > label")!),
        groups: [...dialog.querySelectorAll(".field-label > span:first-child")].map(style),
      };
    });
    assert.deepEqual(headings.groups, [headings.label, headings.label],
      "Match Thinking levels and Codex profile headings to .field label in font size, weight and color");
    assert.ok(await editor.evaluate(dialog => {
      const [model, label] = [...dialog.querySelectorAll(".grid-2 .input")].map(el => el.getBoundingClientRect());
      const [left, right] = [...dialog.querySelectorAll(".grid-2 label")].map(el => el.getBoundingClientRect());
      const toggle = dialog.querySelector(".field-label button")!;
      const text = document.createRange();
      text.selectNodeContents(toggle);
      return model.y === label.y && model.height === label.height && left.y === right.y && !toggle.closest("label")
        && Math.abs(text.getBoundingClientRect().right - model.right) <= 1
        && [...dialog.querySelectorAll(".modal-body, .grid-2, .command-preview, .command-preview pre, .btn")]
          .every(el => el.scrollWidth <= el.clientWidth + 1);
    }), "Keep labels and controls aligned to 0px, with Custom ID outside the label and flush right");
  };
  await settings.getByRole("button", { name: "Add with flags" }).click();
  await editor.waitFor();
  await aligned();
  assert.equal(await flags.inputValue(), "", "Do not preselect a scanned account");
  await editor.getByRole("button", { name: "-p acme-lab" }).click();
  assert.equal(await flags.inputValue(), "-p acme-lab");
  await shot("flags-form");
  await editor.getByRole("button", { name: "None" }).click();
  assert.equal(await flags.inputValue(), "");
  await submit.click();
  assert.equal(await editor.locator(".profile-errors:focus a").count(), 1,
    "Block empty flags and focus the error summary instead of creating a hidden default");
  assert.equal(saved.size, 0);
  await aligned();
  await checkUiBaseline(page, size + " empty launch flags");
  await shot("flags-empty");
  await flags.fill('-p ""');
  await editor.getByRole("button", { name: "-p acme-lab" }).click();
  assert.equal(await flags.inputValue(), "-p acme-lab", "Replace the quoted empty profile value along with -p");
  assert.equal(await editor.locator(".profile-errors, .field-error").count(), 0);
  await editor.getByRole("button", { name: "Custom ID" }).click();
  await aligned();
  await editor.getByLabel("Model", { exact: true }).fill(" ");
  await flags.fill("-p qa --profile=acme-lab");
  assert.equal(await flags.getAttribute("aria-invalid"), "true");
  await submit.click();
  const summary = editor.locator('[role=alert][tabindex="-1"]');
  assert.ok(await summary.evaluate(el => el === document.activeElement));
  assert.equal(await summary.locator("a").count(), 2);
  assert.ok(await flags.evaluate(el => el.getAttribute("aria-describedby")?.split(" ").some(id => document.getElementById(id)?.matches(".field-error"))));
  assert.equal(saved.size, 0, "Do not submit invalid profiles");
  await aligned();
  await checkUiBaseline(page, size + " invalid flags");
  await shot("flags-error");
  await summary.locator("a").last().click();
  assert.ok(await flags.evaluate(el => el === document.activeElement));
  await editor.getByRole("button", { name: "Pick discovered" }).click();
  await editor.getByLabel("Model", { exact: true }).selectOption(model);
  const levels = editor.getByRole("group", { name: "Thinking levels", exact: true });
  await levels.getByText("ultra").click();
  await levels.getByText("xhigh").click();
  assert.equal(await submit.innerText(), "Add (3)");
  await flags.fill('--label "two words"');
  await editor.getByRole("button", { name: "-p acme-lab" }).click();
  assert.equal(await name.inputValue(), "");
  await name.fill("Work account");
  await flags.fill("-p acme-lab " + extra);
  assert.equal(await name.inputValue(), "Work account");
  assert.match(await editor.innerText(), /acme-lab\.config\.toml/);
  await aligned();
  await levels.scrollIntoViewIfNeeded();
  await shot("flags-levels");
  const command = editor.locator(".command-preview");
  assert.deepEqual(await command.locator(".model-tier").allTextContents(), ["high", "xhigh", "ultra"],
    "Order preview tabs by thinking level regardless of selection order");
  await command.getByText("ultra", { exact: true }).click();
  assert.match(await command.locator("pre").innerText(), /model_reasoning_effort="ultra"/);
  await command.getByText("high", { exact: true }).click();
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
      writeText: async (text: string) => document.body.dataset.copied = text,
    } });
  });
  await command.scrollIntoViewIfNeeded();
  assert.ok(await command.evaluate(el => {
    const copy = el.querySelector("button")!.getBoundingClientRect();
    const header = el.firstElementChild!.getBoundingClientRect();
    const title = el.querySelector("strong")!.getBoundingClientRect();
    return header.right - copy.right <= 12 && copy.right <= header.right && copy.top - header.top < 10
      && title.top < copy.bottom && title.bottom > copy.top && copy.height <= header.height;
  }), "Keep Copy pinned at the top right of the command");
  await aligned();
  await checkUiBaseline(page, size + " flags editor");
  await command.getByRole("button", { name: "Copy" }).click();
  assert.equal(await page.locator("body").getAttribute("data-copied"), await command.locator("pre").innerText());
  await page.evaluate(() => {
    delete document.body.dataset.copied;
    Reflect.deleteProperty(navigator, "clipboard");
  });
  await shot("flags-editor");
  const preview = await command.locator("pre").innerText();
  assert.ok(preview.includes(extra) && preview.includes("-m " + model) && preview.includes("model_reasoning_effort"));
  await submit.click();
  await editor.waitFor({ state: "detached" });
  const variant = settings.locator(".variant-subrow");
  await variant.waitFor();
  assert.equal(saved.size, 3);
  const profile = (): CliProfile => saved.get("cli:flagged-1")!;
  assert.deepEqual(await variant.locator(".model-tier").allTextContents(), ["default", "low", "medium", "high", "xhigh", "max", "ultra"]);
  assert.ok(await variant.evaluate(row => {
    const parent = row.previousElementSibling!;
    const chips = [...row.querySelectorAll(".model-tier")];
    const first = chips[0].getBoundingClientRect();
    const column = (node: Element) => node.querySelector(".model-tiers")!.getBoundingClientRect().left;
    return [parent, row, row.querySelector(".model-tiers")!, ...chips].every(el => el.scrollWidth <= el.clientWidth + 1)
      && (innerWidth <= 960 || (column(parent) === column(row) && chips.every(chip => {
        const rect = chip.getBoundingClientRect();
        return rect.top === first.top && rect.height === first.height;
      })));
  }), "Align parent and child level columns to 0px, keep all seven chips on a single desktop line and wrap without overflow at 800px");
  assert.deepEqual(profile().config.flags, ["-p", "acme-lab", ...extra.split(" ")]);
  assert.equal(profile().config.machineId, machine.id);
  assert.ok(await variant.evaluate(row => {
    const chip = row.querySelector(".flag-chip")!;
    return getComputedStyle(chip).whiteSpace === "nowrap" && chip.scrollWidth > chip.clientWidth
      && chip.getAttribute("title")?.includes("long-argument") && chip.clientWidth >= 70
      && [row, ...row.querySelectorAll(".btn, .model-tier, .variant-name")].every(el => el.scrollWidth <= el.clientWidth + 1);
  }), "Ellipsize only the long argument chip and keep the short label and all actions legible");
  const chip = variant.locator(".flag-chip");
  await chip.press("Enter");
  assert.equal(await chip.getAttribute("aria-expanded"), "true");
  await variant.getByText("ultra", { exact: true }).last().click();
  assert.match(await variant.locator("pre").innerText(), /model_reasoning_effort="ultra"/);
  await variant.locator(".command-context").getByText("high", { exact: true }).click();
  assert.equal(await variant.locator("pre").innerText(), preview);
  await variant.scrollIntoViewIfNeeded();
  await checkUiBaseline(page, size + " flagged variant");
  await shot("flags-expanded");
  await chip.press("Space");
  assert.equal(await chip.getAttribute("aria-expanded"), "false");
  await variant.getByRole("button", { name: "Edit" }).click();
  assert.equal(await levels.locator('[aria-pressed="true"]').count(), 3);
  assert.equal(await name.inputValue(), "Work account");
  await levels.getByText("profile default").click();
  assert.equal(await submit.innerText(), "Save changes (4)");
  await editor.getByRole("button", { name: "-p qa" }).click();
  await submit.click();
  await editor.waitFor({ state: "detached" });
  assert.equal(await variant.locator(".model-tier[aria-pressed=true]").count(), 4);
  assert.equal(profile().config.reasoning, "high");
  assert.equal(saved.get("cli:flagged-4")?.config.reasoning, null);
  assert.deepEqual(profile().config.flags.slice(0, 2), ["-p", "qa"]);
  await variant.getByRole("button", { name: "Test" }).click();
  await variant.locator(".verify-ok").waitFor();
  assert.equal(await rows.locator(".verify-ok").count(), 0);
  await variant.scrollIntoViewIfNeeded();
  await checkUiBaseline(page, size + " grouped variants");
  await shot("flags-rows");
  await rows.last().getByRole("button", { name: "Flags", exact: true }).click();
  assert.equal(await editor.getByLabel("Model", { exact: true }).inputValue(), "gpt-short");
  await page.keyboard.press("Escape");
  await editor.waitFor({ state: "detached" });
  for (const id of saved.keys()) remove(id);
  await variant.waitFor({ state: "detached" });
  console.log(size + " passed grouped CLI Profiles, seven levels, aligned editor, matching field labels, ordered previews, Copy and validation");
}

async function checkMachineSync(page: Page, size: string, control: FakeControl) {
  const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  if (size === "800x600") {
    await resize.press("Home");
    assert.equal(await page.locator("aside.sidebar").evaluate(el => el.getBoundingClientRect().width), 200);
  }
  await page.locator(".toast-item").waitFor({ state: "hidden" });
  const name = "build-machine-eastasia-production-batch-inference-accelerator-" + "a".repeat(32);
  const expected = control.controlVersion + "+" + control.buildCommit + ".dev." + control.contractVersion.slice(7);
  const old = "1.1.0-preview.20261215.linux.aarch64.release-candidate.1476+0123456789ab.dev.0000000000000000";
  const message = "trp upgrade failed: could not download trp-aarch64-unknown-linux-musl. Retry the Machine check.";
  const base: Machine = {
    id: "machine:relay", hcMachineId: "relay", config: { name, canSleep: true }, address: { kind: "ssh", host: "build-east" },
    hcVersion: "0.1.22", hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online",
    trpVersion: expected, trpManaged: true, toolHealth: [],
    cliHealth: [{ cli: "codex", version: "0.170.0", versionStatus: "supported", login: "loggedIn",
      profiles: ["acme-lab", "qa"], models: [{ model: "gpt-experimental-extended-context-2026-12-15-" + "0123456789ab".repeat(4), levels: ["low", "medium", "high", "xhigh", "max", "ultra"] },
        { model: "gpt-short", levels: ["low", "high"] }] }],
  };
  const settings = page.getByLabel("Settings: Machines & Models");
  for (const [state, value, text] of [
    ["aligned", base, "trp " + control.controlVersion],
    ["pending", { ...base, trpVersion: old, connection: "offline" }, "Syncs on reconnect"],
    ["failed", { ...base, trpVersion: old, setup: { kind: "failed", message } }, "Sync failed"],
  ] as const) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value } } });
    if (state === "aligned") await settings.getByRole("tab", { name }).click();
    const status = settings.locator(".machine-trp");
    await status.filter({ hasText: text }).waitFor();
    assert.equal(await status.getAttribute("title"), value.trpVersion);
    if (state === "failed") {
      await settings.getByText(message, { exact: true }).waitFor();
      for (const name of ["Retry", "Upload from this computer & retry"])
        await settings.getByRole("button", { name, exact: true }).click({ trial: true });
    }
    const overflow = await settings.evaluate(el => {
      const nodes = el.querySelectorAll<HTMLElement>(".machines-models, .host-bar, .host-tab, .host-actions, .section-label, .section-meta, .machine-identity, .setup-banner, .settings-row, .model-id, button");
      return [...nodes].filter(node => {
        const rect = node.getBoundingClientRect();
        return rect.width && (node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1
          || rect.left < 0 || rect.right > innerWidth + 1);
      }).map(node => node.className);
    });
    assert.deepEqual(overflow, [], "Let long Machine, trp and model names wrap and keep actions fully visible.");
    await checkUiBaseline(page, size + " Machines " + state);
    await page.screenshot({ path: join(out, "machines-" + state + "-" + size + ".png"), animations: "disabled" });
    if (state === "aligned") await checkFlaggedProfile(page, size, control, base, settings);
  }
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machine", id: base.id } } });
  if (size === "800x600") await resize.press("Enter");
  console.log(size + " passed Machine trp alignment, pending sync and download retry with long names");
}

async function checkOnboarding(page: Page, size: string, control: FakeControl) {
  control.handle("machine.testModel", () => ({ ok: true, latencyMs: 142, detail: null }));
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:demo", config: { name: "dev-box", canSleep: false, profileId: null }, address: { kind: "ssh", host: "dev-box" },
    hcMachineId: "dev", hcVersion: "0.1.22", hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online",
    cliHealth: [{ cli: "codex", version: "0.170.0", versionStatus: "supported", login: "loggedIn",
      models: [{ model: "gpt-5.4", levels: ["low", "medium", "high", "xhigh", "max", "ultra"] }] }], toolHealth: [],
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:laptop", config: { name: "Travel laptop", canSleep: true }, address: { kind: "desktop", clientId: "travel" },
    hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "offline", cliHealth: [], toolHealth: [],
  } } } });
  const profiles: CliProfile[] = [
    { id: "cli-profile:dev", config: { name: "dev-box · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:demo" } },
    { id: "cli-profile:demo2", config: { name: "Travel laptop · opus · high", cli: "claude", model: "opus", reasoning: "high", flags: [], machineId: "machine:laptop" } },
  ];
  control.handle("cliProfile.list", () => profiles);
  for (const value of profiles) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value } } });
  }
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: {
    id: "role:demo-rd", config: { name: "RD", instructions: "Implement code", writesCode: true },
  } } } });
  const dialog = page.locator("dialog.ob-dialog[open]");
  await dialog.waitFor();
  await dialog.getByRole("button", { name: "Step 1: Machines & Models", exact: true }).click();
  await dialog.getByText("1 of 2", { exact: true }).waitFor();
  await dialog.getByRole("heading", { name: "Machines & Models", exact: true }).waitFor();
  assert.ok(await dialog.evaluate(el => {
    const box = el.getBoundingClientRect();
    return box.top >= -1 && box.left >= -1 && box.bottom <= innerHeight + 1 && box.right <= innerWidth + 1
      && document.documentElement.scrollWidth <= innerWidth;
  }), "Onboarding step 1 dialog overflows viewport");
  await dialog.locator(".model-row").filter({ hasText: "gpt-5.4" }).getByRole("button", { name: "Test", exact: true }).click();
  await checkModelTierRow(dialog);
  await checkBrandMark(dialog, 22);
  await page.screenshot({ path: join(out, "onboarding-step1-" + size + ".png") });

  await dialog.getByRole("button", { name: "Continue", exact: true }).click();
  await dialog.getByText("2 of 2", { exact: true }).waitFor();
  await dialog.getByRole("heading", { name: "Create Project & Team", exact: true }).waitFor();
  assert.equal(await dialog.locator(".field-error").count(), 0, "Continue must open the Project form without submitting it.");
  assert.equal(await dialog.getByRole("group", { name: "Pick roles" }).getByRole("button", { pressed: true }).count(), 0);
  for (const legacy of ["Integration branch", "Worktree root", "Hosting URL", "Prepare command", "Cleanup command"])
    assert.equal((await dialog.textContent())!.includes(legacy), false);
  await checkComboboxNotClipped(page, dialog.getByRole("button", { name: "Manager model", exact: true }));
  await dialog.getByRole("button", { name: "RD", exact: true }).click();
  await checkComboboxNotClipped(page, dialog.getByRole("button", { name: "RD model", exact: true }), async menu => {
    const groups = menu.getByRole("group");
    assert.deepEqual(await groups.evaluateAll(items => items.map(el => el.getAttribute("aria-label"))), ["dev-box (Source)", "Travel laptop"]);
    const laptop = menu.getByRole("group", { name: "Travel laptop" });
    const model = laptop.getByRole("option", { name: /opus/ });
    assert.ok(await laptop.getByRole("img", { name: "offline" }).isVisible());
    assert.ok(await model.getByRole("img", { name: "Can sleep" }).isVisible());
    for (const row of [laptop.locator(".combo-group-label"), model]) {
      assert.ok(await row.evaluate(el => el.scrollWidth <= el.clientWidth + 1), "Keep the Machine heading, model and sleep status inside the grouped CLI menu.");
    }
  });
  assert.equal(await dialog.count(), 1, "Escape inside ModelCombobox closed Onboarding");
  const startup = dialog.getByRole("button", { name: "RD startup", exact: true });
  assert.equal(await startup.count(), 1);
  await startup.press("Enter");
  await dialog.getByRole("listbox", { name: "RD startup" }).waitFor();
  await checkUiBaseline(page, size + " Onboarding Step 2 Startup");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Space");
  assert.equal(await startup.innerText(), "Pre-start ×1");
  assert.ok(await startup.evaluate(el => el === document.activeElement));
  await page.screenshot({ path: join(out, "onboarding-step2-roles-" + size + ".png") });
  await dialog.getByRole("button", { name: "RD", exact: true }).click();
  assert.ok(await dialog.evaluate(el => {
    const box = el.getBoundingClientRect();
    return box.top >= -1 && box.left >= -1 && box.bottom <= innerHeight + 1 && box.right <= innerWidth + 1
      && document.documentElement.scrollWidth <= innerWidth;
  }), "Onboarding step 2 dialog overflows viewport");
  await page.screenshot({ path: join(out, "onboarding-step2-" + size + ".png") });

  await dialog.getByRole("button", { name: "Set up later", exact: true }).click();
  await dialog.waitFor({ state: "detached" });
  await page.locator(".checklist-entry-btn").waitFor();
  await checkSidebarFooter(page);
  await checkBrandMark(page.locator(".empty-workspace"), 36);
  await page.screenshot({ path: join(out, "empty-workspace-" + size + ".png") });

  await page.locator(".settings-trigger").click();
  const settingsNav = page.getByLabel("Settings navigation");
  await settingsNav.waitFor();
  assert.equal(await settingsNav.locator(".settings-nav-item").count(), 8);
  await settingsNav.getByRole("button", { name: /Machines & Models/ }).click();
  await checkModelTierRow(page.getByLabel("Settings: Machines & Models"));
  console.log(size + " passed six responsive model tiers, verification and Retest in Onboarding and Settings");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Settings view overflows horizontally");
  await page.screenshot({ path: join(out, "settings-machines-" + size + ".png") });
  await checkMachineSync(page, size, control);
  await page.getByRole("button", { name: "+ Add machine", exact: true }).click();
  const add = page.getByRole("dialog", { name: "Add machine" });
  const tabs = add.getByRole("tab");
  assert.equal(await tabs.count(), 4);
  assert.ok(await tabs.evaluateAll(items => {
    const bounds = items[0].closest('[role="tablist"]')!.getBoundingClientRect();
    const first = items[0].getBoundingClientRect();
    return items.every(tab => {
      const box = tab.getBoundingClientRect();
      const label = document.createRange();
      label.selectNodeContents(tab);
      return label.getClientRects().length === 1 && Math.abs(box.top - first.top) <= 1 &&
        box.left >= bounds.left && box.right <= Math.min(bounds.right, innerWidth) + 1;
    });
  }), "Add machine must fit all four tabs on one line");
  await page.screenshot({ path: join(out, "add-machine-" + size + ".png") });
  await add.getByRole("button", { name: "Close", exact: true }).click();
  console.log(size + " passed four single-line Add machine tabs");
  await settingsNav.getByRole("button", { name: /^Roles/ }).click();
  const modelName = { name: "Default model for RD", exact: true };
  await page.getByRole("button", { name: "Edit role RD", exact: true }).click();
  const role = page.getByRole("dialog", { name: "Global Roles", exact: true });
  assert.equal(await role.locator("#tpl-role-name").inputValue(), "RD");
  await checkComboboxNotClipped(page, role.getByRole("button", modelName), async menu => {
    await menu.getByRole("option", { name: /opus/ }).click({ trial: true });
  });
  assert.ok(await role.isVisible(), "Escape must close only the model menu inside the Global Roles modal.");
  await page.keyboard.press("Escape");
  await role.waitFor({ state: "hidden" });
  assert.equal(await settingsNav.count(), 1, "Escape inside Settings ModelCombobox exited Settings");
  await settingsNav.getByRole("button", { name: "Back to app", exact: true }).click();
  await page.getByLabel("App sidebar").waitFor();
  console.log(size + " passed 2-step onboarding overlay, unclipped ModelCombobox popovers, Set up later, Setup guide ring, and Settings navigation");
}

async function checkProjectActions(page: Page, size: string, { control, projectId, managerId }: ReturnType<typeof sessionScenario>) {
  async function reachable(target: Locator) {
    await target.scrollIntoViewIfNeeded();
    assert.ok(await target.evaluate(el => {
      const box = el.getBoundingClientRect();
      const x = box.left + box.width / 2, y = box.top + box.height / 2;
      const container = el.closest(".modal-body, .sidebar-body");
      return (!container || container.scrollWidth <= container.clientWidth + 1)
        && el.scrollWidth <= el.clientWidth + 1 && box.width > 0 && box.height > 0
        && [[box.left + 1, y], [box.right - 1, y], [x, box.top + 1], [x, box.bottom - 1]]
          .every(([x, y]) => el.contains(document.elementFromPoint(x, y)));
    }), `Keep ${target} fully visible and reachable without horizontal scrolling or overlap at ${size}.`);
  }
  const tasks = Array.from({ length: 24 }, (_, i): Session => ({
    id: "session:pending-" + i, managerId, managerShortId: "p" + i, name: "Review " + "migration-".repeat(10) + i,
    phase: "draft", cliSessions: [], teamId: "team:launch", managerState: { kind: "closed" }, conversationState: { kind: "stopped" },
  }));
  for (const value of tasks) control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value } } });
  await page.getByText(tasks.at(-1)!.name, { exact: true }).waitFor({ state: "attached" });
  await page.locator(".tree-project-row").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Close project", exact: true }).click();
  const blocked = page.getByRole("dialog", { name: "Unarchived tasks" });
  const choices = blocked.locator(".project-blocking-tasks button");
  await choices.first().waitFor();
  assert.equal(await choices.count(), tasks.length);
  await reachable(choices.first());
  await reachable(choices.last());
  await page.screenshot({ path: join(out, `project-unarchived-${size}.png`) });
  await page.keyboard.press("Escape");
  await blocked.waitFor({ state: "detached" });

  for (const { id } of tasks) control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
  const name = "Troupe-" + "long-project-name-".repeat(5);
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
    id: projectId, closed: true, hostingAccess: "ready", config: { name, primaryMachineId: "machine:primary", repositories: [] },
  } } } });
  const closed = page.locator(".closed-projects");
  await closed.locator(":scope > summary").click();
  const row = closed.locator(".closed-project-row");
  await row.click();
  await reachable(closed.locator(".tree-task-row"));
  await row.hover();
  await reachable(row);
  await reachable(closed.getByRole("button", { name: "Reopen project: " + name }));
  const more = closed.getByRole("button", { name: "Project actions: " + name });
  await reachable(more);
  await checkSidebarFooter(page);
  await page.screenshot({ path: join(out, `closed-projects-${size}.png`) });
  await closed.locator(".tree-task-row").click();
  const crumb = page.locator(".topbar-project");
  await crumb.waitFor();
  const label = crumb.locator(".closed-project-label");
  assert.equal(await label.count(), 1, "Keep Closed outside the ellipsized Project name in the archive breadcrumb.");
  assert.equal(await label.innerText(), "Closed");
  assert.ok(await crumb.evaluate(el => !el.matches("button, a, [role=button]") && el.scrollWidth <= el.clientWidth + 1),
    "Keep the closed Project breadcrumb non-interactive and fit its label inside the topbar.");
  assert.ok(await crumb.locator(".closed-project-name").evaluate((el, expected) => {
    return el.textContent === expected && el.clientWidth > 0
      && (el.scrollWidth <= el.clientWidth || getComputedStyle(el).textOverflow === "ellipsis");
  }, name), "Truncate only the long Project name and preserve the Closed label.");
  await reachable(label);
  await crumb.click();
  assert.equal(await page.getByRole("main", { name: "Project home" }).count(), 0);
  await page.getByLabel("Archive summary", { exact: true }).waitFor();
  await page.screenshot({ path: join(out, `closed-archive-${size}.png`) });
  await more.click();
  await page.getByRole("menuitem", { name: "Edit project settings...", exact: true }).click();
  const danger = page.locator(".project-danger-zone");
  await reachable(danger.getByRole("button", { name: "Reopen project", exact: true }));
  const remove = danger.getByRole("button", { name: "Remove project...", exact: true });
  await reachable(remove);
  await page.screenshot({ path: join(out, `project-danger-zone-${size}.png`) });
  await remove.click();
  const confirm = page.getByRole("dialog", { name: "Remove project", exact: true });
  await reachable(confirm.locator(".modal-body"));
  await reachable(confirm.getByRole("button", { name: "Remove project", exact: true }));
  await page.screenshot({ path: join(out, `project-remove-${size}.png`) });
  console.log(size + " passed unarchived task scrolling, closed project actions, closed archive breadcrumb, settings danger zone and removal confirmation");
}

async function checkMarkdownTables(
  page: Page,
  flow: Locator,
  size: string,
  scenario: ReturnType<typeof sessionScenario>,
  shot: (name: string) => Promise<Buffer>,
) {
  const { control } = scenario;
  const regularTable = [
    "| Task | Status | Progress | Notes |",
    "| :--- | :---: | ---: | --- |",
    "| Spec sign-off | Done | 100% | Synced with team |",
    "| Style review | Active | 60% | Check contrast |",
  ].join("\n");
  const wideTable = [
    "| Module | Key changes | File | Time | Check |",
    "| :--- | --- | --- | ---: | :---: |",
    "| Table card | Rounded borderless container with [`tabular-nums`](https://example.com/spec) and row hover | [`style.css`](client/src/style.css:1635) | 1.2s | Pass |",
    "| Header parser | Keep `:---` and `---:` alignment inside `.markdown-table-scroll` | [markdown.tsx](client/src/markdown.tsx:213) | 0.4s | Pass |",
    "| Contrast gate | Run `make check-ui-ux-guardrails` across all three viewports | [ui-baseline.ts](client/tests/layout/ui-baseline.ts:88) | 14.8s | Pass |",
  ].join("\n");
  const cardTable = [
    "| Viewport | Min contrast | Overflow | Result |",
    "| :--- | ---: | :---: | --- |",
    "| `800x600` | 7.68:1 | 0px | Scroll inside table without page overflow |",
    "| `1280x800` | 7.68:1 | 0px | Full width table layout matches baseline |",
  ].join("\n");
  const expandedTable = [
    "| Component | Detailed verification note | Reference | Owner | Status |",
    "| :--- | --- | --- | --- | :---: |",
    "| Table modal | Expand wide table in a centered dialog with sticky header | [`markdown.tsx`](client/src/markdown.tsx:430) | @rd2 | Pass |",
    ...Array.from({ length: 23 }, (_, index) =>
      `| Row ${index + 2} | Long scrollable description verifying vertical sticky header at row ${index + 2} | \`step-${index + 2}.ts\` | @rd | Pass |`
    ),
  ].join("\n");

  scenario.transcribe({
    kind: "manager",
    text: ["Markdown table layout overview:", "", regularTable, "", wideTable, "", expandedTable].join("\n"),
    options: [],
  });
  control.emit({
    kind: "conversationAppended",
    entry: {
      id: "entry:markdown-table-card",
      turnId: "turn:markdown-table-card",
      sessionId: "session:demo",
      createdAt: new Date().toISOString(),
      content: { kind: "roleReport", paneId: "pane:rd2", text: "Visual QA table summary:\n\n" + cardTable, fileIds: [] },
    },
  });

  const managerContent = flow.locator(".manager-reply .markdown-content").filter({ hasText: "Markdown table layout overview:" });
  const cardContent = flow.locator(".conversation-card .markdown-content").filter({ hasText: "Visual QA table summary:" });
  await managerContent.locator(".markdown-table-wrap").nth(2).waitFor();
  await cardContent.locator(".markdown-table-wrap").waitFor();
  assert.equal(await flow.locator(".markdown-table-toolbar").count(), 0,
    "Remove permanent .markdown-table-toolbar rows; reveal the icon-only copy pill only from .markdown-table-copy-zone.");
  const managerBlocks = managerContent.locator(".markdown-table-block");
  const cardBlock = cardContent.locator(".markdown-table-block");
  assert.equal(await managerBlocks.count(), 3, "Wrap each Chat Markdown table in .markdown-table-block.");
  assert.equal(await cardBlock.count(), 1, "Wrap nested card Markdown tables in .markdown-table-block.");
  assert.equal(await managerBlocks.first().locator(":scope > .markdown-table-copy-zone > .markdown-table-actions > button.markdown-table-expand").count(), 1,
    "Render Copy and Expand buttons inside unified .markdown-table-actions pill.");
  await flow.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await page.waitForTimeout(200);

  const regularBlock = managerBlocks.nth(0);
  const wideBlock = managerBlocks.nth(1);
  const tallBlock = managerBlocks.nth(2);
  const regularWrap = regularBlock.locator(":scope > .markdown-table-wrap");
  const wideWrap = wideBlock.locator(":scope > .markdown-table-wrap");
  const cardWrap = cardBlock.locator(":scope > .markdown-table-wrap");
  assert.ok(await usesColorToken(regularWrap, "backgroundColor", "--card"), "Use --card background on Chat table containers.");
  assert.ok(await usesColorToken(cardWrap, "backgroundColor", "--background"), "Use recessed --background on nested card tables.");
  assert.ok(await usesColorToken(cardWrap.locator("thead th").first(), "backgroundColor", "--card"), "Use --card header background on nested card tables.");

  const waitOpacity = async (locator: Locator, visible: boolean) => {
    const handle = await locator.elementHandle();
    assert.ok(handle, "Expected element handle for opacity check.");
    await page.waitForFunction(
      ([el, want]) => {
        if (!el) return false;
        const opacity = Number(getComputedStyle(el).opacity);
        return want ? opacity >= 0.99 : opacity <= 0.01;
      },
      [handle, visible] as const,
    );
  };

  const assertCopyHidden = async (block: Locator, message: string) => {
    const state = await block.evaluate(el => {
      const actions = el.querySelector<HTMLElement>(":scope > .markdown-table-copy-zone > .markdown-table-actions");
      const status = el.querySelector<HTMLElement>(':scope > .markdown-table-copy-zone > [role="status"]');
      if (!actions || !status) return null;
      return {
        actionsOpacity: getComputedStyle(actions).opacity,
        actionsPointerEvents: getComputedStyle(actions).pointerEvents,
        statusOpacity: getComputedStyle(status).opacity,
        statusText: status.textContent ?? "",
      };
    });
    assert.deepEqual(state, { actionsOpacity: "0", actionsPointerEvents: "none", statusOpacity: "0", statusText: "" }, message);
  };

  const assertCopyVisibleAndClear = async (block: Locator, expectStatus: boolean) => {
    const result = await block.evaluate((el, withStatus) => {
      const zone = el.querySelector<HTMLElement>(":scope > .markdown-table-copy-zone");
      const actions = zone?.querySelector<HTMLElement>(":scope > .markdown-table-actions");
      const copy = actions?.querySelector<HTMLElement>(":scope > button.markdown-table-copy");
      const expand = actions?.querySelector<HTMLElement>(":scope > button.markdown-table-expand");
      const status = zone?.querySelector<HTMLElement>(':scope > [role="status"]');
      const wrap = el.querySelector<HTMLElement>(":scope > .markdown-table-wrap");
      if (!zone || !actions || !copy || !expand || !status || !wrap) return { ok: false, reason: "missing-elements" };
      const actionsStyle = getComputedStyle(actions);
      const statusStyle = getComputedStyle(status);
      if (Number(actionsStyle.opacity) < 0.99 || actionsStyle.pointerEvents === "none") {
        return { ok: false, reason: `actions-not-visible:${actionsStyle.opacity}/${actionsStyle.pointerEvents}` };
      }
      if (withStatus && Number(statusStyle.opacity) < 0.99) {
        return { ok: false, reason: `status-not-visible:${statusStyle.opacity}` };
      }
      const actionsRect = actions.getBoundingClientRect();
      const copyRect = copy.getBoundingClientRect();
      const expandRect = expand.getBoundingClientRect();
      if (Math.abs(copyRect.width - copyRect.height) > 1 || copyRect.width < 22 || copyRect.width > 26) {
        return { ok: false, reason: `copy-not-circular:${copyRect.width}x${copyRect.height}` };
      }
      if (Math.abs(expandRect.width - expandRect.height) > 1 || expandRect.width < 22 || expandRect.width > 26) {
        return { ok: false, reason: `expand-not-circular:${expandRect.width}x${expandRect.height}` };
      }
      if (copyRect.right > expandRect.left + 1) {
        return { ok: false, reason: `actions-order:${copyRect.right}>${expandRect.left}` };
      }
      const controls: DOMRect[] = [actionsRect];
      if (withStatus) controls.push(status.getBoundingClientRect());
      for (const rect of controls) {
        if (rect.left < -0.5 || rect.right > innerWidth + 0.5 || rect.top < -0.5 || rect.bottom > innerHeight + 0.5) {
          return { ok: false, reason: `clipped-viewport:${rect.left},${rect.top},${rect.right},${rect.bottom}` };
        }
      }
      for (let parent = el.parentElement; parent; parent = parent.parentElement) {
        const ps = getComputedStyle(parent);
        const clipsX = ps.overflowX !== "visible";
        const clipsY = ps.overflowY !== "visible";
        if (!clipsX && !clipsY) continue;
        const clip = parent.getBoundingClientRect();
        for (const rect of controls) {
          if (clipsX && (rect.left < clip.left - 0.5 || rect.right > clip.right + 0.5)) {
            return { ok: false, reason: `clipped-ancestor-x:${parent.className}` };
          }
          if (clipsY && (rect.top < clip.top - 0.5 || rect.bottom > clip.bottom + 0.5)) {
            return { ok: false, reason: `clipped-ancestor-y:${parent.className}` };
          }
        }
      }
      const overlaps = (a: DOMRect, b: DOMRect) => a.left < b.right - 0.5 && a.right > b.left + 0.5
        && a.top < b.bottom - 0.5 && a.bottom > b.top + 0.5;
      const range = document.createRange();
      const cells = [...wrap.querySelectorAll("thead th, tbody tr:first-child td")];
      for (const cell of cells) {
        range.selectNodeContents(cell);
        for (const textRect of range.getClientRects()) {
          if (controls.some(controlRect => overlaps(textRect, controlRect))) {
            return { ok: false, reason: `overlaps-cell-text:${cell.textContent}` };
          }
        }
      }
      return { ok: true, reason: "" };
    }, expectStatus);
    assert.equal(result.ok, true, `Table action pill must remain unclipped and clear of table header text (${result.reason}).`);
  };

  const inspectStructure = await regularBlock.evaluate(el => {
    const zone = el.querySelector(":scope > .markdown-table-copy-zone");
    const wrap = el.querySelector(":scope > .markdown-table-wrap");
    const scroll = wrap?.querySelector(":scope > .markdown-table-scroll");
    const table = scroll?.querySelector(":scope > table");
    const th = table?.querySelector("thead th");
    const lastTd = table?.querySelector("tbody tr:last-child td");
    const wrapStyle = wrap ? getComputedStyle(wrap) : null;
    return {
      hasZoneBeforeWrap: !!zone && zone.nextElementSibling === wrap && !!scroll && !!table,
      radius: wrapStyle?.borderRadius ?? "",
      overflow: wrapStyle?.overflow ?? "",
      wideCount: el.querySelectorAll("thead th.markdown-table-wide-col").length,
      thWhiteSpace: th ? getComputedStyle(th).whiteSpace : "",
      thBorderRight: th ? getComputedStyle(th).borderRightWidth : "",
      tableCollapse: table ? getComputedStyle(table).borderCollapse : "",
      tabular: table ? getComputedStyle(table).fontVariantNumeric : "",
      lastRowBottomBorder: lastTd ? getComputedStyle(lastTd).borderBottomWidth : "",
    };
  });
  assert.equal(inspectStructure.hasZoneBeforeWrap, true);
  assert.equal(inspectStructure.radius, "8px");
  assert.equal(inspectStructure.overflow, "hidden");
  assert.equal(inspectStructure.wideCount, 0);
  assert.equal(inspectStructure.thWhiteSpace, "nowrap");
  assert.equal(inspectStructure.thBorderRight, "0px");
  assert.equal(inspectStructure.tableCollapse, "separate");
  assert.equal(inspectStructure.tabular, "tabular-nums");
  assert.equal(inspectStructure.lastRowBottomBorder, "0px");

  const inspectWide = await wideWrap.evaluate(el => {
    const headers = [...el.querySelectorAll("thead th")];
    const scroll = el.querySelector(":scope > .markdown-table-scroll")!;
    const fileLinks = [...el.querySelectorAll("td .markdown-file-link")];
    const fileLinkCode = el.querySelector("td .markdown-file-link code");
    const extLinkCode = el.querySelector("td a code");
    const codes = [...el.querySelectorAll("td code")].filter(node => !node.closest("a, .markdown-file-link"));
    const panel = el.closest(".conversation-scroll")!;
    const codeStyle = (node: Element | null) => {
      if (!node) return null;
      const s = getComputedStyle(node);
      return { bg: s.backgroundColor, pad: s.paddingLeft, radius: s.borderRadius, color: s.color };
    };
    return {
      wideFlags: headers.map(th => th.classList.contains("markdown-table-wide-col")),
      wideMinWidth: parseFloat(getComputedStyle(headers[1]).minWidth),
      fileLinkCount: fileLinks.length,
      fileLinkDisplays: fileLinks.map(link => getComputedStyle(link).display),
      fileLinkPads: fileLinks.map(link => getComputedStyle(link).paddingLeft),
      fileLinkCode: codeStyle(fileLinkCode),
      extLinkCode: codeStyle(extLinkCode),
      codeCount: codes.length,
      codeFontSizes: codes.map(code => getComputedStyle(code).fontSize),
      codePads: codes.map(code => getComputedStyle(code).paddingLeft),
      scrollsInternally: scroll.scrollWidth > scroll.clientWidth,
      panelOverflow: panel.scrollWidth > panel.clientWidth + 1,
      pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
    };
  });
  assert.deepEqual(inspectWide.wideFlags, [false, true, false, false, false]);
  assert.ok(inspectWide.wideMinWidth >= 150, `Expected wide column min-width >= 150px, got ${inspectWide.wideMinWidth}px`);
  assert.equal(inspectWide.fileLinkCount, 3);
  assert.deepEqual(inspectWide.fileLinkDisplays, ["inline", "inline", "inline"]);
  assert.deepEqual(inspectWide.fileLinkPads, ["0px", "0px", "0px"]);
  assert.ok(await usesColorToken(wideWrap.locator("td .markdown-file-link").first(), "color", "--blue"),
    "Preserve blue inline link color for file links inside tables.");
  assert.ok(await usesColorToken(wideWrap.locator("td .markdown-file-link code").first(), "color", "--blue"),
    "Inherit link color on backtick code inside table file links.");
  assert.ok(await usesColorToken(wideWrap.locator("td a code").first(), "color", "--blue"),
    "Inherit link color on backtick code inside table external links.");
  assert.equal(inspectWide.fileLinkCode?.bg, "rgba(0, 0, 0, 0)", "Keep .markdown-file-link code transparent inside table cells.");
  assert.equal(inspectWide.fileLinkCode?.pad, "0px", "Keep .markdown-file-link code padding zero inside table cells.");
  assert.equal(inspectWide.fileLinkCode?.radius, "0px", "Keep .markdown-file-link code border-radius zero inside table cells.");
  assert.equal(inspectWide.extLinkCode?.bg, "rgba(0, 0, 0, 0)", "Keep external link code transparent inside table cells.");
  assert.equal(inspectWide.extLinkCode?.pad, "0px", "Keep external link code padding zero inside table cells.");
  assert.equal(inspectWide.extLinkCode?.radius, "0px", "Keep external link code border-radius zero inside table cells.");
  assert.equal(inspectWide.codeCount, 4);
  assert.deepEqual(inspectWide.codeFontSizes, ["11px", "11px", "11px", "11px"]);
  assert.deepEqual(inspectWide.codePads, ["5px", "5px", "5px", "5px"]);
  assert.ok(await usesColorToken(wideWrap.locator("td > code").first(), "backgroundColor", "--secondary"),
    "Keep regular inline code pills styled with --secondary inside table cells.");
  assert.equal(inspectWide.panelOverflow, false);
  assert.equal(inspectWide.pageOverflow, false);
  if (size === "800x600") {
    assert.equal(inspectWide.scrollsInternally, true, "Scroll multi-column wide table inside .markdown-table-scroll at 800x600.");
    const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
    await resize.press("Home");
    assert.equal(await page.locator("aside.sidebar").evaluate(el => el.getBoundingClientRect().width), 200);
    assert.ok(await wideWrap.evaluate(el => {
      const panel = el.closest(".conversation-scroll")!;
      return panel.scrollWidth <= panel.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth + 1;
    }), "Keep zero page or panel horizontal overflow at 800x600 with 200px sidebar.");
    await resize.press("Enter");
  }

  await page.evaluate(() => {
    const body = document.body;
    body.dataset.tableCopyFail = "";
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          if (body.dataset.tableCopyFail === "1") throw new Error("Denied");
          body.dataset.tableCopied = text;
        },
      },
    });
  });

  await page.mouse.move(0, 0);
  await regularBlock.evaluate(el => el.scrollIntoView({ block: "center" }));
  await wideBlock.evaluate(el => el.scrollIntoView({ block: "center" }));
  await assertCopyHidden(regularBlock, "Hide regular table copy pill at rest.");
  await assertCopyHidden(wideBlock, "Hide wide table copy pill at rest.");
  await assertCopyHidden(cardBlock, "Hide nested card table copy pill at rest.");
  await checkUiBaseline(page, size + " markdown table rest");
  await shot("markdown-tables-rest");

  await wideBlock.locator("tbody tr").nth(1).locator("td").nth(1).hover();
  await page.waitForTimeout(200);
  await assertCopyHidden(wideBlock, "Keep table copy pill hidden when hovering middle table body cells.");

  const regularActions = regularBlock.locator(":scope > .markdown-table-copy-zone > .markdown-table-actions");
  const regularCopy = regularActions.locator(":scope > button.markdown-table-copy");
  const wideZone = wideBlock.locator(":scope > .markdown-table-copy-zone");
  const wideActions = wideZone.locator(":scope > .markdown-table-actions");
  const wideCopy = wideActions.locator(":scope > button.markdown-table-copy");
  const wideStatus = wideZone.locator(':scope > [role="status"]');

  await wideZone.hover();
  await waitOpacity(wideActions, true);
  await assertCopyVisibleAndClear(wideBlock, false);
  const zoneHoverBox = (await wideCopy.boundingBox())!;
  await wideCopy.hover();
  const hoverBox = (await wideCopy.boundingBox())!;
  assert.ok(Math.abs(hoverBox.width - zoneHoverBox.width) <= 1, "Keep Copy button width stable across Copy, Copied, and Copy failed states.");
  await checkUiBaseline(page, size + " markdown table hover");
  await shot("markdown-tables");

  await wideCopy.click();
  await wideStatus.filter({ hasText: "Copied" }).waitFor();
  await waitOpacity(wideStatus, true);
  assert.equal(await page.locator("body").getAttribute("data-table-copied"), wideTable);
  const copiedBox = (await wideCopy.boundingBox())!;
  assert.ok(Math.abs(copiedBox.width - hoverBox.width) <= 1, "Keep Copy button width stable across Copy, Copied, and Copy failed states.");
  await assertCopyVisibleAndClear(wideBlock, true);
  await checkUiBaseline(page, size + " markdown table copied");
  await page.mouse.move(0, 0);
  await wideCopy.blur();
  await assertCopyVisibleAndClear(wideBlock, true);
  await wideZone.hover();

  await page.evaluate(() => { document.body.dataset.tableCopyFail = "1"; });
  await wideCopy.click();
  await wideStatus.filter({ hasText: "Copy failed" }).waitFor();
  await waitOpacity(wideStatus, true);
  const failedBox = (await wideCopy.boundingBox())!;
  assert.ok(Math.abs(failedBox.width - hoverBox.width) <= 1, "Keep Copy button width stable across Copy, Copied, and Copy failed states.");
  await assertCopyVisibleAndClear(wideBlock, true);
  await checkUiBaseline(page, size + " markdown table copy failed");

  await page.mouse.move(0, 0);
  await regularBlock.evaluate(el => el.scrollIntoView({ block: "center" }));
  await regularCopy.focus();
  await waitOpacity(regularActions, true);
  await assertCopyVisibleAndClear(regularBlock, false);
  await regularCopy.blur();
  await waitOpacity(regularActions, false);

  await page.evaluate(() => { document.body.dataset.tableCopyFail = ""; });
  await tallBlock.evaluate(el => el.scrollIntoView({ block: "center" }));
  const tallZone = tallBlock.locator(":scope > .markdown-table-copy-zone");
  const tallActions = tallZone.locator(":scope > .markdown-table-actions");
  const tallExpand = tallActions.locator(":scope > button.markdown-table-expand");
  await tallZone.hover();
  await waitOpacity(tallActions, true);
  await assertCopyVisibleAndClear(tallBlock, false);
  await tallExpand.click();

  const dialog = page.locator('dialog.markdown-table-dialog[aria-label="Expanded table"]');
  await dialog.waitFor();
  assert.equal(await dialog.locator(".markdown-table-copy-zone, button.markdown-table-expand").count(), 0,
    "Omit recursive copy zone and expand buttons inside the expanded table modal.");
  assert.equal(await dialog.locator(".markdown-table-dialog-title strong").innerText(), "Table");
  assert.equal(await dialog.locator(".markdown-table-dialog-title span").innerText(), "24 rows \u00b7 5 cols");
  assert.ok(await usesColorToken(dialog.locator(".markdown-table-wrap"), "backgroundColor", "--background"),
    "Use recessed --background on the table container inside the expanded modal.");
  assert.ok(await usesColorToken(dialog.locator("thead th").first(), "backgroundColor", "--card"),
    "Use opaque --card on sticky table headers inside the expanded modal.");
  assert.ok(await dialog.evaluate(el => document.documentElement.scrollWidth <= innerWidth + 1 && el.getBoundingClientRect().top >= 20),
    "Keep expanded table modal centered with zero page overflow.");
  if (size !== "800x600") {
    assert.ok(await dialog.locator(".markdown-table-scroll").evaluate(el => el.scrollWidth <= el.clientWidth + 1),
      `Expand wide 5-column table without horizontal scroll at ${size}.`);
  }
  const stickyMetrics = await dialog.locator(".markdown-table-scroll").evaluate(el => {
    const canScrollY = el.scrollHeight > el.clientHeight + 20;
    el.scrollTop = 180;
    const scrollRect = el.getBoundingClientRect();
    const th = el.querySelector<HTMLElement>("thead th")!;
    const thRect = th.getBoundingClientRect();
    const result = {
      canScrollY,
      scrolledTop: el.scrollTop,
      position: getComputedStyle(th).position,
      delta: Math.abs(thRect.top - scrollRect.top),
    };
    el.scrollTop = 0;
    return result;
  });
  assert.equal(stickyMetrics.canScrollY, true, `Expect tall expanded table to scroll vertically at ${size}.`);
  assert.ok(stickyMetrics.scrolledTop > 0);
  assert.equal(stickyMetrics.position, "sticky");
  assert.ok(stickyMetrics.delta <= 1.5, `Keep sticky header pinned to top of scroll box, delta=${stickyMetrics.delta}px.`);
  await checkUiBaseline(page, size + " markdown table expanded");
  await shot("markdown-tables-expanded");

  const dialogCopy = dialog.locator("button.markdown-table-dialog-copy");
  const dialogStatus = dialog.locator('.modal-head [role="status"]');
  const dialogRestBox = (await dialogCopy.boundingBox())!;
  await dialogCopy.click();
  await dialogStatus.filter({ hasText: "Copied" }).waitFor();
  assert.equal(await page.locator("body").getAttribute("data-table-copied"), expandedTable);
  const dialogCopiedBox = (await dialogCopy.boundingBox())!;
  assert.ok(Math.abs(dialogCopiedBox.width - dialogRestBox.width) <= 1, "Keep modal Copy button width stable across states.");
  await checkUiBaseline(page, size + " markdown table expanded copied");

  await page.evaluate(() => { document.body.dataset.tableCopyFail = "1"; });
  await dialogCopy.click();
  await dialogStatus.filter({ hasText: "Copy failed" }).waitFor();
  const dialogFailedBox = (await dialogCopy.boundingBox())!;
  assert.ok(Math.abs(dialogFailedBox.width - dialogRestBox.width) <= 1, "Keep modal Copy button width stable across states.");
  await checkUiBaseline(page, size + " markdown table expanded copy failed");

  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  assert.equal(await tallExpand.evaluate(el => document.activeElement === el), true,
    "Restore focus to the Expand button after closing expanded table modal with Escape.");

  await tallExpand.click();
  await dialog.waitFor();
  await dialog.locator("td .inline-mention", { hasText: "@rd2" }).first().click();
  await dialog.waitFor({ state: "detached" });
  await page.getByRole("region", { name: "Pane rd2", exact: true }).waitFor();
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await page.getByRole("region", { name: "Pane rd2", exact: true }).waitFor({ state: "detached" });

  await page.evaluate(() => { document.body.dataset.tableCopyFail = ""; });
  await cardBlock.evaluate(el => el.scrollIntoView({ block: "center" }));
  const cardZone = cardBlock.locator(":scope > .markdown-table-copy-zone");
  const cardActions = cardZone.locator(":scope > .markdown-table-actions");
  const cardCopy = cardActions.locator(":scope > button.markdown-table-copy");
  const cardStatus = cardZone.locator(':scope > [role="status"]');
  await assertCopyHidden(cardBlock, "Hide nested card table copy pill before hover.");
  await cardZone.hover();
  await waitOpacity(cardActions, true);
  await assertCopyVisibleAndClear(cardBlock, false);
  const cardRestBox = (await cardCopy.boundingBox())!;
  await cardCopy.click();
  await cardStatus.filter({ hasText: "Copied" }).waitFor();
  await waitOpacity(cardStatus, true);
  const cardCopiedBox = (await cardCopy.boundingBox())!;
  assert.ok(Math.abs(cardCopiedBox.width - cardRestBox.width) <= 1, "Keep Copy button width stable across Copy, Copied, and Copy failed states.");
  await assertCopyVisibleAndClear(cardBlock, true);
  await checkUiBaseline(page, size + " markdown card table copied");
  await shot("markdown-tables-card");

  await page.evaluate(() => { document.body.dataset.tableCopyFail = "1"; });
  await cardCopy.click();
  await cardStatus.filter({ hasText: "Copy failed" }).waitFor();
  await waitOpacity(cardStatus, true);
  const cardFailedBox = (await cardCopy.boundingBox())!;
  assert.ok(Math.abs(cardFailedBox.width - cardRestBox.width) <= 1, "Keep Copy button width stable across Copy, Copied, and Copy failed states.");
  await assertCopyVisibleAndClear(cardBlock, true);
  await checkUiBaseline(page, size + " markdown card table copy failed");

  await page.emulateMedia({ reducedMotion: "reduce" });
  const reduced = await wideBlock.evaluate(el => ({
    td: getComputedStyle(el.querySelector("tbody td")!).transitionDuration,
    actions: getComputedStyle(el.querySelector(".markdown-table-actions")!).transitionDuration,
    copy: getComputedStyle(el.querySelector(".markdown-table-copy")!).transitionDuration,
    expand: getComputedStyle(el.querySelector(".markdown-table-expand")!).transitionDuration,
    status: getComputedStyle(el.querySelector(".markdown-table-copy-status")!).transitionDuration,
  }));
  assert.deepEqual(reduced, { td: "0s", actions: "0s", copy: "0s", expand: "0s", status: "0s" },
    "Disable table cell, action pill, copy, expand, and status transitions under prefers-reduced-motion.");
  await page.emulateMedia({ reducedMotion: null });

  await page.evaluate(() => {
    delete document.body.dataset.tableCopied;
    delete document.body.dataset.tableCopyFail;
    Reflect.deleteProperty(navigator, "clipboard");
  });
  await page.mouse.move(0, 0);
}

async function check(page: Page, size: string, scenario: ReturnType<typeof sessionScenario>, panes: { attached: unknown[]; typed: string[] }) {
  const { control } = scenario;
  publishComposerProfile(control);
  control.handle("conversation.suggestions", () => ({
    cli: "codex", commands: [{ name: "compact", description: "Summarize this conversation." }],
    skills: [
      { name: "build-review", description: "Review changes to the build pipeline.", source: "pack", packName: "matt-pocock" },
      {
        name: "diagnose-distributed-tracing-and-latency-regressions-across-services",
        description: "Inspect service traces and pinpoint latency bottlenecks.",
        source: "pack",
        packName: "ops-tools",
      },
      {
        name: "improve-cross-service-observability-and-architecture-report",
        description: "Scan a codebase for deep architecture improvements and produce an HTML report.",
        source: "pack",
        packName: "enterprise-platform-observability-and-deployment-pack",
      },
      { name: "implement-spec", description: "Implement the result of /to-spec and /to-tickets in code.", source: "pack", packName: "matt-pocock" },
      { name: "sql-runner", description: "Run SQL against the warehouse.", source: "pack", packName: "ops-tools" },
      { name: "legacy-pack-skill", description: "Pack skill without a custom name.", source: "pack" },
      { name: "release-check", description: "Check release readiness before publishing.", source: "user" },
      ...["artifacts", "assets", "bundles", "coverage", "dependencies", "licenses", "migrations", "snapshots", "types"].map(target => ({
        name: "audit-" + target, description: "Audit " + target + " in the current project.", source: "project" as const,
      })),
    ],
  }));
  const step = (text: string) => console.log(size + " passed " + text);
  const shot = (name: string) => page.screenshot({ path: join(out, name + "-" + size + ".png") });
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const box = page.getByLabel("Message to Manager");
  const flow = page.getByRole("region", { name: "Manager conversation" });
  const terminalView = flow.getByRole("region", { name: "Manager terminal", exact: true });
  const visible = (locator: Locator) => locator.evaluate(el => {
    const view = el.closest(".conversation-scroll")!.getBoundingClientRect(), item = el.getBoundingClientRect();
    return item.height > 0 && item.top >= view.top - 1 && item.bottom <= view.bottom + 1 && item.top >= 0 && item.bottom <= window.innerHeight;
  });
  const inWindow = (locator: Locator) => locator.evaluate(el => {
    const item = el.getBoundingClientRect();
    return item.height > 0 && item.top >= 0 && item.bottom <= window.innerHeight && item.left >= 0 && item.right <= window.innerWidth;
  });
  const toEnd = async () => { await flow.evaluate(el => { el.scrollTop = el.scrollHeight; }); await page.waitForTimeout(200); };
  const reply = (text: string, options: string[] = []): TranscriptRecord => ({ kind: "manager", text, options });
  const sent = () => control.managerInput.map(input => input.text);
  const terminal = { machineId: "machine:primary", hcTerminalId: "primary/m1" };

  const newTask = button("New task in Troupe");
  await newTask.waitFor();
  const hosting = page.locator(".tree-hosting-row");
  const checkHosting = button("Check hosting access for Troupe");
  assert.equal(await hosting.count(), 0, "Hide the Hosting row when access is ready");
  assert.equal(await checkHosting.count(), 0);
  const project = { id: scenario.projectId, hostingAccess: "ready" as const, config: { name: "Troupe",
    repository: "troupe", hostingUrl: "", integrationBranch: "main", primaryMachineId: "machine:primary",
    worktreeRoot: "/worktrees", rules: "", repositories: [] } };
  control.handle("project.checkHosting", input => {
    assert.equal(input.id, project.id);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
    return project;
  });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: { ...project, hostingAccess: "missing" } } } });
  await hosting.waitFor();
  assert.match(await hosting.innerText(), /gh \/ glab missing/);
  assert.ok(await inWindow(hosting), "Hosting status outside viewport");
  assert.ok(await inWindow(checkHosting), "Hosting check button outside viewport");
  await checkHosting.click();
  await hosting.waitFor({ state: "detached" });
  step("Hosting warning and Check button visible only until access recovers");

  await newTask.click();
  await page.getByLabel("Task name").fill("Fix login");
  await button("Create task").click();
  await page.locator(".topbar-task", { hasText: "Fix login" }).waitFor();
  const composer = page.locator(".composer-box");
  const foot = composer.locator(".composer-foot");
  await box.blur();
  const restingBorder = await composer.evaluate(el => getComputedStyle(el).borderColor);
  await box.focus();
  assert.ok(await box.evaluate(el => {
    const style = getComputedStyle(el);
    return el.matches(":focus-visible") && (style.outlineStyle === "none" || style.outlineWidth === "0px") && style.boxShadow === "none";
  }), "Clear outline and box-shadow on the focused composer textarea; show keyboard focus on .composer-box:focus-within");
  assert.notEqual(await composer.evaluate(el => getComputedStyle(el).borderColor), restingBorder,
    "Highlight the .composer-box border when its textarea has focus");
  assert.equal(await foot.evaluate(el => getComputedStyle(el).borderTopWidth), "0px", "Remove the top border from .composer-foot");
  assert.equal(await composer.locator(".manager-status").count(), 0, "Omit .manager-status during normal Manager activity");
  assert.equal(await foot.getByText("Manager", { exact: true }).count(), 0, "Remove the static Manager badge from .composer-foot");
  await checkComposerRow(composer);
  const model = foot.getByRole("button", { name: "Manager model" });
  const send = foot.getByRole("button", { name: "Send", exact: true });
  assert.ok(await send.isDisabled() && await usesColorToken(send, "color", "--dim-foreground") && await usesColorToken(send, "borderTopColor", "--border"));
  assert.ok(await send.evaluate(el => getComputedStyle(el).opacity === "1") && await usesColorToken(send, "backgroundColor", "--hover-subtle"),
    "Use a subtle gray background at full opacity for disabled Send.");
  await page.locator(".composer-shell").screenshot({ path: join(out, "composer-focused-" + size + ".png"), caret: "initial" });
  const restingContrast = await checkComposerContrast(composer);
  await checkComposerPicker(page, model, scenario, size);
  if (size === "1280x800") await checkComposerStatusWidths(page, scenario);
  step("Inline CLI Profile picker fits the model and tier, changes width with content and separates context usage");
  step("Focused composer has one outer border and no Manager badge or routine status");
  const suggestions = page.getByRole("listbox", { name: "Composer suggestions" });
  await box.fill(" working tree");
  assert.ok(await usesColorToken(send, "backgroundColor", "--primary") && await usesColorToken(send, "color", "--primary-foreground"));
  await box.press("Home");
  await page.keyboard.type("/");
  const commands = suggestions.getByRole("group", { name: "Commands" });
  const skills = suggestions.getByRole("group", { name: "Skills" });
  await skills.getByRole("option", { name: /build-review/ }).waitFor();
  await checkSuggestionBounds(suggestions);
  const packDiag = await suggestions.evaluate(menu => {
    const packNames = Array.from(menu.querySelectorAll<HTMLElement>(".suggestion-source-pack-name"));
    const nonFlexEllipsis = packNames.length >= 3 && packNames.every(node => {
      const style = getComputedStyle(node);
      return style.display !== "flex"
        && style.display !== "inline-flex"
        && style.textOverflow === "ellipsis"
        && style.overflowX === "hidden";
    });
    const longOption = Array.from(menu.querySelectorAll<HTMLElement>('[role="option"]')).find(opt =>
      opt.querySelector("strong")?.textContent?.includes("improve-cross-service-observability"),
    );
    const strong = longOption?.querySelector<HTMLElement>("strong");
    const pill = longOption?.querySelector<HTMLElement>(".suggestion-source-pack");
    const pillText = longOption?.querySelector<HTMLElement>(".suggestion-source-pack-name");
    const longRect = longOption?.getBoundingClientRect();
    const strongRect = strong?.getBoundingClientRect();
    const pillRect = pill?.getBoundingClientRect();
    const longShortOption = Array.from(menu.querySelectorAll<HTMLElement>('[role="option"]')).find(opt =>
      opt.querySelector("strong")?.textContent?.includes("diagnose-distributed-tracing-and-latency-regressions"),
    );
    const longShortStrong = longShortOption?.querySelector<HTMLElement>("strong");
    const longShortPill = longShortOption?.querySelector<HTMLElement>(".suggestion-source-pack");
    const longShortPillText = longShortOption?.querySelector<HTMLElement>(".suggestion-source-pack-name");
    const longShortRect = longShortOption?.getBoundingClientRect();
    const longShortStrongRect = longShortStrong?.getBoundingClientRect();
    const longShortPillRect = longShortPill?.getBoundingClientRect();
    const fallbackOption = Array.from(menu.querySelectorAll<HTMLElement>('[role="option"]')).find(opt =>
      opt.querySelector("strong")?.textContent?.includes("legacy-pack-skill"),
    );
    return {
      nonFlexEllipsis,
      menuOverflow: menu.scrollWidth > menu.clientWidth + 1,
      strongWidth: strongRect?.width ?? 0,
      gapOk: !!strongRect && !!pillRect && pillRect.left >= strongRect.right + 8,
      pillFits: !!longRect && !!pillRect && pillRect.right <= longRect.right + 1,
      packEllipsized: !!pillText && pillText.scrollWidth > pillText.clientWidth,
      longShortFound: !!longShortOption && !!longShortPillText,
      longShortStrongWidth: longShortStrongRect?.width ?? 0,
      longShortGapOk: !!longShortStrongRect && !!longShortPillRect && longShortPillRect.left >= longShortStrongRect.right + 8,
      longShortPillFits: !!longShortRect && !!longShortPillRect && longShortPillRect.right <= longShortRect.right + 1,
      longShortPackTruncated: !longShortPillText || longShortPillText.scrollWidth > longShortPillText.clientWidth + 1,
      fallbackLabel: fallbackOption?.querySelector(".suggestion-source")?.textContent ?? "",
    };
  });
  assert.ok(
    packDiag.nonFlexEllipsis
      && !packDiag.menuOverflow
      && packDiag.strongWidth >= 100
      && packDiag.gapOk
      && packDiag.pillFits
      && packDiag.packEllipsized
      && packDiag.fallbackLabel === "Pack",
    `${size} Composer slash skill pack badge layout check failed: ${JSON.stringify(packDiag)}`,
  );
  assert.ok(
    packDiag.longShortFound
      && !packDiag.menuOverflow
      && !packDiag.longShortPackTruncated
      && packDiag.longShortStrongWidth >= 100
      && packDiag.longShortGapOk
      && packDiag.longShortPillFits,
    `${size} Short packName pill must not truncate next to a long skill name: ${JSON.stringify(packDiag)}`,
  );
  const prevTheme = await page.evaluate(() => (document.documentElement.getAttribute("data-theme") === "light" ? "light" : "dark") as "dark" | "light");
  const setTheme = (mode: "dark" | "light") => page.evaluate(next => {
    document.documentElement.setAttribute("data-theme", next);
    document.documentElement.style.colorScheme = next;
    document.documentElement.classList.toggle("dark", next === "dark");
  }, mode);
  await setTheme("dark");
  await checkUiBaseline(page, size + " Composer slash skill pack suggestions (dark)");
  await shot("composer-slash-dark");
  await setTheme("light");
  await checkUiBaseline(page, size + " Composer slash skill pack suggestions (light)");
  await shot("composer-slash-light");
  await box.press("ArrowDown");
  await checkUiBaseline(page, size + " Composer slash selected pack skill row (light)");
  await setTheme("dark");
  await checkUiBaseline(page, size + " Composer slash selected pack skill row (dark)");
  await box.press("ArrowUp");
  await setTheme(prevTheme);
  if (size === "800x600") await shot("composer-slash");
  await page.keyboard.type("matt-pocock");
  assert.deepEqual(
    await skills.getByRole("option").locator("strong").allTextContents(),
    ["$build-review", "$implement-spec"],
    "Typing /matt-pocock must filter skills by packName",
  );
  for (let i = 0; i < 11; i++) await page.keyboard.press("Backspace");
  await commands.getByRole("option", { name: /compact/i }).click();
  await page.keyboard.type("inspect ");
  assert.equal(await box.inputValue(), "/compact inspect working tree", "Insert the command at the caret, keep the suffix, and restore typing focus.");
  assert.deepEqual(sent(), [], "Completing a command must leave the draft unsent.");
  step("Slash suggestions fit above the composer and insert between the caret and trailing text");
  await box.fill("Check build");
  await page.keyboard.press("Enter");
  await flow.locator(".conversation-bubble", { hasText: "Check build" }).waitFor();

  const reads: TranscriptRecord[] = Array.from({ length: 14 }, (_, index) => ({
    kind: "command", toolName: "Read", toolKind: "read", target: `src/file-${index}.ts`, stepId: `read-${index}`,
    command: `Read src/file-${index}.ts`, head: "contents", tail: null, truncated: false, omittedBytes: 0,
  }));
  scenario.transcribe({ user: "Check build" }, { kind: "thought", stepId: "r1", text: "Check logs first" },
    { kind: "command", stepId: "call_1", toolKind: "command", target: "make check", command: "make check", head: "ok", tail: null, truncated: false, omittedBytes: 0 },
    { kind: "command", stepId: "call_2", toolKind: "command", target: "npm test", command: "npm test", head: "", tail: null, truncated: false, omittedBytes: 0, interrupted: true },
    { kind: "command", stepId: "call_3", toolKind: "command", target: "cargo build", command: "cargo build", head: "", tail: null, truncated: false, omittedBytes: 0, background: true },
    ...reads, reply("Build passed"), { kind: "prompt", promptKind: "question", text: "What next?", options: ["Fix tests", "Write docs"], action: { kind: "sendText" } });
  await flow.locator(".conversation-prompt", { hasText: "What next?" }).waitFor();
  const steps = flow.locator(".conversation-steps");
  const summaryButton = steps.locator(":scope > button");
  const summaryText = await summaryButton.textContent();
  assert.match(summaryText ?? "", /Ran 17 commands/i, "Count every command once, including the fourteen reads.");
  await summaryButton.click();
  await steps.locator('[data-kind="command"] > button').click();
  const historyPanel = steps.getByLabel("Conversation steps");
  await checkStepPanel(historyPanel, true);
  for (const state of ["Interrupted", "Running in background"]) {
    const badge = historyPanel.getByText(state, { exact: true });
    await badge.scrollIntoViewIfNeeded();
    assert.ok(await inWindow(badge), state + " outside viewport");
  }
  await historyPanel.getByRole("button", { name: /npm test/i }).click();
  assert.equal(await historyPanel.getByText("(no output)").count(), 0);
  await summaryButton.scrollIntoViewIfNeeded();
  await shot("steps");
  await summaryButton.click();
  await historyPanel.waitFor({ state: "hidden" });
  step("Command groups expand into a bounded, scrollable list with interruption and background states");

  await box.fill("Draft text");
  const card = flow.locator(".conversation-prompt");
  await card.getByRole("button", { name: "Write docs", exact: true }).click();
  await flow.locator(".conversation-bubble", { hasText: "Write docs" }).waitFor();
  assert.deepEqual(sent(), ["Check build", "Write docs"]);
  assert.equal(await box.inputValue(), "Draft text");
  assert.deepEqual(await card.getByRole("button").evaluateAll(list => list.map(el => (el as HTMLButtonElement).disabled)), [true, true]);
  step("Prompt option sends to Manager, preserves draft, and disables answered buttons");
  await box.fill("");

  await toEnd();
  assert.equal(await page.getByRole("button", { name: /^Jump to latest/ }).count(), 0,
    "Resume following when the expanded history collapses and all messages fit again, even if the browser emits no scroll event.");
  scenario.transcribe({ user: "Write docs" }, reply("Which next?", ["Fix build", "Write docs"]));
  const options = flow.locator(".manager-reply + .conversation-options").last();
  await options.waitFor();
  await page.waitForTimeout(200);
  assert.ok(await visible(options), "New options outside viewport");
  await options.getByRole("button", { name: "Fix build", exact: true }).click();
  await flow.locator(".conversation-bubble", { hasText: "Fix build" }).waitFor();
  assert.deepEqual(await options.getByRole("button").evaluateAll(list => list.map(el => (el as HTMLButtonElement).disabled)), [true, true]);
  step("Manager text options render inline and disable after answer");

  await toEnd();
  control.heldSends = [];
  await box.fill("Check signup page");
  await page.keyboard.press("Enter");
  for (const deadline = Date.now() + 8000; control.managerInput.length < 4; await page.waitForTimeout(20))
    assert.ok(Date.now() < deadline, "Input did not reach Manager terminal");
  await page.waitForTimeout(20);
  scenario.transcribe(reply("Which login part?", ["Fix CSS", "Fix validation"]));
  const late = flow.locator(".manager-reply + .conversation-options").last();
  await late.getByRole("button", { name: "Fix CSS", exact: true }).waitFor();
  const held = control.heldSends.splice(0);
  control.heldSends = undefined;
  held.forEach(finish => finish());
  await flow.locator(".conversation-bubble", { hasText: "Check signup page" }).waitFor();
  await page.waitForTimeout(200);
  assert.deepEqual(await late.getByRole("button").evaluateAll(list => list.map(el => (el as HTMLButtonElement).disabled)), [false, false]);
  step("New options stay enabled when earlier user message arrives late");

  await toEnd();
  scenario.transcribe({ user: "Check signup page" }, reply("Quick question"),
    { kind: "prompt", promptKind: "question", text: "Which next?", options: ["Fix build", "Write docs"], action: { kind: "openTerminal", terminal } },
    reply("Long reply\n\n" + "Another paragraph in the build log.\n\n".repeat(40)));
  const question = flow.locator(".conversation-prompt", { hasText: "Which next?" }).last();
  await flow.locator(".manager-reply", { hasText: "Long reply" }).waitFor();
  await question.evaluate(el => el.scrollIntoView({ block: "start" }));
  await page.waitForTimeout(200);
  const jump = page.getByRole("button", { name: /^Jump to latest/ });
  await jump.waitFor();
  await checkJumpPosition(jump);
  const sendsBeforeCompletion = sent();
  await box.fill("Please run ");
  await page.keyboard.type("$");
  const skillRows = skills.getByRole("option");
  await skills.getByRole("option", { name: /release-check/ }).waitFor();
  assert.equal(await commands.count(), 0, "Show only skills after a dollar trigger.");
  await checkSuggestionBounds(suggestions);
  const count = await skillRows.count();
  assert.ok(await suggestions.evaluate(el => el.scrollHeight > el.clientHeight), "Keep long suggestion lists scrollable inside the popup.");
  const conversationTop = await flow.evaluate(el => el.scrollTop);
  await box.press("ArrowDown");
  if (size === "1280x800") await shot("composer-skills");
  for (let index = 2; index < count; index++) await box.press("ArrowDown");
  const last = skillRows.last();
  assert.equal(await last.getAttribute("aria-selected"), "true", "Move selection down through the skills when ArrowDown is pressed.");
  assert.ok(await last.evaluate(el => {
    const menu = el.closest('[role="listbox"]')!;
    const row = el.getBoundingClientRect(), bounds = menu.getBoundingClientRect();
    return menu.scrollTop > 0 && row.top >= bounds.top && row.bottom <= bounds.bottom + 1;
  }), "Scroll the selected skill fully into the popup viewport as the user navigates with the keyboard.");
  assert.equal(await flow.evaluate(el => el.scrollTop), conversationTop, "Keep the conversation in place while scrolling the suggestions.");
  await box.press("ArrowUp");
  const selected = skillRows.nth(count - 2);
  assert.equal(await selected.getAttribute("aria-selected"), "true", "Move the highlight back one skill when ArrowUp is pressed.");
  const label = (await selected.innerText()).match(/\$[a-z0-9-]+/)?.[0];
  assert.ok(label, "Display the Codex dollar prefix on each skill.");
  await box.press("Tab");
  assert.equal(await box.inputValue(), "Please run " + label + " ", "Tab should insert the selected Codex skill and a space.");
  await suggestions.waitFor({ state: "hidden" });
  assert.deepEqual(sent(), sendsBeforeCompletion, "Completing a skill must leave the draft unsent.");
  await box.fill("");
  step("Dollar suggestions stay above the composer and scroll with keyboard selection while the conversation stays in place");
  scenario.transcribe(reply("Additional build output arrived."));
  await page.getByRole("button", { name: /^Jump to latest.*New messages/ }).waitFor();
  await checkJumpPosition(jump);
  await shot("jump-to-latest");
  await jump.click();
  await jump.waitFor({ state: "hidden" });
  assert.ok(await flow.evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight < 3),
    "Scroll to the latest message before hiding Jump to latest.");
  await question.evaluate(el => el.scrollIntoView({ block: "start" }));
  await jump.waitFor();
  const before = await flow.evaluate(el => el.scrollTop);
  await question.getByRole("button", { name: "Open terminal", exact: true }).click();
  const leaf = terminalView.getByRole("region", { name: "Manager terminal screen" });
  await leaf.waitFor();
  await page.waitForFunction(() => document.querySelector(".manager-terminal .pane-title small")?.textContent?.includes("×"));
  await page.waitForTimeout(300);
  assert.deepEqual(panes.attached.at(-1), { paneId: "session:demo", label: "troupe-session", hcMachineId: null, hcTerminalId: "primary/m1" });
  assert.ok(await visible(terminalView.getByRole("button", { name: "Back to chat", exact: true })), "Back to chat outside viewport");
  assert.ok(await visible(leaf.locator(".pane-screen")), "Manager terminal screen outside viewport");
  assert.ok(await leaf.locator(".xterm-viewport").evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight < 2), "Manager terminal not scrolled to bottom");
  await leaf.locator(".pane-screen").click();
  await page.keyboard.type("1");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(300);
  assert.equal(panes.typed.join(""), "1\r");
  assert.deepEqual(sent(), ["Check build", "Write docs", "Fix build", "Check signup page"]);
  step("Open terminal mounts interactive Manager terminal and Back to chat returns to scroll offset");
  await shot("terminal");
  await terminalView.getByRole("button", { name: "Back to chat", exact: true }).click();
  await question.waitFor();
  await page.waitForTimeout(200);
  assert.equal(await flow.evaluate(el => el.scrollTop), before, "Scroll position lost after Back to chat");

  const reason = "Transcript unavailable: 4 unrecognized entries";
  scenario.update({ conversationState: { kind: "terminalFallback", reason } });
  await leaf.waitFor();
  await page.waitForTimeout(300);
  const notice = terminalView.locator(":scope > header [role=status]");
  assert.equal(await notice.textContent(), reason);
  assert.ok(await visible(notice), "Fallback reason outside viewport");
  assert.ok(await visible(leaf.locator(".pane-screen")), "Fallback terminal outside viewport");
  assert.equal(await box.isEnabled(), true);
  step("Terminal fallback keeps status, terminal screen, and input visible");
  await shot("fallback");
  scenario.update({ conversationState: { kind: "ready" } });
  await terminalView.waitFor({ state: "detached" });

  await toEnd();
  const sendBox = await foot.getByRole("button", { name: "Send", exact: true }).boundingBox();
  const started = new Date(Date.now() - 65000).toISOString();
  scenario.update({ conversationState: { kind: "replying" }, replyStartedAt: started });
  scenario.transcribe({ user: "Inspect current task" },
    { kind: "command", stepId: "read-current", command: "Read src/current-task.ts", toolKind: "read", toolName: "Read",
      target: "src/current-task.ts", startedAt: started, running: true, head: "", tail: null, truncated: false, omittedBytes: 0 });
  const progress = flow.locator(".reply-progress");
  await progress.getByText(/^Working for 1m \d+s$/).waitFor();
  const stop = foot.getByRole("button", { name: "Stop generation", exact: true });
  await page.mouse.move(0, 0);
  assert.ok(await usesColorToken(stop, "backgroundColor", "--red-soft") && await usesColorToken(stop, "color", "--red"),
    "Use the soft red background with a red foreground for Stop generation.");
  assert.ok(await stop.locator("svg rect[rx][fill=currentColor]").isVisible(), "Use a solid rounded square for Stop generation.");
  const key = composer.locator(".composer-queue-hint kbd").first();
  assert.ok(await usesColorToken(key, "color", "--muted-foreground"));
  assert.ok(await usesColorToken(key, "backgroundColor", "--hover-subtle"));
  const replyingContrast = await checkComposerContrast(composer);
  step(`Composer contrast at rest and while replying, minimum ${Math.min(restingContrast, replyingContrast).toFixed(2)}:1`);
  const stopBox = await stop.boundingBox();
  assert.ok(sendBox && stopBox && (["x", "y", "height", "width"] as const).every(axis => Math.abs(stopBox[axis] - sendBox[axis]) <= 1),
    "Use the Send button's existing slot for Stop generation so the composer keeps its size and alignment.");
  await checkComposerRow(composer);
  await question.evaluate(el => el.scrollIntoView({ block: "start" }));
  await page.getByRole("button", { name: /^Jump to latest.*Replying/ }).waitFor();
  await checkJumpPosition(jump);
  await jump.click();
  await jump.waitFor({ state: "hidden" });
  const currentSteps = progress.getByRole("button", { name: "Toggle current steps", exact: true });
  await currentSteps.click();
  await progress.locator('.trace-node[data-kind="command"] > button').click();
  const currentPanel = progress.getByLabel("Conversation steps");
  await checkStepPanel(currentPanel);
  const badge = currentPanel.getByText("Running", { exact: true });
  await badge.waitFor();
  assert.ok(await usesColorToken(badge, "color", "--blue-foreground"), "Running commands use active blue");
  const runningRead = currentPanel.getByRole("button", { name: /current-task\.ts/i });
  await runningRead.click();
  await currentPanel.locator(".step-detail").getByText("Read src/current-task.ts", { exact: true }).waitFor();
  await toEnd();
  assert.ok(await visible(currentSteps) && await inWindow(stop), "Keep the active turn controls and Stop generation reachable together.");
  await shot("running-steps");
  await currentSteps.click();
  await progress.getByRole("button", { name: /Terminal/i }).click();
  const preview = progress.getByLabel("Manager terminal preview");
  await preview.getByText("Enter select").waitFor();
  await page.waitForTimeout(300);
  assert.ok(await visible(preview), "Terminal preview outside viewport");
  assert.ok(await preview.evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight < 2), "Terminal preview not scrolled to bottom");
  step("Active turn shows a running tool, a separate terminal preview, and Stop generation in the Send slot");
  await shot("replying");
  control.handle("conversation.interrupt", () => null);
  await stop.click();
  const stopping = foot.getByRole("button", { name: "Stopping...", exact: true });
  const spinner = stopping.locator("svg");
  assert.ok(await stopping.isDisabled());
  assert.equal(await spinner.evaluate(el => getComputedStyle(el).animationName), "composer-spin");
  await page.emulateMedia({ reducedMotion: "reduce" });
  assert.equal(await spinner.evaluate(el => getComputedStyle(el).animationName), "none", "Disable spinner rotation with reduced motion.");
  await page.emulateMedia({ reducedMotion: null });
  scenario.update({ conversationState: { kind: "ready" }, replyStartedAt: undefined });
  await stopping.waitFor({ state: "detached" });
  step("Stop uses a solid rounded square and respects reduced motion while stopping");

  await toEnd();
  scenario.update({ managerState: { kind: "known", activity: { kind: "blocked", reason: "error", message: "CLI exited", actions: ["relaunch"], quotaExhausted: null } } });
  await button("Relaunch Manager").waitFor();
  await page.waitForTimeout(200);
  assert.ok(await visible(button("Relaunch Manager")), "Relaunch Manager outside viewport");
  await shot("relaunch");
  await button("Relaunch Manager").click();
  await button("Relaunch Manager").waitFor({ state: "detached" });
  assert.equal(control.requests.filter(request => request.method === "session.relaunch").length, 1);
  assert.equal(await box.isEnabled(), true);
  step("Relaunch Manager recovers session cleanly");

  await toEnd();
  scenario.start();
  const note = flow.locator(".chat-exec-card");
  await note.waitFor();
  assert.equal(await flow.locator(".active-batch, .batch-card").count(), 0);
  const role = (id: string, agent: string, hcTerminalId: string) => ({ ...pane(id, agent, hcTerminalId), role: { roleId: "role:rd", agent } });
  const blocked = { ...role("pane:rd2", "rd2", "spare/t4"), machineId: other, terminal: { machineId: other, hcTerminalId: "spare/t4" } };
  scenario.arrange([role("pane:rd", "rd", "primary/t3"), blocked],
    { kind: "split", direction: "horizontal", ratio: 0.5, first: { kind: "leaf", paneId: "pane:rd" }, second: { kind: "leaf", paneId: "pane:rd2" } });
  const task = page.locator(".sidebar-task:has(.tree-task-row.active)");
  await task.locator(".mini-role-dots .dot").nth(1).waitFor();
  assert.equal(await task.locator(".tree-caret-btn").getAttribute("aria-expanded"), "false",
    "Starting Role instances must keep a new task folded");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: {
    ...blocked, state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Please confirm", actions: ["openTerminal"] } },
  } } } });
  await button("1 waiting").waitFor();
  assert.ok(await page.locator(".sidebar-head").evaluate(head => {
    const status = head.previousElementSibling?.querySelector(".control-status [role=status]");
    const row = head.getBoundingClientRect();
    return status?.textContent === "Connected" && status.getBoundingClientRect().bottom <= row.top
      && row.top === 44 && row.height <= 32 && head.scrollWidth <= head.clientWidth + 1;
  }), "Keep Connected in the window bar and show the waiting pill directly below it");
  step("Pending waiting pill appears below Connected");
  await button("1 waiting").click();
  const split = page.locator("section.right-split");
  await split.waitFor();
  assert.equal(await split.getAttribute("aria-label"), "Pane rd2");
  assert.equal(await task.locator(".tree-caret-btn").getAttribute("aria-expanded"), "true");
  await task.locator(".role-summary-pill[aria-current]:visible, .instance-pill[aria-current]:visible").waitFor();
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Split view overflows horizontally");
  const checkSplitStatuses = async (saveScreenshot: boolean) => {
    await checkComposerRow(composer);
    scenario.update({ conversationState: { kind: "stopped" } });
    await composer.getByText("Manager stopped", { exact: true }).waitFor();
    await checkComposerRow(composer);
    const detail = "Permission required to update " + "very-long-filename".repeat(4);
    scenario.update({ conversationState: { kind: "ready" },
      managerState: { kind: "known", activity: { kind: "blocked", reason: "permission", message: detail, actions: ["openTerminal"] } } });
    await composer.locator(".manager-status", { hasText: detail }).waitFor();
    await checkComposerRow(composer);
    if (saveScreenshot) await shot("composer-split-status");
    step(`Composer fits with no status, a stopped status, and a long permission message at ${await foot.evaluate(el => el.getBoundingClientRect().width)}px content width`);
    scenario.update({ managerState: { kind: "known", activity: { kind: "idle" } } });
    await composer.locator(".manager-status").waitFor({ state: "detached" });
  };
  await checkSplitStatuses(size === "1120x800");
  if (size === "800x600") {
    scenario.update({ contextUsage: { usedTokens: 80000, contextWindow: 100000, updatedAt: new Date().toISOString() } });
    const usage = foot.locator(".composer-context-usage");
    await usage.waitFor();
    await checkComposerRow(composer);
    assert.ok(await usage.evaluate(el => {
      const row = el.closest(".composer-foot")!;
      const bounds = el.getBoundingClientRect();
      return bounds.top >= row.querySelector(".composer-send")!.getBoundingClientRect().bottom
        && bounds.right <= row.getBoundingClientRect().right + 1 && bounds.left >= row.getBoundingClientRect().left - 1;
    }), "Move context usage below the controls when the split would squeeze the model out of view.");
    await shot("composer-narrow-usage");
    scenario.update({ contextUsage: null });
    await usage.waitFor({ state: "detached" });
  }
  if (size === "1280x800") {
    const divider = page.getByRole("separator", { name: "Resize right panel" });
    const before = await foot.evaluate(el => el.getBoundingClientRect().width);
    for (let i = 0; i < 3; i++) await divider.press("Shift+ArrowLeft");
    const width = await foot.evaluate(el => el.getBoundingClientRect().width);
    assert.equal(before - width, 3 * RESIZE_KEY_LARGE_STEP, "Allow three full resize steps before reaching the right panel limit");
    assert.ok(width >= 325 && width <= 380, `Resize the right panel to exercise a 325–380px composer content width (measured ${width}px).`);
    await checkSplitStatuses(true);
    await divider.press("Enter");
  }
  const columns = Array.from({ length: 24 }, (_, i) => "Column-" + i);
  const report = [
    "## Results", "", "See @rd for details.", "", "```text", "abcdef".repeat(160), "```", "",
    columns.join(" | "), columns.map(() => "---").join(" | "), columns.join(" | "),
  ].join("\n");
  control.emit({ kind: "conversationAppended", entry: { id: "entry:markdown", turnId: "turn:markdown", sessionId: "session:demo",
    createdAt: new Date().toISOString(), content: { kind: "roleReport", paneId: "pane:rd2", text: report, fileIds: [] } } });
  await split.getByRole("tab", { name: "Handoff" }).click();
  for (const panel of [flow, split]) {
    const markdown = panel.locator(".markdown-content").filter({ has: page.getByRole("heading", { name: "Results" }) });
    await markdown.waitFor({ state: "attached" });
    assert.ok(await markdown.evaluate(el => {
      const panel = el.closest(".conversation-scroll, .standby-scroll")!;
      const scrollsInside = (element: Element | null) => {
        for (let node = element; node && node !== el; node = node.parentElement) {
          if (["auto", "scroll"].includes(getComputedStyle(node).overflowX) && node.clientWidth > 0 && node.scrollWidth > node.clientWidth) return true;
        }
        return false;
      };
      return panel.scrollWidth <= panel.clientWidth + 1 && scrollsInside(el.querySelector("pre")) && scrollsInside(el.querySelector("table"));
    }), "Wide Markdown code and tables must scroll inside the chat or Handoff panel");
  }
  await shot("markdown-handoff");
  const handoffMention = split.locator(".markdown-content .inline-mention");
  assert.deepEqual(await handoffMention.evaluate(el => ({
    text: el.textContent,
    prefix: el.querySelector(".inline-mention-prefix")?.textContent ?? null,
    hasAt: el.dataset.hasAt ?? null,
    before: getComputedStyle(el, "::before").content,
  })), { text: "@rd", prefix: "@", hasAt: "true", before: "none" });
  await handoffMention.click();
  await page.getByRole("region", { name: "Pane rd", exact: true }).getByRole("tab", { name: "Terminal", selected: true }).waitFor();
  step("Markdown in chat and Handoff contains code and table overflow and opens the mentioned Pane");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: blocked } } });
  await button("1 waiting").waitFor({ state: "detached" });
  assert.equal(await page.locator(".sidebar-head").count(), 0, "Remove the empty reminder row after the Pane unblocks");
  assert.equal((await page.locator(".sidebar-workspace-split").boundingBox())!.y, 44);
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await split.waitFor({ state: "detached" });
  step("Waiting badge jumps to blocked pane in Right Split and closes back to full-width chat");

  await checkMarkdownTables(page, flow, size, scenario, shot);
  step("Markdown tables render card hierarchy, wide column scrolling, hover Copy states and reduced motion");

  await toEnd();
  const prompt = "Bash: rm -rf build/" + "long-segment-".repeat(25) + "\n  1. Yes\n  2. No";
  control.emit({ kind: "conversationAppended", entry: { id: "entry:answer", turnId: "turn:answer", sessionId: "session:demo",
    createdAt: new Date().toISOString(), content: { kind: "managerAnswered", paneId: "pane:rd2", prompt, option: "2 enter" } } });
  const answered = flow.getByRole("complementary", { name: "Manager answered" });
  await answered.waitFor();
  await page.waitForTimeout(200);
  assert.equal(await answered.locator("header span").textContent(), "rd2 (RD frontend)");
  assert.equal(await answered.locator(":scope > p").first().textContent(), prompt);
  assert.equal(await answered.locator("code").textContent(), "2 enter");
  assert.ok(await answered.evaluate(el => {
    const view = el.closest(".conversation-scroll")!.getBoundingClientRect(), item = el.getBoundingClientRect();
    return el.scrollWidth <= el.clientWidth + 1 && item.left >= view.left - 1 && item.right <= view.right + 1 && item.right <= window.innerWidth + 1;
  }), "Manager answered card overflows horizontally");
  await shot("answered");
  await answered.getByRole("button", { name: "Open terminal", exact: true }).click();
  await split.waitFor();
  assert.equal(await split.getAttribute("aria-label"), "Pane rd2");
  await page.waitForTimeout(200);
  await shot("answered-terminal");
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  step("Manager answered opens target role terminal in Right Split without overflow");

  scenario.update({ phase: "delivered" });
  const archiveAction = page.locator(".closure-strip").getByRole("button", { name: "Archive", exact: true });
  for (const view of ["chat", "board"]) {
    if (view === "board") await page.locator(".chat-exec-card-main").click();
    await page.locator(`.stage-split[data-active-view="${view}"]`).waitFor();
    assert.equal(await page.locator(".topbar-right .badge, .topbar-right .btn-primary").count(), 0);
    assert.equal(await page.locator(".archive-progress").count(), 0);
    assert.ok(await inWindow(archiveAction), `Keep Archive visible in ${view}.`);
    await archiveAction.click();
    const confirmation = page.getByRole("dialog");
    assert.equal(await confirmation.getByRole("button", { name: "Cancel" }).evaluate(el => el === document.activeElement), true);
    await page.keyboard.press("Escape");
    await confirmation.waitFor({ state: "detached" });
  }
  await button("Chat").click();
  assert.equal(control.requests.filter(request => request.method === "worktree.archive").length, 0);
  const failure = "Could not stop the Manager.";
  control.handle("worktree.abandon", () => { throw new FakeRpcError(failure, -32602); });
  const releaseAbandon = control.hold("worktree.abandon");
  await (await taskMenuItem(page, "Abandon task...")).click();
  const pendingDialog = page.locator("dialog.confirm-dialog");
  await pendingDialog.getByRole("button", { name: "Abandon task" }).click();
  assert.ok(await pendingDialog.getByRole("button", { name: "Cancel" }).isDisabled());
  assert.ok(await pendingDialog.evaluate(dialog => document.activeElement === dialog),
    "Focus the confirmation dialog before disabling its buttons.");
  await page.keyboard.press("Control+,");
  assert.ok(await page.getByRole("region", { name: "Manager conversation" }).isVisible());
  releaseAbandon();
  await pendingDialog.getByText(failure, { exact: true }).waitFor();
  await pendingDialog.getByRole("button", { name: "Cancel" }).click();
  step("Pending confirmation retains focus and shows the RPC error after the Settings shortcut");

  const blockedReason = "/worktrees/" + "very-long-folder-name-".repeat(16) + "(process 12345: git ls-remote origin refs/heads/integration/" + "release-".repeat(4) + ")";
  const archiveBlocker = { status: "blocked", step: "checkDirectories", reason: blockedReason, waitingMachineId: null } as const;
  scenario.updateWorktree({ archiveProgress: archiveBlocker });
  const archiving = page.locator(".archive-progress");
  const again = button("Retry archive");
  await again.waitFor();
  const checkArchiveFit = async () => {
    assert.ok(await again.evaluate(el => {
      const { width, height } = el.getBoundingClientRect();
      return height > 0 && height <= 36 && width > height;
    }), "Keep Retry archive on one line next to the blocker");
    assert.ok(await inWindow(again), "Keep Retry archive in the viewport");
    assert.ok(await archiving.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= window.innerWidth + 1),
      "Wrap long paths and process commands inside the archive banner");
  };
  await checkArchiveFit();
  await shot("archive-blocked");
  await again.click();
  await archiving.getByText("Archiving · Checking folders and PRs", { exact: true }).waitFor();
  assert.equal(control.requests.filter(request => request.method === "worktree.archive").length, 1);
  scenario.updateWorktree({ archiveProgress: archiveBlocker });
  const receipt = archiving.getByText(/^Still paused · Checked \d{2}:\d{2}:\d{2} \(attempt 1\)$/);
  await receipt.waitFor();
  await checkArchiveFit();
  assert.ok(await inWindow(receipt), "Keep the retry receipt in the viewport");
  const receiptLines = await receipt.evaluate(el => {
    const text = document.createRange();
    text.selectNodeContents(el);
    return [...new Set(Array.from(text.getClientRects(), box => Math.round(box.top)))];
  });
  assert.equal(receiptLines.length, 1, "Keep the retry receipt on one line below the blocker");
  await shot("archive-retried");
  await page.getByRole("alert").filter({ hasText: "Archive is still paused" }).getByRole("button", { name: "Dismiss notification" }).click();
  step("Long command, retry receipt and Retry archive button fit without horizontal overflow");

  const holders = Array.from({ length: 24 }, (_, i) => ({
    machineId: local, pid: 1000 + i, started: String(2000 + i),
    cwd: "/worktrees/" + "very-long-folder-".repeat(20) + i, command: "node " + "long-script-name-".repeat(12) + i,
  }));
  scenario.updateWorktree({ archiveProgress: { ...archiveBlocker, holders } });
  await button("Stop processes & retry").click();
  const confirmStop = archiving.getByRole("region", { name: "Confirm process stop" });
  const holderList = confirmStop.getByRole("list", { name: "Processes holding folders" });
  await confirmStop.getByText("Stop 24 processes holding these folders and retry?").waitFor();
  assert.equal(await holderList.getByRole("listitem").count(), holders.length);
  for (const target of [holderList, button("Confirm stop & retry"), confirmStop.getByRole("button", { name: "Cancel" })]) {
    assert.ok(await inWindow(target) && await target.evaluate(el => {
      const rect = el.getBoundingClientRect(), card = el.closest(".archive-progress")!;
      const bounds = card.getBoundingClientRect();
      return el.scrollWidth <= el.clientWidth + 1 && card.scrollWidth <= card.clientWidth + 1
        && rect.top >= bounds.top && rect.bottom <= bounds.bottom && rect.left >= bounds.left && rect.right <= bounds.right;
    }), "Keep the complete process list viewport and both confirmation buttons visible inside the archive card.");
  }
  assert.ok(await holderList.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    const reachedLast = el.scrollTop > 0 && el.lastElementChild!.getBoundingClientRect().bottom <= el.getBoundingClientRect().bottom + 1;
    el.scrollTop = 0;
    return reachedLast && el.clientHeight >= 72;
  }), "Reserve at least 72px for the process list and let users scroll to the last holder without moving the confirmation buttons.");
  await shot("archive-stop-confirmation");
  await page.keyboard.press("Escape");
  await confirmStop.waitFor({ state: "detached" });
  step("Scrollable archive process list and inline confirmation actions fit within the archive card");

  const run = "/runs/" + "very-long-folder-".repeat(16) + "/0123456789abcdef/";
  const text = Array.from({ length: 80 }, (_, line) => "Result line " + (line + 1)).join("\n");
  control.handle("archive.readFile", () => ({ base64: Buffer.from(text).toString("base64"), nextOffset: null }));
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: {
    ...blocked, state: { kind: "unknown", reason: "offline", lastLines: [] },
  } } } });
  scenario.archive({ outcome: "merged", pending: [{ machineId: local, description: "Delete branch" }, { machineId: other, description: "Stop terminal" }],
    files: [{ id: "role", path: run + "panes/rd/role.md", byteSize: "1100000", copied: false },
      { id: "report", path: run + "panes/rd/report.md", byteSize: "7", copied: false },
      { id: "summary", path: run + "delivery-summary.md", byteSize: String(Buffer.byteLength(text)), copied: true }],
    prs: [{ branch: "troupe/rd/1-feature", prUrl: "https://github.com/team/troupe/pull/3", state: "merged" }],
    leftovers: [{ id: "leftover-0", machineId: "machine:primary", path: "/repo", branch: "troupe/rd2/1-feature" }],
    screens: [{ paneId: "pane:rd", screen }], managerScreen: screen, summary: ["rd switched from dev to backup"] });
  const summary = page.getByLabel("Archive summary", { exact: true });
  const details = summary.getByRole("button", { name: "Details", exact: true });
  const record = page.getByRole("region", { name: "Archive record" });
  await details.waitFor();
  assert.equal(await page.locator(".topbar-right .badge").textContent(), "Archived",
    "Show the archived Session phase before counting pending offline Panes in the topbar.");
  assert.equal(await answered.locator(":scope > p").first().textContent(), prompt);
  assert.equal(await answered.getByRole("button", { name: "Open terminal", exact: true }).count(), 0,
    "Remove the Open terminal action from Manager answered cards in archived Sessions.");
  const archivedReport = flow.locator(".markdown-content").filter({ has: page.getByRole("heading", { name: "Results" }) });
  assert.match(await archivedReport.textContent() ?? "", /See @rd for details/);
  assert.equal(await archivedReport.getByRole("button", { name: "rd", exact: true }).count(), 0,
    "Render archived report mentions as text by disabling live Pane navigation in the conversation.");
  step("Archived badge and read-only Manager answers and mentions survive pending offline Pane cleanup");
  assert.equal(await record.count(), 0);
  for (const label of ["Archive · Merged", "3 files", "1 PR", "2 pending", "1 leftover"])
    await summary.getByText(label, { exact: true }).waitFor();
  assert.ok(await summary.evaluate(el => {
    const bounds = el.getBoundingClientRect();
    const chat = document.querySelector(".conversation-scroll")!.getBoundingClientRect();
    return el.scrollWidth <= el.clientWidth + 1 && (innerWidth < 1200 || bounds.height <= 42)
      && bounds.bottom <= chat.top + 1 && chat.height > innerHeight / 2;
  }), "Keep the collapsed archive summary above the conversation on one desktop line");
  await page.locator(".toast-stack").waitFor({ state: "hidden" });
  await shot("archived-summary");
  await details.click();
  await record.waitFor();
  await page.getByRole("tablist", { name: "Right sidebar tabs" }).getByRole("tab", { name: "Archive", selected: true }).waitFor();
  assert.ok(await record.evaluate(el => {
    const box = el.getBoundingClientRect();
    const chat = document.querySelector(".conversation-scroll")!.getBoundingClientRect();
    const summary = document.querySelector(".archive-summary-bar")!;
    const body = el.querySelector(".archive-split-body")!;
    return box.left >= chat.right - 1 && box.right <= innerWidth + 1 && box.height > 0 && chat.width > 0
      && summary.getBoundingClientRect().right <= box.left
      && [document.documentElement, summary, body].every(part => part.scrollWidth <= part.clientWidth + 1);
  }), "Fit the archive panel beside the visible conversation without horizontal overflow");
  if (page.viewportSize()!.width >= 1200) {
    const separator = page.getByRole("separator", { name: "Resize right panel" });
    const divider = (await separator.boundingBox())!;
    const width = (await record.boundingBox())!.width;
    await page.mouse.move(divider.x + divider.width / 2, divider.y + divider.height / 2);
    await page.mouse.down();
    await page.mouse.move(divider.x + divider.width / 2 + 25, divider.y + divider.height / 2, { steps: 5 });
    await page.mouse.up();
    assert.ok((await record.boundingBox())!.width < width - 10, "Dragging the separator must resize the archive record");
  }
  await shot("archive-details");
  const paths = record.getByRole("list", { name: "Result files" }).locator("[title^='/runs/']");
  assert.deepEqual(await paths.allTextContents(), ["delivery-summary.md", "panes/rd/report.md", "panes/rd/role.md"]);
  assert.equal(await paths.first().getAttribute("title"), run + "delivery-summary.md");
  for (const expected of ["1 pending cleanup item waiting for Control plane to come online", "1 pending cleanup item waiting for Unregistered machine " + other + " to come online"]) {
    const line = record.getByText(expected, { exact: true });
    await line.scrollIntoViewIfNeeded();
    assert.ok(await inWindow(line), expected + " outside viewport");
    assert.ok(await line.evaluate(el => el.scrollWidth <= el.clientWidth + 1
      && el.getBoundingClientRect().right <= el.closest(".archive-split")!.getBoundingClientRect().right + 1), expected + " overflows archive record");
  }
  assert.equal((await record.textContent())!.includes(local), false, "Archive record leaked control plane hc core ID");
  const archived = page.getByRole("navigation", { name: "Projects and Tasks" }).locator(".archived-sessions > summary");
  assert.equal(await archived.textContent(), "Archived (1)");
  const opener = record.getByRole("button", { name: "Open", exact: true });
  await opener.click();
  const opened = record.locator(".archive-file");
  await opened.waitFor();
  await opened.scrollIntoViewIfNeeded();
  assert.equal(await opened.textContent(), text);
  assert.ok(await record.evaluate(el => el.scrollWidth <= el.clientWidth + 1), "Archive record overflows horizontally");
  await shot("archived");
  await page.locator(".archived-sessions button", { hasText: "Fix login" }).click();
  assert.ok(await opened.isVisible(), "Re-selecting archived session lost opened file");
  await record.getByRole("list", { name: "Result files" }).getByRole("button", { name: "Close", exact: true }).click();
  await opened.waitFor({ state: "detached" });
  await summary.getByRole("button", { name: "Hide details" }).click();
  await record.waitFor({ state: "detached" });
  step("Archived record renders cleanly with Control plane / Unregistered machine labels and retains open file");
  await checkProjectActions(page, size, scenario);
}

async function checkTurnTrace() {
  let task: ReturnType<typeof sessionScenario>;
  await eachWindow(() => {
    task = sessionScenario();
    const start = Date.now() - 47000;
    const at = (seconds: number) => new Date(start + seconds * 1000).toISOString();
    addProfile(task, { machine: "gpu-box-01-prod-01-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05-extra-long-context" });
    task.update({ name: "Check the release build", currentProfileId: "cli-profile:dev",
      conversationState: { kind: "replying" }, replyStartedAt: at(0),
      managerState: { kind: "known", activity: { kind: "working" } } });
    const commands = ["git status", "npm test", "npm run lint", "npm run build", "git diff --check", "npm test -- --runInBand"];
    task.transcribe({ user: "Check the release build and investigate the failed test." },
      { kind: "thought", stepId: "plan", text: "Compare a clean run with the failing build." },
      { kind: "progress", stepId: "update", text: "The build passed. I’m checking whether the timeout is reproducible." },
      ...commands.map((command, index) => ({ kind: "command" as const, stepId: "run-" + index, command, failed: index === 1,
        head: index === 1 ? "Test timed out" : "OK", truncated: false, omittedBytes: 0,
        startedAt: at(index), finishedAt: at(index + 10) })),
      { kind: "subagent", stepId: "review", text: "/root/feedback" });
    return task.control;
  }, async (page, size, out) => {
    const live = page.locator(".reply-progress");
    const trace = page.locator(".trace-rail");
    const completed = page.locator(".conversation-steps");
    await live.getByText("Delegating /root/feedback", { exact: true }).waitFor();
    assert.equal(await completed.count(), 0, "Keep this reply's commands in the live trace");
    assert.equal(await live.locator(".step-summary").textContent(), "Thought · 1 update · Ran 6 commands · 1 subagent");
    if (size === "800x600") {
      await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
      assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
    }
    const capture = async (state: string, target: Locator) => {
      for (const theme of ["dark", "light"] as const) {
        const name = "turn-trace-" + size + "-" + theme + "-" + state;
        await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
        await page.locator('html[data-theme="' + theme + '"]').waitFor();
        const hover = async (button: Locator, label: string) => {
          await button.hover();
          assert.ok(await button.evaluate(node => node.matches(":hover")), name + " " + label);
          await checkUiBaseline(page, name + "-" + label + "-hover");
        };
        if (state === "collapsed") await hover(completed.locator(":scope > button"), "overview");
        if (state === "expanded") {
          await hover(trace.locator('[data-kind="command"] > button'), "commands");
          await hover(trace.locator('[data-kind="subagent"] > button'), "report");
        }
        if (state === "live-expanded") {
          assert.ok(await usesColorToken(trace.locator(".reply-pulse"), "backgroundColor", "--blue"), name + " active dot must use --blue");
          assert.ok(await usesColorToken(live.locator(".reply-status .reply-pulse"), "backgroundColor", "--blue"));
        }
        await page.mouse.move(0, 0);
        await target.evaluate((el, align) => el.scrollIntoView({ block: align }), state === "report" ? "start" as const : "center" as const);
        await checkUiBaseline(page, name);
        assert.ok(await target.evaluate(el => [el, ...el.querySelectorAll("button, .trace-node, .step-summary, .step-label")]
          .every(it => it.scrollWidth <= it.clientWidth + 1)), name + " must fit without horizontal clipping");
        await page.screenshot({ path: join(out, name + ".png"), animations: "disabled" });
      }
    };
    assert.equal(await trace.count(), 0);
    await capture("live", live);
    await live.getByRole("button", { name: "Toggle current steps" }).click();
    const pulse = trace.locator('[data-kind="subagent"] .reply-pulse');
    await pulse.waitFor();
    await capture("live-expanded", live);
    assert.equal(await pulse.evaluate(el => getComputedStyle(el).animationName), "none");
    task.transcribe({ kind: "subagentResult", stepId: "review", head: "The test passed in isolation. No build errors found.",
      durationMs: 18000, truncated: false, omittedBytes: 0 },
      { reply: "The release build passed. The timing test passed on retry.", replyDurationMs: 59000 });
    task.update({ conversationState: { kind: "ready" }, replyStartedAt: null, managerState: { kind: "known", activity: { kind: "idle" } } });
    await completed.waitFor();
    assert.equal(await live.count(), 0);
    assert.equal(await trace.count(), 0);
    assert.equal(await page.locator(".msg-manager-meta").count(), 1);
    const names = page.locator(".msg-manager-meta :is(.host-chip, .model-id)");
    assert.equal(await names.count(), 2);
    assert.ok(await names.evaluateAll(labels => labels.every(el => el.scrollWidth <= el.clientWidth + 1)),
      "Wrap long Machine and model names in the Manager header");
    await capture("collapsed", completed);
    await completed.locator(":scope > button").click();
    const update = trace.locator(".trace-update p");
    assert.ok(await usesColorToken(update, "color", "--muted-foreground"));
    assert.equal(await update.evaluate(el => getComputedStyle(el).fontSize), "12px");
    const avatar = (await page.locator(".msg-manager-meta .role-avatar").boundingBox())!;
    const dot = (await trace.locator(".trace-dot").first().boundingBox())!;
    assert.equal(avatar.width, 20);
    assert.equal(dot.x + dot.width / 2, avatar.x + avatar.width / 2);
    assert.equal(await trace.evaluate(el => getComputedStyle(el, "::before").width), "2px");
    await capture("expanded", completed);
    await trace.getByRole("button", { name: /View report/ }).click();
    await trace.getByText(/No build errors found/).waitFor();
    await capture("report", completed);
    assert.deepEqual(await trace.evaluate(el => {
      const css = getComputedStyle(el);
      return [css.gap, css.marginTop];
    }), ["8px", "8px"]);
    const icons = trace.locator("button svg");
    assert.ok(await icons.count() > 0);
    assert.ok(await icons.evaluateAll(nodes => nodes.every(el => el.classList.contains("troupe-icon")
      && [14, 16, 18].includes(el.getBoundingClientRect().width))), "Use standard Icon sizes for trace controls");
    const longPath = "/root/" + "investigation/".repeat(20) + "feedback";
    task.transcribe({ user: "Review the failure" }, { kind: "subagent", stepId: "nested", text: longPath },
      { kind: "subagentResult", stepId: "nested", head: "All clear", truncated: false, omittedBytes: 0 },
      { reply: "Done", replyDurationMs: 3000 });
    const nested = completed.nth(1);
    await nested.locator(":scope > button").click();
    await nested.getByRole("button", { name: /View report/ }).click();
    const detail = nested.locator(".step-detail p");
    assert.equal(await detail.textContent(), longPath);
    assert.ok(await detail.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().height > 32));
    await checkUiBaseline(page, "turn-trace-" + size + "-long-path");
  });
}

async function main() {
  await checkTurnTrace();
  await withLayoutBrowser(out, async browser => {
    for (const [width, height] of sizes) {
      const size = width + "x" + height;
      const control = new FakeControl();
      control.controlMachineId = local;
      control.controlVersion = "1.2.3";
      control.buildCommit = "abcdef123456";
      control.buildChannel = "dev";
      const panes = { attached: [] as unknown[], typed: [] as string[] };
      const page = await browser.newPage({ viewport: { width, height } });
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
      await page.exposeFunction("readManager", async () => screen.replaceAll("\r\n", "\n"));
      await page.exposeFunction("attachPane", (request: { paneId: string; label?: string; hcMachineId: string | null; hcTerminalId: string }) => {
        panes.attached.push({ paneId: request.paneId, label: request.label, hcMachineId: request.hcMachineId, hcTerminalId: request.hcTerminalId });
      });
      await page.exposeFunction("paneInput", (bytes: number[]) => { panes.typed.push(Buffer.from(bytes).toString()); });
      await page.addInitScript(([text]) => {
        const page = window as any;
        page.pipes = {};
        let next = 0;
        page.troupe = {
          readPreparation: async () => "",
          readManagerTerminal: () => page.readManager(),
          files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
          machines: {
            localHc: async () => ({ supported: true, version: "0.1.22" }),
            localName: async () => "Desktop",
            installLocalHc: async () => {},
            warmControlTrpCache: async () => {},
            register: async () => ({ kind: "ready", id: "local" }),
            remove: async () => {},
            login: () => ({ write() {}, close() {} }),
          },
          panes: { attach(request: any, events: any) {
            page.attachPane(request);
            setTimeout(() => {
              events.paint(request.cols, request.rows);
              events.data(new TextEncoder().encode("\x18\x1b[!p" + text + "\x1b[?9001l"), performance.now());
            }, 50);
            return { input: (bytes: Uint8Array) => page.paneInput([...bytes]), resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
          } },
          open(receive: unknown, ended: unknown) {
            const id = ++next;
            page.pipes[id] = { receive, ended };
            page.openPipe(id);
            return { write: (bytes: Uint8Array) => page.writeFrame(id, [...bytes]), close() { delete page.pipes[id]; page.closePipe(id); } };
          },
        };
      }, [screen]);
      await page.goto(pathToFileURL(join(client, "dist/index.html")).href);
      await checkOnboarding(page, size, control);
      await check(page, size, sessionScenario(control), panes);
      await checkUiBaseline(page, size);
      assert.deepEqual(errors, []);
      await sending;
      await page.close();
    }
  });
}

main().catch(error => { console.error(error); process.exitCode = 1; });
