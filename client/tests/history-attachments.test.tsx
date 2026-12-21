import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { AttachmentPreview, MAX_PREVIEW_BYTES } from "../src/attachment-preview";
import { FlowMessage } from "../src/conversation-flow";
import { ControlClient } from "../src/control-client";
import type { ConversationAttachment } from "../src/generated/contract";
import { FakeControl } from "./fake-control";

const image: ConversationAttachment = { id: "attachment:image", kind: "image", name: "shot.png",
  sizeBytes: 8, mimeType: "image/png", remotePath: "/session/attachments/shot.png" };

function attachment(name: string, data: string, mimeType = "application/octet-stream"): ConversationAttachment {
  return { ...image, name, id: "attachment:" + name, kind: "file", mimeType, sizeBytes: Buffer.byteLength(data) };
}

async function history(t: TestContext, attachments: ConversationAttachment[], data: string, text = "", chunkBytes = 4) {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "attachment-preview", 1);
  const bytes = Buffer.from(data);
  let bytesRead = 0;
  control.handle("conversation.readAttachment", ({ offset, limit }) => {
    const end = Math.min(offset + chunkBytes, offset + limit, bytes.length);
    bytesRead += end - offset;
    return { base64: bytes.subarray(offset, end).toString("base64"), nextOffset: end < bytes.length ? end : null };
  });
  client.start();
  const node = document.createElement("div");
  document.body.appendChild(node);
  const root = createRoot(node);
  t.after(() => act(async () => { root.unmount(); node.remove(); client.stop(); }));
  await control.until(() => client.store.getState().status === "connected");
  await act(async () => root.render(<FlowMessage content={{ kind: "user", text, attachments }}
    sessionId="session:one" client={client} />));
  const reads = () => control.requests.flatMap(request => request.method === "conversation.readAttachment" ? [request.params.input] : []);
  return { node, reads, bytesRead: () => bytesRead, clear: () => act(async () => root.render(null)) };
}

const click = (el: Element) => act(async () => { (el as HTMLElement).click(); });
const preview = () => document.querySelector("dialog")!;
const button = (within: Element, label: string) => within.querySelector(`button[aria-label="${label}"]`)!;

test("historical thumbnails load near the viewport, share URLs with the lightbox and release them on unmount", async t => {
  const observers = new Map<Element, (visible: boolean) => void>();
  const original = globalThis.IntersectionObserver;
  Object.assign(globalThis, { IntersectionObserver: class {
    constructor(private callback: (entries: { isIntersecting: boolean }[]) => void) {}
    observe(el: Element) { observers.set(el, visible => this.callback([{ isIntersecting: visible }])); }
    disconnect() {}
  } });
  t.after(() => {
    if (original) globalThis.IntersectionObserver = original;
    else Reflect.deleteProperty(globalThis, "IntersectionObserver");
  });
  let imagesCreated = 0;
  t.mock.method(URL, "createObjectURL", () => `blob:image-${++imagesCreated}`);
  const revoke = t.mock.method(URL, "revokeObjectURL", () => {});
  const second: ConversationAttachment = { ...image, id: "attachment:second", name: "second.png" };
  const { node, reads, clear } = await history(t, [image, second], "01234567");
  const tile = button(node, "Preview shot.png");
  assert.equal(node.querySelector(".conversation-bubble"), null);
  assert.deepEqual(reads(), []);
  await act(async () => observers.get(tile)!(false));
  assert.deepEqual(reads(), []);
  await act(async () => observers.get(tile)!(true));
  assert.equal(tile.querySelector("img")?.src, "blob:image-1");
  assert.deepEqual(reads(), [0, 4].map(offset => ({ sessionId: "session:one", attachmentId: image.id, offset, limit: image.sizeBytes - offset })));

  await click(tile);
  assert.equal(preview().querySelector("img")?.src, "blob:image-1");
  await click(button(preview(), "Zoom in"));
  assert.match(preview().textContent, /125%/);
  await click(button(preview(), "Zoom out"));
  assert.match(preview().textContent, /100%/);
  await click(button(preview(), "Next image"));
  assert.equal(preview().querySelector("img")?.src, "blob:image-2");
  await act(async () => { preview().dispatchEvent(new page.KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }) as unknown as Event); });
  assert.equal(preview().querySelector("img")?.alt, "shot.png");
  await act(async () => { document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as unknown as Event); });
  assert.equal(preview(), null);
  assert.equal(reads().length, 4);
  assert.equal(imagesCreated, 2);
  await clear();
  assert.deepEqual(revoke.mock.calls.map(call => call.arguments[0]), ["blob:image-1", "blob:image-2"]);
});

