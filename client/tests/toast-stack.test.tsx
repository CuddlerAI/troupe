import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, Activity, StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { ModalDialog } from "../src/modal-dialog";
import { useToastStack, type Notify } from "../src/toast-stack";

async function mount(t: TestContext) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  function Example() {
    const { notify, toastStack } = useToastStack();
    return <>
      <button type="button" onClick={() => notify("Checking")}>Info</button>
      <button type="button" onClick={() => notify("Saved", "success")}>Success</button>
      <button type="button" onClick={() => notify("Clipboard unavailable.", "error", "/project")}>Error</button>
      {toastStack}
    </>;
  }
  function Layers() {
    const [depth, setDepth] = useState(0);
    return <>
      <button onClick={() => setDepth(1)}>Open outer</button>
      {depth === 2 && <ModalDialog aria-label="Inner" onDismiss={() => setDepth(1)}>
        <button onClick={() => setDepth(1)}>Close inner</button>
      </ModalDialog>}
      {depth > 0 && <ModalDialog aria-label="Outer" onDismiss={() => setDepth(0)}>
        <button onClick={() => setDepth(2)}>Open inner</button>
        <button onClick={() => setDepth(0)}>Close outer</button>
      </ModalDialog>}
    </>;
  }
  await act(async () => root.render(<><Example /><Layers /></>));
  return host;
}

test("stacked info and success notices expire independently while errors retain a selectable fallback and dismiss button", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let elapsed = 0;
  t.mock.method(performance, "now", () => elapsed);
  const host = await mount(t);
  const [info, success, error] = host.querySelectorAll("button");
  const notices = () => [...host.querySelectorAll<HTMLElement>(".toast-item")].map(item => item.dataset.level);
  await act(async () => { info.click(); error.click(); });
  const tick = (ms: number) => act(async () => {
    elapsed += ms;
    t.mock.timers.tick(ms);
  });
  await tick(500);
  await act(async () => success.click());
  assert.deepEqual(notices(), ["info", "error", "success"]);
  await tick(2499);
  assert.equal(host.querySelectorAll('[role="status"]').length, 2);
  await tick(1);
  assert.deepEqual(notices(), ["error", "success"]);
  await tick(30_000);
  assert.deepEqual(notices(), ["error"]);
  const alert = host.querySelector('[role="alert"]')!;
  assert.ok(alert.querySelector('svg.toast-warning[aria-hidden="true"]'));
  const dismiss = alert.querySelector<HTMLButtonElement>('button[aria-label="Dismiss notification"]')!;
  assert.ok(dismiss.querySelector('svg[aria-hidden="true"]'));
  const field = alert.querySelector("textarea")!;
  field.focus();
  assert.equal(field.value.slice(field.selectionStart, field.selectionEnd), "/project");
  await act(async () => dismiss.click());
  assert.equal(host.querySelector(".toast-stack"), null);
});

test("an error follows dialog opening order and returns through each unmount without a focus event", async t => {
  const host = await mount(t);
  const click = (name: string) => act(async () => {
    const button = [...host.querySelectorAll("button")].find(item => item.textContent === name);
    assert.ok(button);
    button.click();
  });
  const error = host.querySelectorAll("button")[2];
  await act(async () => error.click());
  const parent = () => host.querySelector(".toast-stack")?.parentElement;
  await click("Open outer");
  const outer = host.querySelector('dialog[aria-label="Outer"]')!;
  assert.equal(parent(), outer);
  await click("Open inner");
  const inner = host.querySelector('dialog[aria-label="Inner"]')!;
  assert.deepEqual([...host.querySelectorAll("dialog")], [inner, outer]);
  assert.equal(parent(), inner);
  assert.equal(document.activeElement, document.body);
  await click("Close inner");
  assert.equal(parent(), outer);
  await click("Close outer");
  assert.equal(parent(), host);
  await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Dismiss notification"]')!.click());
  assert.equal(host.querySelector(".toast-stack"), null);
});

test("detaching clears the timer, reattaching uses the original deadline and late notifications after unmount stay inert", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let elapsed = 0;
  t.mock.method(performance, "now", () => elapsed);
  const scheduled = t.mock.method(globalThis, "setTimeout");
  const canceled = t.mock.method(globalThis, "clearTimeout");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  let notify!: Notify;
  function Example() {
    const stack = useToastStack();
    return <><button onClick={() => { notify = stack.notify; notify("Checking"); }}>Send</button>{stack.toastStack}</>;
  }
  const render = (mode: "visible" | "hidden") => act(async () => root.render(
    <StrictMode><Activity mode={mode}><Example /></Activity></StrictMode>
  ));
  await render("visible");
  await act(async () => host.querySelector("button")!.click());
  const timer = scheduled.mock.calls.find(call => call.arguments[1] === 3000)?.result;
  assert.ok(timer);
  await render("hidden");
  assert.ok(canceled.mock.calls.some(call => call.arguments[0] === timer));
  elapsed = 1200;
  t.mock.timers.tick(1200);
  await render("visible");
  assert.equal(host.querySelector('[role="status"]')?.textContent, "Checking");
  assert.ok(scheduled.mock.calls.some(call => call.arguments[1] === 1800));
  await act(async () => { elapsed = 3000; t.mock.timers.tick(1800); });
  assert.equal(host.querySelector('[role="status"]'), null);
  await act(async () => notify("Saving"));
  const pending = scheduled.mock.calls.at(-1)!.result;
  await act(async () => root.unmount());
  assert.ok(canceled.mock.calls.some(call => call.arguments[0] === pending));
  const count = scheduled.mock.callCount();
  await Promise.resolve().then(() => notify("Saved", "success"));
  assert.equal(scheduled.mock.callCount(), count);
});

test("error toasts support Copy path with clipboard fallback and Retry actions", async t => {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  let retried = 0;
  let notify!: Notify;
  function Example() {
    const stack = useToastStack();
    notify = stack.notify;
    return <>{stack.toastStack}</>;
  }
  await act(async () => root.render(<Example />));

  const copied: string[] = [];
  let failCopy = false;
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        if (failCopy) throw new Error("Denied");
        copied.push(text);
      },
    },
  });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });

  await act(async () => {
    notify("Machine gpu-box is offline.", "error", undefined, {
      copyPath: "/work/troupe/src/main.rs",
      onRetry: () => { retried++; },
    });
  });
  const alert = host.querySelector('[role="alert"]')!;
  assert.match(alert.textContent ?? "", /Machine gpu-box is offline\./);
  assert.match(alert.textContent ?? "", /\/work\/troupe\/src\/main\.rs/);
  const copyBtn = [...alert.querySelectorAll("button")].find(btn => btn.textContent?.includes("Copy path"))!;
  await act(async () => copyBtn.click());
  assert.deepEqual(copied, ["/work/troupe/src/main.rs"]);
  assert.match(host.querySelector('[role="status"]')?.textContent ?? "", /Path copied\./);

  failCopy = true;
  await act(async () => copyBtn.click());
  const fallback = alert.querySelector<HTMLTextAreaElement>('textarea[aria-label="Text to copy"]');
  assert.equal(fallback?.value, "/work/troupe/src/main.rs");

  const retryBtn = [...alert.querySelectorAll("button")].find(btn => btn.textContent?.includes("Retry"))!;
  await act(async () => retryBtn.click());
  assert.equal(retried, 1);
  assert.equal(host.querySelector('[role="alert"]'), null);
});
