import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { ConversationAttachment } from "../../src/generated/contract";
import { FakeRpcError } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { eachWindow, insideOf } from "./browser";
import { checkComposerLayout, checkQueuedComposerWindows } from "./composer-layout";
import { checkComposerPanorama, populateComposerPanorama } from "./composer-panorama";
import { checkMessageEditWindows } from "./message-edit";

const failedFilename = "failed-upload.txt";

function scenario(configure?: (task: ReturnType<typeof sessionScenario>) => void) {
  const task = sessionScenario();
  task.start();
  configure?.(task);
  const { control } = task;
  const items = new Map<string, ConversationAttachment>();
  const contents = new Map<string, Buffer[]>();
  control.handle("conversation.beginAttachment", ({ name, mimeType, sizeBytes }) => {
    if (name === failedFilename) throw new FakeRpcError("Machine offline", -32000);
    const id = "attachment:" + items.size;
    contents.set(id, []);
    items.set(id, { id, name, sizeBytes, mimeType, kind: mimeType.startsWith("image/") ? "image" : "file", remotePath: "/attachments/" + name });
    return { attachmentId: id, chunkSize: 262144 };
  });
  control.handle("conversation.appendAttachment", ({ attachmentId, base64, offset }) => {
    const bytes = Buffer.from(base64, "base64");
    contents.get(attachmentId)!.push(bytes);
    return { receivedBytes: offset + bytes.length };
  });
  control.handle("conversation.finishAttachment", ({ attachmentId }) => items.get(attachmentId)!);
  control.handle("conversation.readAttachment", ({ attachmentId }) => ({
    base64: Buffer.concat(contents.get(attachmentId)!).toString("base64"), nextOffset: null,
  }));
  control.handle("conversation.send", ({ attachmentIds, sessionId, text }) => {
    control.emit({ kind: "conversationAppended", entry: {
      id: "entry:sent", turnId: "turn:sent", createdAt: new Date().toISOString(), sessionId,
      content: { kind: "user", text, attachments: (attachmentIds ?? []).map(id => items.get(id)!) },
    } });
    return null;
  });
  return control;
}

async function fits(control: Locator, container: string) {
  assert.ok(await insideOf(container)(control), String(control) + " must fit inside the viewport and its container");
  await control.click({ trial: true });
}

async function checkExtensions(badges: Locator) {
  const all = await badges.all();
  assert.equal(all.length, 3, "Render one extension badge for each of the three test files");
  for (const badge of all) {
    const lines = await badge.evaluate(el => {
      const range = document.createRange();
      range.selectNodeContents(el);
      return range.getClientRects().length;
    });
    assert.equal(lines, 1, "Keep the extension on one line with flex: none and white-space: nowrap; allow the filename to shrink");
  }
}

async function checkFailedAttachment(page: Page, size: string) {
  await page.locator('.composer-box input[type="file"]').setInputFiles({
    name: failedFilename, mimeType: "text/plain", buffer: Buffer.from("Failed upload"),
  });
  const tile = page.locator('.composer-file-tile[data-state="failed"]');
  for (const selector of [".composer-retry", ".composer-remove"]) {
    const bounds = await tile.locator(selector).locator("svg").evaluate(svg => {
      const button = svg.closest("button")!;
      const { width, height, left, top, right, bottom } = svg.getBoundingClientRect();
      const rect = button.getBoundingClientRect();
      const innerLeft = rect.left + button.clientLeft;
      const innerTop = rect.top + button.clientTop;
      const { clientWidth, clientHeight, scrollWidth, scrollHeight } = button;
      return {
        clientWidth, clientHeight, scrollWidth, scrollHeight, width, height,
        inside: left >= innerLeft && top >= innerTop && right <= innerLeft + clientWidth && bottom <= innerTop + clientHeight,
      };
    });
    const { clientWidth, clientHeight, scrollWidth, scrollHeight, width, height, inside } = bounds;
    const measurement = `${size} ${selector}: inner=${clientWidth}x${clientHeight}px, SVG=${width}x${height}px, scroll=${scrollWidth}x${scrollHeight}px`;
    assert.ok(inside && scrollWidth <= clientWidth && scrollHeight <= clientHeight,
      measurement + ". Center a 14px Icon inside the button without overflow.");
    console.log(measurement);
  }
  await tile.getByRole("button", { name: "Remove " + failedFilename }).click();
  await tile.waitFor({ state: "detached" });
}