test("history previews a log by numbered UTF-8 lines and shows binary metadata without fetching bytes", async t => {
  const data = "first\nPartial\nthird";
  const log = attachment("run.log", data);
  const pdf = attachment("run.pdf", data, "application/pdf");
  const { node, reads } = await history(t, [log, pdf], data, "details");
  assert.equal(node.querySelector(".conversation-bubble")?.nextElementSibling?.className, "sent-file-chips");
  assert.equal(reads().length, 0);
  await click(button(node, "Preview run.pdf"));
  assert.match(preview().textContent, /application\/pdf/);
  assert.equal(reads().length, 0);
  await click(button(preview(), "Close preview"));
  await click(button(node, "Preview run.log"));
  assert.equal(preview().querySelector("code")?.textContent, data);
  assert.equal(preview().querySelector(".attachment-line-numbers")?.textContent, "1\n2\n3");
  assert.ok(reads().every(call => call.attachmentId === log.id));
  await click(preview().querySelector("code")!);
  assert.ok(preview(), "Keep the preview open when the user clicks its contents");
  await act(async () => {
    for (const type of ["pointerdown", "pointerup", "click"]) {
      preview().dispatchEvent(new page.PointerEvent(type, { bubbles: true, button: 0, clientX: -1 }) as unknown as Event);
    }
  });
  assert.equal(preview(), null, "Close the preview when the click targets the dialog backdrop");
});

test("history extension badges handle missing, trailing and long extensions", async t => {
  const names = ["Makefile", "filename.", "example.LONGSUFFIX"];
  const { node } = await history(t, names.map(name => attachment(name, "abc")), "abc");
  assert.deepEqual([...node.querySelectorAll(".sent-file-ext")].map(el => el.textContent), ["FILE", "FILE", "LONGSU"],
    "Use attachmentExtension for history badges, with FILE for missing extensions and at most six characters");
});

test("large single-line JSON previews stop reading at 256 KiB and discard the preview when closed", async t => {
  const data = '"' + "a".repeat(1024 * 1024 - 2) + '"';
  const { node, bytesRead } = await history(t, [attachment("report.json", data)], data, "", 60000);
  await click(button(node, "Preview report.json"));
  assert.equal(MAX_PREVIEW_BYTES, 256 * 1024, "Limit attachment text previews to 256 KiB");
  assert.equal(bytesRead(), MAX_PREVIEW_BYTES, "Stop conversation.readAttachment after the text preview byte limit");
  assert.equal(preview().querySelector("code")?.textContent, data.slice(0, MAX_PREVIEW_BYTES),
    "Render only the bounded UTF-8 preview");
  assert.match(preview().textContent, /Preview truncated to the first 256 KiB of 1 MiB\./, "Explain the preview byte limit in the dialog");
  await click(button(preview(), "Close preview"));
  await click(button(node, "Preview report.json"));
  assert.equal(bytesRead(), 2 * MAX_PREVIEW_BYTES, "Release historical text bytes on close; read a fresh bounded preview on reopen");
});

test("local draft text reads a bounded slice, preserving UTF-8 at the truncation boundary", async t => {
  const data = "a".repeat(MAX_PREVIEW_BYTES - 1) + "€";
  const file = new File([data], "draft.txt", { type: "text/plain" });
  const slice = t.mock.method(file, "slice");
  const node = document.createElement("div");
  document.body.appendChild(node);
  const root = createRoot(node);
  t.after(() => act(async () => { root.unmount(); node.remove(); }));
  await act(async () => root.render(<AttachmentPreview items={[{ ...attachment(file.name, data), file }]}
    initialId={"attachment:" + file.name} onClose={() => {}} />));
  assert.deepEqual(slice.mock.calls.map(call => call.arguments), [[0, MAX_PREVIEW_BYTES]],
    "Slice the local File before reading its text into memory");
  assert.equal(preview().querySelector("code")?.textContent, data.slice(0, -1),
    "Avoid displaying a partial UTF-8 character at the preview limit");
});

test("NUL bytes in a .log file show binary metadata instead of a text preview", async t => {
  const data = "first\0data";
  const { node } = await history(t, [attachment("fake-binary.log", data)], data);
  await click(button(node, "Preview fake-binary.log"));
  assert.equal(preview().querySelector("code"), null, "Check preview bytes for NUL before decoding a text-like filename");
  assert.match(preview().textContent, /No inline preview for this file type\./);
  assert.match(preview().textContent, /application\/octet-stream · 10 B/);
});

for (const [repeat, data] of [[200, "line\n".repeat(200)], [2, "a\nb\n"]] as const) {
  test(`a trailing newline after ${repeat} lines creates no extra line or next page`, async t => {
    const { node } = await history(t, [attachment("lines.txt", data)], data, "", 4096);
    await click(button(node, "Preview lines.txt"));
    assert.equal(preview().querySelector(".attachment-line-numbers")?.textContent,
      Array.from({ length: repeat }, (_, index) => String(index + 1)).join("\n"),
      "Count the final line ending as part of the preceding line");
    if (repeat === 200) {
      const next = [...preview().querySelectorAll("button")].find(el => el.textContent === "Next lines");
      assert.equal(next?.disabled, true, "Disable Next lines when the 200th newline is the end of the preview");
    }
  });
}
