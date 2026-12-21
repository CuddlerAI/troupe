import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { ControlClient } from "../src/control-client";
import { ConversationDropArea, ConversationInput, editMessage, unsentMessages } from "../src/conversation-input";
import type { ConversationAttachment } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

const sessionId = "session:first";
function file(name: string, contents: string | Uint8Array, type = "text/plain") {
  return new page.File([contents], name, { type }) as unknown as File;
}

async function setup(t: TestContext, chunkSize = 2) {
  unsentMessages.setState({}, true);
  const control = new FakeControl();
  const metadata = new Map<string, ConversationAttachment>();
  let nextId = 0;
  control.handle("conversation.beginAttachment", ({ mimeType, sizeBytes, name }) => {
    const attachmentId = `attachment:${++nextId}`;
    metadata.set(attachmentId, { id: attachmentId, mimeType, sizeBytes, name, kind: mimeType.startsWith("image/") ? "image" : "file", remotePath: `/session/files/${name}` });
    return { attachmentId, chunkSize };
  });
  control.handle("conversation.appendAttachment", ({ offset, base64 }) => ({ receivedBytes: offset + atob(base64).length }));
  control.handle("conversation.finishAttachment", ({ attachmentId }) => metadata.get(attachmentId)!);
  control.handle("conversation.deleteAttachment", ({ attachmentId }) => { metadata.delete(attachmentId); return null; });
  control.handle("conversation.send", () => null);
  const client = new ControlClient(control.open, "test");
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(async () => {
    root.unmount();
    host.remove();
    client.stop();
    unsentMessages.setState({}, true);
  }));
  function Composer({ id }: { id: string }) {
    const unsent = useStore(unsentMessages, state => state[id]);
    return <ConversationDropArea client={client} sessionId={id} enabled={!unsent?.sending}>
      <div className="conversation-scroll" />
      <ConversationInput client={client} sessionId={id} unsent={unsent} status={{ canSend: true }} />
    </ConversationDropArea>;
  }
  const show = (id: string) => act(async () => root.render(<Composer key={id} id={id} />));
  await show(sessionId);
  const find = <T extends HTMLElement>(selector: string) => host.querySelector<T>(selector)!;
  const button = (label: string) => find<HTMLButtonElement>(`button[aria-label="${label}"]`);
  const draft = (id = sessionId) => unsentMessages.getState()[id];
  const until = (condition: () => boolean) => act(async () => control.until(condition));
  const event = (element: Element, name: string, data?: object) => {
    const dispatched = Object.assign(new page.Event(name, { bubbles: true, cancelable: true }), data);
    return element.dispatchEvent(dispatched as unknown as Event);
  };
  const pick = (files: File[]) => act(async () => {
    const input = find<HTMLInputElement>("input[type=file]");
    Object.defineProperty(input, "files", { configurable: true, value: files });
    event(input, "change");
  });
  return { control, show, find, button, draft, until, event, pick };
}

test("pasted images show immediately, send waits for every acknowledged chunk and supports image-only messages", async t => {
  const { control, find, button, draft, until, event } = await setup(t);
  const created = t.mock.method(URL, "createObjectURL", () => "blob:clipboard-image");
  const revoked = t.mock.method(URL, "revokeObjectURL", () => {});
  let release: (() => void) | undefined;
  control.handle("conversation.appendAttachment", ({ offset, base64 }) => {
    if (offset === 2) release = control.hold("conversation.appendAttachment");
    return { receivedBytes: offset + atob(base64).length };
  });
  const text = find<HTMLTextAreaElement>("textarea");
  const badges = find(".composer-foot").querySelectorAll(".badge");
  assert.ok(!Array.from(badges).some(badge => badge.textContent === "Manager"), "Remove the static Manager badge from the composer footer");
  assert.equal(event(text, "paste", { clipboardData: { items: [{ kind: "string" }] } }), true);
  const image = file("clipboard.png", "abcd", "image/png");
  await act(async () => {
    editMessage(sessionId, "Caption");
    assert.equal(event(text, "paste", { clipboardData: { items: [{ kind: "file", getAsFile: () => image }] } }), false);
  });
  await until(() => !!release);
  assert.equal(find<HTMLImageElement>("img").src, "blob:clipboard-image");
  assert.equal(find(".composer-image-number").textContent, "#1");
  assert.equal(find<HTMLProgressElement>("progress").value, 2);
  assert.equal(find(".manager-status").textContent, "Uploading...");
  assert.equal(button("Send").disabled, true);
  await act(async () => { editMessage(sessionId, ""); release!(); });
  await until(() => draft().attachments[0].status === "ready");
  assert.ok(!find(".manager-status"), "Hide the upload status when the final attachment is ready");
  assert.equal(button("Send").disabled, false);
  await act(async () => button("Send").click());
  await until(() => !draft().attachments.length);
  assert.deepEqual(control.requests.find(r => r.method === "conversation.send")?.params.input, { sessionId, mode: "auto", text: "", attachmentIds: ["attachment:1"] });
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.appendAttachment").map(r => atob(r.params.input.base64)), ["ab", "cd"]);
  assert.equal(created.mock.callCount(), 1);
  assert.deepEqual(revoked.mock.calls.map(call => call.arguments), [["blob:clipboard-image"]]);
});

