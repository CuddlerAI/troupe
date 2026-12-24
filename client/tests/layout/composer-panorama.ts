import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { ConversationContent } from "../../src/generated/contract";
import type { sessionScenario } from "../session-scenario";
import { checkVisible } from "./composer-layout";

const sourceText = "Review the release manifest before publishing.";
const replyText = "I will check the release manifest today.";
const sourceId = "entry:source";
const multilineExcerpt = "release manifest.\nVerify the checksums for each artifact.\nSummarize the result";
const multilineText = "Review the " + multilineExcerpt + " before deployment.";

export function populateComposerPanorama(task: ReturnType<typeof sessionScenario>) {
  const { control } = task;
  const stamp = "2026-12-08T08:00:00Z";
  const session = task.update({
    contextUsage: { usedTokens: 80000, contextWindow: 100000, inputTokens: 68000, cacheReadTokens: 8000, outputTokens: 4000, updatedAt: stamp },
    quotaLimit: { message: "Model request limit reached.", resetsAt: "2026-12-08T12:30:00Z" },
    managerState: { kind: "unknown", reason: "stalled", lastLines: [] },
    queuedMessages: Array.from({ length: 7 }, (_, i) => ({ id: "queue:" + i, createdAt: stamp, text: "Review artifact " + (i + 1), attachments: [] })),
    queuePaused: true,
  });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: {
    id: "session:review", name: "Review checklist", phase: "draft", teamId: session.teamId, managerId: session.managerId,
    managerShortId: "review", cliSessions: [], conversationState: { kind: "ready" },
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/review" },
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve the checklist?", actions: [] } },
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:primary", config: { name: "Desktop", canSleep: false }, address: { kind: "ssh", host: "desktop" },
    connection: "online", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
  } } } });
  for (const [id, model] of [["cli-profile:dev", "gpt-5.4"], ["cli-profile:backup", "gpt-5.2"]]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
      id, config: { name: model, cli: "codex", model, reasoning: "high", flags: [], machineId: "machine:primary" },
    } } } });
  }
  let sequence = 0;
  function append(id: string, content: ConversationContent) {
    control.emit({ kind: "conversationAppended", entry: { id, turnId: id, sessionId: "session:demo",
      createdAt: new Date(Date.parse(stamp) + ++sequence * 1000).toISOString(), content } });
  }
  append(sourceId, { kind: "manager", text: sourceText, options: [] });
  append("entry:report", { kind: "roleReport", paneId: "pane:build", text: "All release artifacts are signed.", fileIds: [] });
  append("entry:reply", { kind: "user", text: replyText, quote: { author: "Manager", entryId: sourceId, excerpt: "release manifest" } });
  append("entry:multiline", { kind: "user", text: multilineText });
  for (let i = 1; i <= 24; i++) append("entry:log" + i, { kind: "manager", text: "Release verification step " + i + " completed.", options: [] });
  control.handle("conversation.searchFiles", () => ({
    files: Array.from({ length: 20 }, (_, i) => ({ kind: "file" as const, path: "src/releases/manifest-" + i + ".json" })), truncated: false,
  }));
}

async function verticalOrder(elements: Locator[]) {
  let bottom = 0;
  for (const el of elements) {
    const rect = await el.boundingBox();
    assert.ok(rect && rect.height > 0 && rect.y >= bottom - 1, "Keep " + el + " below the preceding controls without overlap.");
    bottom = rect.y + rect.height;
  }
}

async function scrollable(list: Locator) {
  assert.ok(await list.evaluate(el => {
    const original = el.scrollTop;
    el.scrollTop = el.scrollHeight;
    const scrolls = el.scrollTop > 0 && el.scrollWidth <= el.clientWidth + 1;
    el.scrollTop = original;
    return scrolls;
  }), "Allow vertical scrolling inside " + list + " without horizontal overflow.");
}

type DragDirection = "forward" | "backward";

