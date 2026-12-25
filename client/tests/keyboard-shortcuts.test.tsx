import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { blankDraft } from "../src/conversation-drafts";
import { ConversationInput } from "../src/conversation-input";
import { ShortcutsModal } from "../src/shortcuts-modal";
import { isMacPlatform, workspaceDialogShortcut } from "../src/shortcut-keys";
import { FakeControl } from "./fake-control";

function container(t: TestContext) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  return { host, root };
}

test("workspace dialog shortcuts accept unshifted K and / without Alt", () => {
  assert.equal(workspaceDialogShortcut("K", false, false), "palette");
  assert.equal(workspaceDialogShortcut("k", false, false), "palette");
  assert.equal(workspaceDialogShortcut("/", false, false), "shortcuts");
  assert.equal(workspaceDialogShortcut("k", true, false), undefined);
  assert.equal(workspaceDialogShortcut("/", false, true), undefined);
  assert.equal(workspaceDialogShortcut("?", false, true), undefined);
  assert.equal(workspaceDialogShortcut("b", false, false), undefined);
  assert.equal(isMacPlatform("darwin"), true);
  assert.equal(isMacPlatform("linux"), false);
  assert.equal(isMacPlatform("win32"), false);
});

for (const platform of ["darwin", "linux", "win32"]) {
  const mac = platform === "darwin";

  test(platform + " queue hints track editable reply and pending queue state and match the steering key", async t => {
    const { root, host } = container(t);
    const control = new FakeControl();
    control.handle("conversation.queueSteer", () => null);
    const client = new ControlClient(control.open, "queue-shortcuts");
    await act(async () => client.start());
    t.after(() => client.stop());
    const queuedMessages = [{ id: "q1", createdAt: new Date(0).toISOString(), text: "Queued instruction", attachments: [] }];
    const render = (props: Partial<ComponentProps<typeof ConversationInput>>) => act(async () => {
      root.render(<ConversationInput client={client} sessionId="session:queue" status={{ canSend: true }} mac={mac} {...props} />);
    });
    const hint = () => host.querySelector(".composer-queue-hint")?.textContent;
    const expected = mac ? "Enter queue · ⌘↵ steer · ⌥↑ edit queued" : "Enter queue · Ctrl+↵ steer · Alt+↑ edit queued";
    await render({});
    assert.equal(hint(), undefined);
    await render({ replying: true });
    assert.equal(hint(), expected);
    await render({ replying: true, status: { canSend: false } });
    assert.equal(hint(), undefined);
    await render({ replying: true, unsent: { ...blankDraft, sending: true } });
    assert.equal(hint(), undefined);
    await render({ queuedMessages, frozen: true });
    assert.equal(hint(), undefined);
    await render({ queuedMessages });
    assert.equal(hint(), expected);
    const input = host.querySelector<HTMLTextAreaElement>(".composer-input")!;
    const press = (key: string, modifiers: KeyboardEventInit) => act(async () => {
      input.dispatchEvent(new window.KeyboardEvent("keydown", { key, ...modifiers, bubbles: true, cancelable: true }));
    });
    const steers = () => control.requests.filter(request => request.method === "conversation.queueSteer");
    await press("Enter", mac ? { ctrlKey: true } : { metaKey: true });
    assert.equal(steers().length, 0);
    await press("Enter", mac ? { metaKey: true } : { ctrlKey: true });
    assert.equal(steers().length, 1);
    await press("ArrowUp", { altKey: true });
    assert.equal(host.querySelector<HTMLTextAreaElement>('[aria-label="Edit queued message"]')?.value, "Queued instruction");
  });

  test(platform + " shortcuts dialog lists each group and returns focus on Escape or Close", async t => {
    const { root, host } = container(t);
    const close = t.mock.fn(() => render(false));
    const render = (open: boolean) => root.render(<>
      <button type="button">Launch shortcuts</button>
      {open && <ShortcutsModal mac={mac} onClose={close} />}
    </>);
    await act(() => render(false));
    const opener = host.querySelector("button")!;
    opener.focus();
    for (const dismiss of ["Escape", "Close"]) {
      await act(() => render(true));
      const dialog = host.querySelector("dialog")!;
      assert.ok(dialog.open);
      assert.equal(dialog.querySelector("h2")?.textContent, "Keyboard shortcuts");
      assert.deepEqual([...dialog.querySelectorAll("h3")].map(heading => heading.textContent),
        ["Global Navigation", "Right Sidebar", "Composer", "Context Menu & Dialogs"]);
      const keys = [...dialog.querySelectorAll("kbd")].map(key => key.textContent);
      for (const label of ["Find", "Find next", "Find previous"]) assert.ok([...dialog.querySelectorAll("dt")].some(dt => dt.textContent === label));
      for (const binding of mac ? ["⌘F", "⌘G", "⌘⇧G"] : ["Ctrl+F", "Ctrl+G", "Ctrl+Shift+G"]) assert.ok(keys.some(key => key?.includes(binding)));
      for (const binding of mac ? ["⌘K", "⌘/", "⌘⌥B", "⌘⇧R", "⌘⇧T", "⌘⇧E", "⌘↵", "⌥↑"] :
        ["Ctrl+K", "Ctrl+/", "Ctrl+Alt+B", "Ctrl+Shift+R", "Ctrl+Shift+T", "Ctrl+Shift+E", "Ctrl+↵", "Alt+↑"]) assert.ok(keys.includes(binding), binding);
      assert.ok(!keys.includes(mac ? "Ctrl+/" : "⌘/"));
      const button = dialog.querySelector("button")!;
      assert.equal(document.activeElement, button);
      await act(() => {
        if (dismiss === "Close") button.click();
        else button.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
      });
      assert.equal(host.querySelector("dialog"), null);
      assert.equal(document.activeElement, opener);
    }
    assert.equal(close.mock.callCount(), 2);
  });
}