test("files dropped over conversation history stay in their session, failed uploads can retry and ready files can be removed", async t => {
  const { control, show, find, button, draft, until, event } = await setup(t);
  const history = find(".conversation-scroll");
  const transfer = { dataTransfer: { types: ["Files"], files: [file("trace.log", "abc")] } };
  await act(async () => {
    editMessage(sessionId, "Read trace");
    assert.equal(event(history, "dragenter", transfer), false);
    assert.equal(event(history, "dragover", transfer), false);
  });
  assert.equal(find(".composer-drop-overlay").textContent, "Drop files to attach");
  control.handle("conversation.finishAttachment", () => { throw new FakeRpcError("Machine offline", -32000); });
  await act(async () => { event(history, "drop", transfer); });
  await until(() => draft().attachments[0]?.status === "failed");
  assert.equal(find(".composer-drop-overlay"), null);
  assert.ok(find("[role=alert]").textContent?.includes("Machine offline"));
  assert.equal(button("Send").disabled, true);
  await show("session:second");
  assert.equal(find<HTMLTextAreaElement>("textarea").value, "");
  assert.equal(find(".composer-file-tile"), null);
  await act(async () => editMessage("session:second", "Other draft"));
  await show(sessionId);
  assert.equal(find<HTMLTextAreaElement>("textarea").value, "Read trace");
  assert.ok(find(".composer-file-meta").textContent?.includes("Upload failed"));
  control.handle("conversation.finishAttachment", ({ attachmentId }) => ({
    id: attachmentId, kind: "file", name: "trace.log", mimeType: "text/plain", sizeBytes: 3, remotePath: "/session/trace.log",
  }));
  await act(async () => button("Retry trace.log").click());
  await until(() => draft().attachments[0].status === "ready");
  assert.ok(find(".composer-file-meta").textContent?.includes("3 B"));
  await act(async () => button("Remove trace.log").click());
  await until(() => !draft().attachments.length);
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.deleteAttachment").map(r => r.params.input), [
    { sessionId, attachmentId: "attachment:1" }, { sessionId, attachmentId: "attachment:2" },
  ]);
  assert.equal(draft("session:second").text, "Other draft");
});

test("the multi-file picker enforces byte and count limits and safely removes an upload before begin returns", async t => {
  const { control, find, button, draft, until, pick } = await setup(t);
  const open = t.mock.method(find<HTMLInputElement>("input[type=file]"), "click");
  await act(async () => button("Attach file").click());
  assert.equal(open.mock.callCount(), 1);
  assert.equal(find<HTMLInputElement>("input[type=file]").multiple, true);
  const release = control.hold("conversation.beginAttachment");
  const valid = Array.from({ length: 6 }, (_, index) => file(`part-${index}.txt`, "x"));
  await pick([file("empty.txt", ""), file("large.bin", new Uint8Array(10 * 1024 * 1024 + 1)), ...valid]);
  assert.deepEqual(draft().attachments.map(a => a.name), valid.slice(0, 5).map(f => f.name));
  const alerts = find("[role=alert]").textContent;
  assert.ok(alerts?.includes("is empty"));
  assert.ok(alerts?.includes("10 MiB"));
  assert.ok(alerts?.includes("up to 5 files"));
  await act(async () => button("Dismiss error").click());
  assert.equal(find("[role=alert]"), null);
  await act(async () => button("Remove part-0.txt").click());
  await act(async () => release());
  await until(() => draft().attachments.length === 4 && draft().attachments.every(a => a.status === "ready"));
  assert.ok(!control.requests.filter(r => r.method === "conversation.appendAttachment").map(r => r.params.input.attachmentId).includes("attachment:1"));
  assert.deepEqual(control.requests.find(r => r.method === "conversation.deleteAttachment")?.params.input, { sessionId, attachmentId: "attachment:1" });
});