async function checkQuotePosition(page: Page, direction: DragDirection) {
  const focus = await page.evaluate(direction => {
    const selection = getSelection()!;
    const node = selection.focusNode!;
    const offset = selection.focusOffset;
    const glyph = document.createRange();
    glyph.setStart(node, direction === "forward" ? offset - 1 : offset);
    glyph.setEnd(node, direction === "forward" ? offset : offset + 1);
    const rect = glyph.getBoundingClientRect();
    const bounds = node.parentElement!.closest(".conversation-scroll")!.getBoundingClientRect();
    return { x: direction === "forward" ? rect.right + 4 : rect.left, left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom,
      leftBound: Math.max(4, bounds.left), rightBound: Math.min(innerWidth - 4, bounds.right),
      topBound: Math.max(4, bounds.top), bottomBound: Math.min(innerHeight - 4, bounds.bottom), viewportBottom: innerHeight - 4 };
  }, direction);
  const float = page.getByRole("button", { name: "Quote", exact: true });
  await checkVisible(float);
  const box = (await float.boundingBox())!;
  const left = Math.max(focus.leftBound, Math.min(focus.x, focus.rightBound - box.width));
  assert.ok(focus.left < focus.rightBound && focus.right > focus.leftBound && focus.top < focus.bottomBound && focus.bottom > focus.topBound,
    "Keep the selected focus character visible in the conversation.");
  const above = Math.max(focus.top, focus.topBound) - box.height - 4;
  const top = above >= 4 ? above : Math.min(focus.bottom, focus.bottomBound) + 4;
  assert.ok(Math.abs(box.x - left) <= 1 && Math.abs(box.y - top) <= 1,
    direction + " Quote should start at (" + left + ", " + top + ") beside the focus character. Received (" + box.x + ", " + box.y + ").");
  assert.ok(box.x >= focus.leftBound - 1 && box.x + box.width <= focus.rightBound + 1 &&
    box.y >= 3 && box.y + box.height <= focus.viewportBottom + 1, "Keep Quote within the conversation width and the viewport height.");
  return box;
}

async function selectMessageText(page: Page, element: Locator, excerpt: string, direction: DragDirection = "forward") {
  const points = await element.evaluate((el, excerpt) => {
    const text = el.firstChild!;
    const start = text.textContent!.indexOf(excerpt);
    if (start < 0) throw Error("Cannot find the excerpt in the message.");
    const end = start + excerpt.length;
    const glyph = (i: number) => {
      const range = document.createRange();
      range.setStart(text, i);
      range.setEnd(text, i + 1);
      return range.getBoundingClientRect();
    };
    const first = glyph(start), last = glyph(end - 1);
    return { start, end, first: { x: first.left + 1, y: first.top + first.height / 2 },
      last: { x: last.right - 1, y: last.top + last.height / 2 } };
  }, excerpt);
  const forward = direction === "forward";
  const from = forward ? points.first : points.last;
  const to = forward ? points.last : points.first;
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y);
  await page.mouse.up();
  assert.deepEqual(await page.evaluate(() => {
    const selection = getSelection()!;
    return [selection.toString(), selection.anchorOffset, selection.focusOffset];
  }), [excerpt, forward ? points.start : points.end, forward ? points.end : points.start]);
  return checkQuotePosition(page, direction);
}