async function check(page: Page, size: string, out: string) {
  const box = page.getByRole("textbox", { name: "Message to Manager" });
  const add = page.getByRole("button", { name: "Attach file" });
  await fits(add, ".composer-box");
  await checkFailedAttachment(page, size);
  const [picker] = await Promise.all([page.waitForEvent("filechooser"), add.click()]);
  await picker.setFiles([
    { name: "clipboard.png", mimeType: "image/png", buffer: await page.screenshot() },
    { name: "project-tree.png", mimeType: "image/png", buffer: await page.locator("aside.sidebar").screenshot() },
    ...["log", "diff", "md"].map(ext => ({
      name: "manager-session-" + "trace-".repeat(15) + "." + ext,
      mimeType: "text/plain", buffer: Buffer.from("First line\nSecond line"),
    })),
  ]);
  await page.locator('.composer-file-tile[data-state="ready"]').nth(2).waitFor();
  for (const tile of await page.locator(".composer-image-tile").all()) {
    const rect = await tile.boundingBox();
    assert.deepEqual([rect?.width, rect?.height], [56, 56]);
  }
  await checkExtensions(page.locator(".composer-file-ext"));
  const height = (await box.boundingBox())!.height;
  await box.fill("Line\n".repeat(15));
  assert.ok((await box.boundingBox())!.height > height, "Allow the textarea to grow with multiline input");
  assert.ok(await box.evaluate(el => el.scrollHeight > el.clientHeight), "Scroll past eight lines");
  for (const button of await page.locator(".composer-draft-strip button").all()) await fits(button, ".composer-box");
  await box.fill("Inspect these attachments");
  const send = page.getByRole("button", { name: "Send", exact: true });
  await fits(send, ".composer-box");
  await page.screenshot({ path: join(out, "attachments-draft-" + size + ".png") });
  await send.click();
  const message = page.locator(".msg-user-wrap", { hasText: "Inspect these attachments" });
  await message.waitFor();
  for (const button of await message.getByRole("button").all()) await fits(button, ".conversation-scroll");
  await checkExtensions(message.locator(".sent-file-ext"));
  for (const chip of await message.locator(".sent-file-chip").all()) {
    assert.ok((await chip.boundingBox())!.height <= 36, "Keep history file chips at most 36px high by shrinking the filename and keeping its badge on one line");
  }
  const tile = message.locator(".sent-img-tile").first();
  const rect = await tile.boundingBox();
  assert.deepEqual([rect?.width, rect?.height], [80, 80]);
  await tile.locator("img").waitFor();
  assert.ok(await tile.locator("img").evaluate(async el => {
    const image = el as HTMLImageElement;
    await image.decode();
    return image.naturalWidth > 0;
  }), "The stored screenshot must decode in Chromium");
  await tile.click();
  const preview = page.getByRole("dialog", { name: "Image preview" });
  const regions = await preview.evaluate(el => [null, "::backdrop"].map(pseudo =>
    getComputedStyle(el, pseudo).getPropertyValue("-webkit-app-region")));
  assert.deepEqual(regions, ["no-drag", "no-drag"],
    "Set -webkit-app-region: no-drag on dialog and dialog::backdrop so the attachment preview remains interactive over the title bar.");
  for (const name of ["Next image", "Zoom in", "Close preview"]) await fits(preview.getByRole("button", { name }), "dialog");
  await page.mouse.click(2, 2);
  await preview.waitFor({ state: "hidden" });
  await message.locator(".sent-file-chip").first().click();
  await page.getByRole("dialog", { name: "File preview" }).getByText("Second line", { exact: false }).waitFor();
  await page.keyboard.press("Escape");
  assert.ok(await page.evaluate(() => [document.documentElement, document.querySelector(".conversation-scroll")!]
    .every(el => el.scrollWidth <= el.clientWidth + 1)), "Wrap attachments inside the conversation");
  await page.screenshot({ path: join(out, "attachments-sent-" + size + ".png") });
  console.log(size + " passed attachment strip, multiline composer, send, history thumbnails and file preview");
}

eachWindow(scenario, async (page, size, out) => {
  await check(page, size, out);
  await checkComposerLayout(page, size, out);
}).then(checkQueuedComposerWindows).then(() => eachWindow(() => scenario(populateComposerPanorama), checkComposerPanorama))
  .then(checkMessageEditWindows)
  .catch(error => { console.error(error); process.exitCode = 1; });