test("terminal rejection retains the exact attachment IDs and caption for resubmission", async t => {
  const { control, button, draft, until, pick } = await setup(t);
  await pick([file("one.txt", "1"), file("two.txt", "2")]);
  await until(() => draft().attachments.every(a => a.status === "ready"));
  await act(async () => editMessage(sessionId, " Compare "));
  control.handle("conversation.send", () => { throw new FakeRpcError("Terminal stopped", -32000); });
  await act(async () => button("Send").click());
  await until(() => draft().error === "Terminal stopped");
  assert.equal(draft().text, " Compare ");
  control.handle("conversation.send", () => null);
  await act(async () => button("Send").click());
  await until(() => !draft().text);
  const payload = { sessionId, mode: "auto", text: " Compare ", attachmentIds: ["attachment:1", "attachment:2"] };
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.send").map(r => r.params.input), [payload, payload]);
});

test("draft thumbnails and text files open their local previews before upload completes", async t => {
  const { control, button, pick } = await setup(t);
  t.mock.method(URL, "createObjectURL", () => "blob:draft-image");
  t.mock.method(URL, "revokeObjectURL", () => {});
  const release = control.hold("conversation.beginAttachment");
  await pick([file("one.png", "x", ""), file("two.png", "y", "image/png"), file("trace.log", "first\nsecond")]);
  const dialog = () => document.querySelector<HTMLDialogElement>("dialog");
  const close = () => act(async () => {
    document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as unknown as Event);
  });
  await act(async () => button("Preview one.png").click());
  assert.equal(dialog()?.getAttribute("aria-label"), "Image preview");
  await act(async () => dialog()!.querySelector<HTMLButtonElement>('[aria-label="Next image"]')!.click());
  assert.ok(dialog()?.textContent?.includes("two.png"));
  await close();
  assert.equal(dialog(), null);
  await act(async () => button("Preview trace.log").click());
  assert.equal(dialog()?.getAttribute("aria-label"), "File preview");
  assert.equal(dialog()?.querySelector(".attachment-line-numbers")?.textContent, "1\n2");
  assert.equal(dialog()?.querySelector("code")?.textContent, "first\nsecond");
  await close();
  await act(async () => release());
});

test("a lost send acknowledgment allows a published attachment to be cleared from the draft without deleting history", async t => {
  const { control, button, draft, until, pick } = await setup(t);
  await pick([file("note.txt", "x")]);
  await until(() => draft().attachments[0].status === "ready");
  control.handle("conversation.send", () => {
    control.emit({ kind: "conversationAppended", entry: { id: "entry:sent", sessionId, turnId: "turn:sent", createdAt: new Date().toISOString(),
      content: { kind: "user", text: "", attachments: [
        { id: "attachment:1", name: "note.txt", mimeType: "text/plain", sizeBytes: 1, kind: "file", remotePath: "/session/note.txt" },
      ] } } });
    throw new FakeRpcError("Delivery unconfirmed", -32000);
  });
  await act(async () => button("Send").click());
  await until(() => draft().error === "Delivery unconfirmed");
  await act(async () => button("Send").click());
  assert.ok(draft().error?.includes("already appears in the conversation"));
  assert.equal(control.requests.filter(r => r.method === "conversation.send").length, 1);
  await act(async () => button("Remove note.txt").click());
  assert.equal(draft().attachments.length, 0);
  assert.equal(control.requests.filter(r => r.method === "conversation.deleteAttachment").length, 0);
});

test("removing a failed upload restores text-only send even when remote cleanup fails", async t => {
  const { control, button, draft, until, pick } = await setup(t);
  const offline = () => { throw new FakeRpcError("Machine offline", -32000); };
  control.handle("conversation.finishAttachment", offline);
  control.handle("conversation.deleteAttachment", offline);
  await pick([file("offline.log", "x")]);
  await until(() => draft().attachments[0]?.status === "failed");
  await act(async () => editMessage(sessionId, "Continue with text"));
  assert.equal(button("Send").disabled, true);
  const release = control.hold("conversation.deleteAttachment");
  await act(async () => button("Remove offline.log").click());
  await until(() => control.requests.some(r => r.method === "conversation.deleteAttachment"));
  const remedy = "Remove the failed attachment from the local draft before remote cleanup, and keep Send enabled if deletion fails.";
  assert.equal(draft().attachments.length, 0, remedy);
  assert.equal(button("Send").disabled, false, remedy);
  await act(async () => release());
  assert.doesNotMatch(draft().error, /upload failed/i, "Report server cleanup separately from the completed local removal.");
  await act(async () => button("Send").click());
  await until(() => !draft().text);
  assert.deepEqual(control.requests.find(r => r.method === "conversation.send")?.params.input, { sessionId, mode: "auto", text: "Continue with text" });
});