async function checkMultilineQuote(page: Page, input: Locator, quote: Locator, size: string, shot: (name: string) => Promise<Buffer>) {
  const body = page.locator('[data-entry-id="entry:multiline"] [data-quote-text]');
  const draft = await input.inputValue();
  const positions = [];
  for (const direction of ["forward", "backward"] as const) {
    await body.evaluate(el => el.scrollIntoView({ block: "center" }));
    positions.push(await selectMessageText(page, body, multilineExcerpt, direction));
    await shot("multiline-quote-" + direction);
    await page.getByRole("button", { name: "Quote", exact: true }).click();
    const link = quote.getByRole("button", { name: "Go to quoted message" });
    await link.waitFor();
    assert.equal(await link.getAttribute("title"), multilineExcerpt);
    assert.equal(await input.inputValue(), draft);
    assert.ok(await input.evaluate(el => el === document.activeElement), "Return to the composer after quoting a multiline selection.");
    await quote.getByRole("button", { name: "Remove quote" }).click();
  }
  const [forward, backward] = positions;
  assert.ok(forward.x > backward.x + 24 && forward.y > backward.y + forward.height,
    "Reversing the three-line drag must move Quote from the last line's right end to the first line's left end.");
  console.log(size + " multiline Quote coordinates, forward (" + forward.x.toFixed(2) + ", " + forward.y.toFixed(2) +
    "), backward (" + backward.x.toFixed(2) + ", " + backward.y.toFixed(2) + ")");
}

async function checkSelectionEdges(page: Page, source: Locator, reply: Locator, quote: Locator) {
  const float = page.getByRole("button", { name: "Quote", exact: true });
  for (const [entry, expected, gesture] of [
    [reply, replyText, "padding"], [source, sourceText, "line end"], [source, sourceText, "triple click"],
  ] as const) {
    const body = entry.getByText(expected, { exact: true });
    await body.evaluate(el => el.scrollIntoView({ block: "center" }));
    const point = await body.evaluate(el => {
      const range = document.createRange();
      range.selectNodeContents(el);
      const text = range.getBoundingClientRect();
      const bubble = el.closest(".msg-user-box");
      const edge = (bubble ?? el.closest("[data-entry-id]"))!.getBoundingClientRect();
      const x = bubble ? edge.right - 3 : edge.right + 3;
      const y = text.y + text.height / 2;
      if (document.elementFromPoint(x, y)?.closest("[data-quote-text]")) throw Error("Release the mouse outside the message text.");
      return { start: text.x + 1, x, y };
    });
    if (gesture === "triple click") {
      await page.mouse.click(point.start + 8, point.y, { clickCount: 3 });
    } else {
      await page.mouse.move(point.start, point.y);
      await page.mouse.down();
      await page.mouse.move(point.x, point.y);
      await page.mouse.up();
    }
    const selection = await page.evaluate(() => getSelection()?.toString().trim());
    assert.ok(selection?.startsWith(expected), "Select the message with a real " + gesture + " gesture.");
    await checkVisible(float);
    await float.click();
    await quote.getByText(expected, { exact: true }).waitFor();
    await quote.getByRole("button", { name: "Remove quote" }).click();
  }
  const body = source.getByText(sourceText, { exact: true });
  await body.evaluate(el => el.scrollIntoView({ block: "center" }));
  await selectMessageText(page, body, "Review");
  const blank = (await page.getByRole("region", { name: "Manager conversation" }).boundingBox())!;
  await page.mouse.click(blank.x + 2, blank.y + 5);
  await float.waitFor({ state: "hidden" });
  assert.equal(await quote.count(), 0);
}

async function switchMenuToUsage(page: Page, menu: Locator, usage: Locator, details: Locator) {
  await menu.waitFor();
  assert.equal(await page.getByRole("listbox").count(), 1, "Show a single composer menu.");
  await usage.hover();
  assert.ok(await menu.isVisible() && !await details.isVisible(), "Keep the active menu open when the pointer crosses Context usage.");
  await usage.click();
  await details.waitFor();
  await menu.waitFor({ state: "hidden" });
  assert.equal(await page.getByRole("listbox").count(), 0, "Close composer menus when switching to Context usage.");
  await page.keyboard.press("Tab");
  const compact = details.getByRole("button", { name: "Compact context" });
  assert.ok(await compact.evaluate(el => document.activeElement === el), "Tab from Context usage to Compact context.");
  await checkVisible(compact);
  await page.keyboard.press("Escape");
  await details.waitFor({ state: "hidden" });
  for (const target of [page.getByRole("group", { name: "Reply quote" }), page.locator(".composer-file-tile"),
    page.getByRole("button", { name: "Remove release-notes.txt" }), page.getByRole("textbox", { name: "Message to Manager" })]) {
    await checkVisible(target);
  }
}

