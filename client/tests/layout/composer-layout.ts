import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { sessionScenario } from "../session-scenario";
import { eachWindow } from "./browser";

export async function checkVisible(locator: Locator) {
  const fits = await locator.evaluate(element => {
    const rect = element.getBoundingClientRect();
    if (!rect.width || !rect.height || rect.x < -1 || rect.y < -1 || rect.right > innerWidth + 1 || rect.bottom > innerHeight + 1) return false;
    const dx = Math.min(8, rect.width / 2), dy = Math.min(8, rect.height / 2);
    return [rect.left + dx, rect.right - dx].every(x =>
      [rect.top + dy, rect.bottom - dy].every(y => element.contains(document.elementFromPoint(x, y))));
  });
  assert.ok(fits, "Keep " + locator + " visible inside the viewport and free of clipping or overlap.");
}

export async function checkComposerLayout(page: Page, size: string, out: string) {
  const input = page.getByRole("textbox", { name: "Message to Manager" });
  await input.fill("Draft");
  await input.evaluate((node: HTMLTextAreaElement) => { node.setSelectionRange(0, 0); node.blur(); });
  await page.keyboard.type("xy");
  assert.equal(await input.inputValue(), "Draftxy", "Append each key once when focus moves from the document to the composer.");
  assert.deepEqual(await input.evaluate((el: HTMLTextAreaElement) =>
    [document.activeElement === el, el.selectionStart, el.selectionEnd]), [true, 7, 7]);
  for (const text of ["Draftxy", "Review the attached notes ".repeat(12)]) {
    await input.fill(text);
    await input.press("ControlOrMeta+s");
    assert.equal(await input.inputValue(), "");
  }

  const text = "a".repeat(32768);
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.evaluate(text => navigator.clipboard.writeText(text), text);
  await input.press("ControlOrMeta+Shift+v");
  assert.equal((await input.inputValue()).length, text.length, "Keep Shift-pasted text inline.");
  await input.fill("");
  await input.press("ControlOrMeta+v");
  const tile = page.locator('.composer-file-tile[data-state="ready"]');
  await tile.waitFor();
  assert.match(await tile.innerText(), /pasted-text-\d+\.txt/);
  assert.equal(await input.inputValue(), "");

  const badge = page.getByRole("button", { name: "Stash (2)" });
  await badge.click();
  const stash = page.getByRole("listbox", { name: "Prompt stash" });
  await stash.waitFor();
  const box = (await page.locator(".composer-box").boundingBox())!;
  const popup = (await stash.boundingBox())!;
  assert.ok(popup.y + popup.height <= box.y + 1, "Anchor the stash above the composer without covering its attachments.");
  for (const target of [stash, badge, page.locator(".composer-draft-strip"), tile, tile.getByRole("button", { name: /^Remove/ })]) {
    await checkVisible(target);
  }
  await tile.getByRole("button", { name: /^Preview/ }).click({ trial: true });
  assert.equal(await stash.getByRole("option").count(), 2);
  for (const option of await stash.getByRole("option").all()) await checkVisible(option);
  await page.screenshot({ path: join(out, "composer-stash-paste-" + size + ".png") });
  console.log(size + " passed first keystroke, stash placement and pasted attachment strip");
}

const longPath = "src/" + "workspace-details/".repeat(12) + "release-notes.ts";

function queuedScenario() {
  const task = sessionScenario();
  task.start();
  task.update({
    queuePaused: true,
    queuedMessages: [
      { id: "queue:review", createdAt: "2026-12-08T01:00:00Z", text: "Review the notes.\n" + "Check the references. ".repeat(40),
        attachments: [{ id: "attachment:notes", name: "notes.txt", kind: "file", mimeType: "text/plain", sizeBytes: 10, remotePath: "notes.txt" }],
        quote: { author: "Manager", excerpt: "Collect the changes for the next release." } },
      { id: "queue:publish", createdAt: "2026-12-08T01:01:00Z", text: "Prepare the release.", attachments: [] },
    ],
  });
  task.control.handle("conversation.searchFiles", () => ({
    files: [{ kind: "directory", path: "src/components" }, { kind: "file", path: longPath }],
    truncated: false,
  }));
  return task.control;
}