test("unnamed clipboard images keep their MIME extension and chunks preserve their original bytes", async t => {
  const { control, find, event, until, draft } = await setup(t);
  t.mock.method(URL, "createObjectURL", () => "blob:pasted");
  t.mock.method(URL, "revokeObjectURL", () => {});
  const files = ["image/png", "image/jpeg", "image/webp"].map(mime => file("", "x", mime));
  const slice = files[0].slice.bind(files[0]);
  t.mock.method(files[0], "slice", (start?: number, end?: number) => slice(start, end, 'image/png;label="a,b"'));
  const items = files.map(image => ({ kind: "file", getAsFile: () => image }));
  await act(async () => { event(find("textarea"), "paste", { clipboardData: { items } }); });
  await until(() => draft().attachments.length === 3 && draft().attachments.every(item => item.status === "ready"));
  assert.deepEqual(control.requests.filter(request => request.method === "conversation.beginAttachment").map(request => request.params.input.name),
    ["clipboard-image.png", "clipboard-image.jpg", "clipboard-image.webp"], "Give unnamed pasted images their correct MIME extension.");
  assert.deepEqual(control.requests.filter(request => request.method === "conversation.appendAttachment").map(request => request.params.input.base64),
    ["eA==", "eA==", "eA=="], "Extract the base64 payload after the complete MIME header, including parameters containing commas.");
});

test("ending a drag or leaving the window dismisses the overlay and resets the nested drag depth", async t => {
  const { find, event } = await setup(t);
  const transfer = { dataTransfer: { types: ["Files"], files: [] } };
  for (const cancel of ["dragend", "blur"]) {
    await act(async () => {
      event(find(".conversation-scroll"), "dragenter", transfer);
      event(find(".composer-box"), "dragenter", transfer);
    });
    assert.ok(find(".composer-drop-overlay"));
    await act(async () => { page.dispatchEvent(new page.Event(cancel)); });
    assert.equal(find(".composer-drop-overlay"), null, `Dismiss the drop overlay on window ${cancel}.`);
    await act(async () => { event(find(".conversation-scroll"), "dragenter", transfer); });
    await act(async () => { event(find(".conversation-scroll"), "dragleave", transfer); });
    assert.equal(find(".composer-drop-overlay"), null, `Reset the nested drag depth on window ${cancel}.`);
  }
});

test("UTF-8 pastes convert at 32 KiB, preserve the draft, and allow Shift paste inline", async t => {
  const { control, find, draft, until, event } = await setup(t, 64 * 1024);
  const input = find<HTMLTextAreaElement>("textarea");
  const paste = (text: string) => event(input, "paste", { clipboardData: { getData: (type: string) => type === "text/plain" ? text : "" } });
  const shift = (type: string, key: string, held: boolean) => input.dispatchEvent(new page.KeyboardEvent(type,
    { key, ctrlKey: true, shiftKey: held, bubbles: true }) as unknown as Event);
  const large = "é".repeat(16 * 1024);
  await act(async () => editMessage(sessionId, "Keep this caption"));
  await act(async () => {
    assert.equal(paste(large.slice(1) + "a"), true);
    shift("keydown", "V", true);
    assert.equal(paste(large), true);
    shift("keyup", "Shift", false);
    assert.equal(paste(large), false);
    assert.equal(paste(large), false);
  });
  await until(() => draft().attachments.length === 2 && draft().attachments.every(item => item.status === "ready"));
  const [first, second] = draft().attachments;
  assert.match(first.name, /^pasted-text-\d+\.txt$/);
  assert.notEqual(first.name, second.name);
  assert.equal(first.file.size, 32768);
  assert.equal(first.mimeType, "text/plain");
  const bytes = control.requests.find(item => item.method === "conversation.appendAttachment")!.params.input.base64;
  assert.equal(Buffer.from(bytes, "base64").toString("utf8"), large);
  await act(async () => { assert.equal(paste("x".repeat(10 * 1024 * 1024 + 1)), false); });
  assert.match(draft().error, /10 MiB/);
  assert.equal(draft().attachments.length, 2);
  await act(async () => { for (let i = 0; i < 4; i++) paste(large); });
  await until(() => draft().attachments.every(item => item.status === "ready"));
  assert.equal(draft().attachments.length, 5);
  assert.match(draft().error, /5 files/);
  assert.equal(input.value, "Keep this caption");
});