async function checkUsageLayout(page: Page, usage: Locator, details: Locator, neutralTarget: Locator) {
  const stage = page.locator(".stage-pane").filter({ has: usage });
  const selectors = [".composer-box", "[data-manager-input]", ".conversation-scroll"];
  const measure = async () => {
    await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    return Promise.all(selectors.map(async selector => {
      const { y, height } = (await stage.locator(selector).boundingBox())!;
      return { selector, y, height };
    }));
  };
  assert.equal(await page.getByRole("listbox").count(), 0);
  await neutralTarget.hover();
  await details.waitFor({ state: "hidden" });
  let before = await measure();
  const maxShift = { hover: 0, click: 0 };
  for (const action of ["hover", "click"] as const) {
    for (const open of [true, false]) {
      if (action === "click") await usage.click();
      else if (open) await usage.hover();
      else await neutralTarget.hover();
      await details.waitFor({ state: open ? "visible" : "hidden" });
      const current = await measure();
      current.forEach(({ selector, y, height }, i) => {
        const shift = Math.max(Math.abs(y - before[i].y), Math.abs(height - before[i].height));
        maxShift[action] = Math.max(maxShift[action], shift);
        assert.ok(shift <= 1, selector + " moved or resized " + shift + "px on " + action + " " + (open ? "open" : "close") + ". Keep the change within 1px.");
      });
      before = current;
      if (action === "click" && open) {
        await neutralTarget.hover();
        assert.ok(await details.isVisible(), "Keep explicitly opened details pinned when the pointer leaves.");
      }
    }
  }
  return maxShift;
}