async function checkQueuedComposer(page: Page, size: string, out: string) {
  const queue = page.getByRole("region", { name: "Queued messages" });
  const paused = queue.getByText("Queue paused", { exact: true });
  const resume = queue.getByRole("button", { name: "Resume", exact: true });
  const cards = queue.getByRole("listitem");
  const input = page.getByRole("textbox", { name: "Message to Manager" });
  const box = page.locator(".composer-box");
  await paused.waitFor();
  assert.equal(await cards.count(), 2);
  await input.fill("@src");
  const panel = page.getByRole("listbox", { name: "Workspace files" });
  const files = panel.getByRole("group", { name: "Files" });
  const file = files.getByTitle(longPath, { exact: true });
  await file.waitFor();
  assert.equal(await files.getByRole("option").count(), 2);
  assert.ok(await file.evaluate((row, basename) => {
    const nodes = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
      const offset = node.textContent?.lastIndexOf(basename) ?? -1;
      if (offset < 0) continue;
      const range = document.createRange();
      range.setStart(node, offset);
      range.setEnd(node, offset + basename.length);
      const rect = range.getBoundingClientRect();
      const y = rect.top + rect.height / 2;
      return rect.width > 0 && [rect.left + 1, rect.right - 1].every(x => node.parentElement?.contains(document.elementFromPoint(x, y)));
    }
    return false;
  }, "release-notes.ts"), "Keep the filename visible when the leading directories are clipped.");
  const queueRect = (await queue.boundingBox())!;
  const boxRect = (await box.boundingBox())!;
  const panelRect = (await panel.boundingBox())!;
  for (const rect of [panelRect, queueRect]) {
    assert.ok(Math.abs(rect.x - boxRect.x) <= 1 && Math.abs(rect.width - boxRect.width) <= 1,
      "Align the file panel and queued messages with both horizontal edges of the composer.");
  }
  assert.ok(panelRect.y + panelRect.height <= queueRect.y + 1, "Place file suggestions above the queue so its actions remain usable.");
  assert.ok(queueRect.y + queueRect.height <= boxRect.y + 1, "Keep queued messages above the input.");
  for (const target of [panel, queue, paused, resume, input, ...await files.getByRole("option").all()]) await checkVisible(target);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), "Fit long paths and queue summaries inside the viewport.");
  for (const card of await cards.all()) {
    for (const name of ["Send now", "Edit", "Move up", "Move down", "Delete"]) {
      const action = card.getByRole("button", { name, exact: true });
      assert.equal(await action.count(), 1);
      if (await action.isEnabled()) {
        await action.scrollIntoViewIfNeeded();
        await checkVisible(action);
      }
    }
  }
  await cards.first().scrollIntoViewIfNeeded();
  await page.screenshot({ path: join(out, "composer-queue-files-" + size + ".png") });
  await input.press("Escape");
  await panel.waitFor({ state: "hidden" });
  await cards.first().getByRole("button", { name: "Edit", exact: true }).click();
  const editor = queue.getByRole("textbox", { name: "Edit queued message" });
  for (const target of [editor, queue.getByRole("button", { name: "Save", exact: true }), queue.getByRole("button", { name: "Cancel", exact: true })]) {
    await target.scrollIntoViewIfNeeded();
    await checkVisible(target);
  }
  await checkVisible(input);
  await page.screenshot({ path: join(out, "composer-queue-edit-" + size + ".png") });
  console.log(size + " passed queued message actions, pause bar, inline editor and file suggestion alignment");
}

export function checkQueuedComposerWindows() {
  return eachWindow(queuedScenario, checkQueuedComposer);
}