export async function checkComposerPanorama(page: Page, size: string, out: string) {
  const shot = (name: string) => page.screenshot({ path: join(out, "composer-" + name + "-" + size + ".png") });
  const input = page.getByRole("textbox", { name: "Message to Manager" });
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const source = page.locator('[data-entry-id="entry:source"]');
  const reply = page.locator('[data-entry-id="entry:reply"]');
  const report = page.locator('[data-entry-id="entry:report"]');
  const flow = page.getByRole("region", { name: "Manager conversation" });
  const quote = page.getByRole("group", { name: "Reply quote" });
  const jump = page.getByRole("button", { name: /^Jump to latest/ });
  const quota = page.getByRole("region", { name: "Usage limit" });
  const queue = page.getByRole("region", { name: "Queued messages" });
  const strip = page.locator(".composer-draft-strip");
  const foot = page.locator(".composer-foot");
  const usage = button("Context usage");
  const details = page.getByRole("dialog", { name: "Context usage details" });
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  for (const draft of ["Hold for the next review", "Prepare the summary"]) {
    await input.fill(draft);
    await input.press("ControlOrMeta+s");
  }
  await input.fill("Keep my draft");
  for (const [message, text] of [[source, sourceText], [reply, replyText], [report, "All release artifacts are signed."]] as const) {
    await message.hover();
    const copy = message.getByRole("button", { name: "Copy", exact: true });
    assert.equal(await message.getByRole("button", { name: /^(Reply|Edit message)$/ }).count(), 0);
    await copy.focus();
    await checkVisible(copy);
    await checkVisible(message.locator(".message-actions time"));
    const beforeCopy = await copy.boundingBox();
    await copy.click();
    const copied = message.getByRole("button", { name: "Copied", exact: true });
    await copied.waitFor();
    assert.deepEqual(await copied.boundingBox(), beforeCopy, "Keep the Copy icon stationary during feedback");
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), text);
    assert.equal(await input.inputValue(), "Keep my draft");
    assert.equal(await quote.count(), 0);
  }
  await checkMultilineQuote(page, input, quote, size, shot);
  await checkSelectionEdges(page, source, reply, quote);
  const historyQuote = reply.getByRole("button", { name: "Go to quoted message" });
  await historyQuote.click();
  assert.ok(await source.evaluate(el => el.classList.contains("quote-highlight")), "Highlight the source of a historical reply.");
  const excerpt = source.getByText(sourceText, { exact: true });
  await excerpt.scrollIntoViewIfNeeded();
  const float = button("Quote");
  await selectMessageText(page, excerpt, "Review the release manifest");
  await shot("selected-quote");
  await float.click();
  assert.equal(await input.inputValue(), "Keep my draft");
  const [picker] = await Promise.all([page.waitForEvent("filechooser"), button("Attach file").click()]);
  await picker.setFiles({ name: "release-notes.txt", mimeType: "text/plain", buffer: Buffer.from("Release manifest") });
  await strip.locator('[data-state="ready"]').waitFor();
  await historyQuote.evaluate(el => el.scrollIntoView({ block: "start" }));
  await jump.waitFor();
  await input.fill("@src");
  const files = page.getByRole("listbox", { name: "Workspace files" });
  await files.getByRole("option").first().waitFor();
  const stash = button("Stash (2)");
  for (const panel of [files, page.getByRole("listbox", { name: "Prompt stash" })]) {
    if (panel !== files) await stash.click();
    await historyQuote.evaluate(el => el.scrollIntoView({ block: "start" }));
    await verticalOrder([flow, jump, quota, queue, quote, strip, panel, input, foot]);
    const box = (await page.locator(".composer-box").boundingBox())!;
    for (const card of [queue, quota]) {
      const rect = (await card.boundingBox())!;
      assert.ok(Math.abs(rect.x - box.x) <= 1 && Math.abs(rect.width - box.width) <= 1, "Align the quota and queue cards with the composer.");
    }
    for (const target of [historyQuote, jump, quota, queue, quote, strip, panel, input, foot, button("Attach file"), stash, usage,
      page.locator(".manager-status"), button("Manager model"), button("Queue message"), ...await quota.getByRole("button").all(),
      button("Resume"), button("Remove release-notes.txt"), quote.getByRole("button", { name: "Go to quoted message" }), button("Remove quote")]) {
      await checkVisible(target);
    }
    await checkVisible(panel.getByRole("option").first());
    await scrollable(queue.getByRole("list"));
    if (panel === files) await scrollable(panel);
    assert.ok(await flow.evaluate(el => el.clientHeight >= 40 && el.scrollHeight > el.clientHeight),
      "Leave a visible, scrollable section of the conversation above Jump to latest.");
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1 && document.documentElement.scrollHeight <= innerHeight + 1));
    await shot(panel === files ? "panorama-files" : "panorama-stash");
    await switchMenuToUsage(page, panel, usage, details);
  }
  await button("Manager model").click();
  await switchMenuToUsage(page, page.getByRole("listbox", { name: "Manager model" }), usage, details);
  const draftText = "Review the release checklist";
  await input.fill(draftText);
  const topbar = page.locator(".main .topbar");
  await checkVisible(topbar);
  const maxShift = await checkUsageLayout(page, usage, details, topbar);
  await input.click();
  assert.ok(await input.evaluate(el => el === document.activeElement), "Focus the draft after closing Context usage.");
  await quote.getByRole("button", { name: "Go to quoted message" }).click();
  assert.ok(await source.evaluate(el => el.classList.contains("quote-highlight")), "Follow the draft quote after closing Context usage.");
  await button("Preview release-notes.txt").click();
  const preview = page.getByRole("dialog", { name: "File preview" });
  await preview.getByText("Release manifest", { exact: true }).waitFor();
  await preview.getByRole("button", { name: "Close preview" }).click();
  await preview.waitFor({ state: "hidden" });
  const next = reply.getByText(replyText, { exact: true });
  await next.click();
  await historyQuote.evaluate(el => el.scrollIntoView({ block: "start" }));
  await selectMessageText(page, next, "today");
  const beforeHover = await usage.boundingBox();
  await usage.hover();
  await details.waitFor();
  await checkVisible(details);
  const compact = details.getByRole("button", { name: "Compact context" });
  await checkVisible(compact);
  const timeline = (await flow.boundingBox())!;
  for (const action of [reply.getByRole("button", { name: "Copy", exact: true }), reply.locator(".message-actions time")]) {
    await checkVisible(action);
    const rect = (await action.boundingBox())!;
    assert.ok(rect.y >= timeline.y - 1 && rect.y + rect.height <= timeline.y + timeline.height + 1,
      "Keep the selected message toolbar fully inside the conversation.");
  }
  for (const target of [topbar, float, details.getByText("Context usage", { exact: true }), historyQuote, jump, quota, queue, foot, usage,
    ...await quota.getByRole("button").all(), button("Resume"), button("Manager model"), button("Queue message")]) {
    await checkVisible(target);
  }
  assert.deepEqual(await usage.boundingBox(), beforeHover, "Keep the trigger stationary as its details open.");
  assert.equal(await page.evaluate(() => getSelection()?.toString()), "today");
  await checkQuotePosition(page, "forward");
  await shot("panorama-selection-usage");
  await float.click();
  await quote.getByText("today", { exact: true }).waitFor();
  await details.waitFor({ state: "hidden" });
  for (const target of [quote, strip, input, button("Remove release-notes.txt"), button("Remove quote")]) await checkVisible(target);
  await usage.hover();
  await details.waitFor();
  const anchor = (await usage.boundingBox())!;
  const card = (await details.boundingBox())!;
  const gap = anchor.y - card.y - card.height;
  assert.ok(Math.abs(gap - 8) <= 1, "Position Context usage details 8px above its trigger. Measured gap is " + gap + "px.");
  const box = (await page.locator(".composer-box").filter({ has: usage }).boundingBox())!;
  const leftBound = Math.max(0, box.x) + 4;
  const rightBound = Math.min(page.viewportSize()!.width, box.x + box.width) - 4;
  const expectedLeft = Math.max(leftBound, Math.min(anchor.x + anchor.width, rightBound) - card.width);
  const leftClearance = card.x - box.x;
  assert.ok(card.width <= 287 && leftClearance >= 3 && Math.abs(card.x - expectedLeft) <= 1 && card.x + card.width <= rightBound + 1,
    "Align Context usage details with its trigger's right edge and leave 4px clearance inside the composer and viewport.");
  const x = anchor.x + anchor.width / 2;
  await page.mouse.move(x, anchor.y - gap / 2, { steps: 4 });
  assert.ok(await details.isVisible(), "Keep the Context usage preview open inside the gap below it.");
  await page.mouse.move(x, card.y + card.height - 3, { steps: 4 });
  const action = (await compact.boundingBox())!;
  await page.mouse.move(action.x + action.width / 2, action.y + action.height / 2, { steps: 8 });
  await checkVisible(compact);
  await shot("panorama-usage");
  await page.mouse.down();
  await page.mouse.up();
  await details.waitFor({ state: "hidden" });
  await flow.getByText("/compact", { exact: true }).waitFor({ state: "attached" });
  assert.equal(await input.inputValue(), draftText);
  await checkVisible(quote.getByText("today", { exact: true }));
  await button("Preview release-notes.txt").click({ trial: true });
  await jump.click();
  await jump.waitFor({ state: "hidden" });
  console.log(size + " passed selection quoting, message actions, history navigation, menu switching and /compact with a measured gap of " + gap +
    "px, left clearance of " + leftClearance + "px and maximum Y/height changes of " + maxShift.hover + "px on hover and " + maxShift.click + "px on click");
}
