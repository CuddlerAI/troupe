import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { useContextUsage, UsageLimitCard } from "../src/composer-context-usage";
import { blankDraft } from "../src/conversation-drafts";
import { ConversationInput } from "../src/conversation-input";
import type { ContextUsage } from "../src/generated/contract";
import { useEscapeHandler } from "../src/escape-stack";
import type { ModelOption } from "../src/model-spec";
import { FakeControl, FakeRpcError } from "./fake-control";

function mount(t: TestContext) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  return {
    host, render: (node: ReactNode) => act(async () => root.render(node)),
    indicator: () => host.querySelector<HTMLButtonElement>('[aria-label="Context usage"]')!,
    panel: () => host.querySelector<HTMLElement>('[role="dialog"][aria-label="Context usage details"]'),
    button: (name: string) => [...host.querySelectorAll("button")].find(button => button.textContent === name)!,
  };
}

const key = async (element: HTMLElement, key: string, init: KeyboardEventInit = {}) => {
  const event = new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  await act(async () => { element.dispatchEvent(event); });
  return event.defaultPrevented;
};
const click = (button: HTMLButtonElement) => act(async () => { button.click(); });

function Usage({ sample, outer, closeHigherLayer, blocked }: {
  sample: ContextUsage | null | undefined; outer?: () => void; closeHigherLayer?: () => boolean; blocked?: boolean;
}) {
  useEscapeHandler(!!outer, () => outer?.());
  return useContextUsage("demo", sample, { closeHigherLayer, blocked }).indicator;
}

const sample = { usedTokens: 68_400, contextWindow: 200_000, inputTokens: 42_000,
  cacheReadTokens: 25_100, outputTokens: 1300, updatedAt: "2026-06-02T09:00:00Z" };

test("The context ring reports known percentages and keeps warning thresholds, token units and missing totals distinct", async t => {
  const { render, indicator, panel } = mount(t);
  for (const [usedTokens, percent, tone] of [
    [0, 0, "normal"], [740, 74, "normal"], [746, 75, "warning"], [750, 75, "warning"],
    [890, 89, "warning"], [896, 90, "critical"], [900, 90, "critical"], [1000, 100, "critical"],
  ] as const) {
    await render(<Usage sample={{ ...sample, usedTokens, contextWindow: 1000 }} />);
    assert.equal(indicator().textContent, percent + "%");
    assert.equal(indicator().querySelector("[stroke-dasharray]")?.getAttribute("stroke-dasharray"), percent + " 100");
    assert.equal(indicator().dataset.tone, tone);
    assert.equal(indicator().querySelector("svg")?.getAttribute("width"), "16");
  }
  await render(<Usage sample={sample} />);
  await click(indicator());
  assert.match(panel()!.textContent!, /68\.4k \/ 200k · 34%/u);
  assert.deepEqual([...panel()!.querySelectorAll("dl > div")].map(row => row.textContent),
    ["Input42k", "Cache read25.1k", "Output1.3k"]);
  await render(<Usage sample={{ updatedAt: sample.updatedAt, usedTokens: 42000, percent: 83 }} />);
  assert.equal(indicator().textContent, "83%");
  assert.match(panel()!.textContent!, /42k tokens · 83%/u);
  assert.doesNotMatch(panel()!.textContent!, /\//u);
  await render(<Usage sample={{ updatedAt: sample.updatedAt, usedTokens: 42000 }} />);
  assert.equal(indicator().textContent, "42k used");
  assert.equal(indicator().querySelector("[stroke-dasharray]"), null);
  assert.equal(panel()!.querySelector("dt"), null);
  await render(<Usage sample={{ updatedAt: sample.updatedAt, usedTokens: 1_200_000 }} />);
  assert.equal(indicator().textContent, "1.2M used");
  await render(<Usage sample={{ ...sample, percent: 86 }} />);
  assert.equal(indicator().textContent, "86%");
  for (const absent of [null, undefined]) {
    await render(<Usage sample={absent} />);
    assert.equal(indicator(), null);
    assert.equal(panel(), null);
  }
});

test("Hover, first click, keyboard focus, Enter, Space and Escape control the details without consuming IME or outer Escape", async t => {
  const { render, indicator, panel } = mount(t);
  await render(<Usage sample={sample} />);
  await act(async () => { indicator().dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })); });
  assert.ok(panel());
  await act(async () => document.body.dispatchEvent(new window.MouseEvent("mousemove", { bubbles: true, clientX: 300, clientY: 300 })));
  assert.equal(panel(), null);
  await act(async () => { indicator().dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })); });
  await click(indicator());
  assert.ok(panel(), "A first click pins the details that hover already opened.");
  await click(indicator());
  assert.equal(panel(), null);
  await act(async () => { indicator().focus(); });
  assert.ok(panel());
  for (const gesture of ["Enter", " "]) {
    assert.ok(await key(indicator(), gesture));
    assert.equal(panel(), null);
    assert.ok(await key(indicator(), gesture));
    assert.ok(panel());
  }
  let escapes = 0;
  let bubbledRepeats = 0;
  const onWindowKey = (event: KeyboardEvent) => { if (event.key === "Escape" && event.repeat) bubbledRepeats++; };
  window.addEventListener("keydown", onWindowKey);
  t.after(() => window.removeEventListener("keydown", onWindowKey));
  await render(<Usage sample={sample} outer={() => { escapes++; }} />);
  assert.equal(await key(indicator(), "Escape", { isComposing: true }), false);
  assert.equal(await key(indicator(), "Escape", { keyCode: 229 }), false);
  assert.ok(await key(indicator(), "Escape", { repeat: true }));
  assert.equal(escapes, 0);
  assert.ok(panel());
  assert.ok(await key(indicator(), "Escape"));
  assert.equal(escapes, 1);
  assert.ok(panel());
  let canceledQueue = false;
  await render(<Usage sample={sample} closeHigherLayer={() => { canceledQueue = true; return true; }} />);
  assert.ok(await key(indicator(), "Escape", { repeat: true }));
  assert.equal(canceledQueue, false);
  assert.ok(panel());
  assert.ok(await key(indicator(), "Escape"));
  assert.ok(canceledQueue);
  assert.ok(panel());
  await render(<Usage sample={sample} />);
  assert.ok(await key(indicator(), "Escape", { repeat: true }));
  assert.ok(panel());
  assert.equal(bubbledRepeats, 0);
  assert.ok(await key(indicator(), "Escape"));
  assert.equal(panel(), null);
  assert.equal(document.activeElement, indicator());
  await render(<Usage sample={sample} outer={() => { escapes++; }} />);
  await click(indicator());
  assert.ok(await key(indicator(), "Escape", { repeat: true }));
  assert.equal(bubbledRepeats, 0);
  assert.equal(escapes, 1);
  assert.ok(panel());
  assert.ok(await key(indicator(), "Escape"));
  assert.equal(escapes, 2);
  assert.ok(panel());
});

test("Open details use the latest higher layer callback without rebinding document listeners on parent updates", async t => {
  const { render, indicator, panel } = mount(t);
  const add = t.mock.method(document, "addEventListener");
  const remove = t.mock.method(document, "removeEventListener");
  const calls: number[] = [];
  const update = (frame: number) => render(<Usage sample={{ ...sample, usedTokens: sample.usedTokens + frame }}
    closeHigherLayer={() => { calls.push(frame); return true; }} />);
  await update(0);
  await click(indicator());
  assert.ok(panel());
  const watched = new Set(["pointerdown", "mousemove", "focusin", "keydown"]);
  const counts = () => [add, remove].map(method => method.mock.calls.filter(call => watched.has(call.arguments[0])).length);
  const opened = counts();
  for (let frame = 1; frame <= 6; frame++) await update(frame);
  assert.deepEqual(counts(), opened);
  assert.ok(await key(indicator(), "Escape"));
  assert.deepEqual(calls, [6]);
  assert.ok(panel());
});

test("Opening an external layer closes details and blocks preview until that layer closes", async t => {
  const { render, indicator, panel } = mount(t);
  const hover = () => act(async () => { indicator().dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })); });
  await render(<Usage sample={sample} />);
  await click(indicator());
  assert.ok(panel());
  await render(<Usage sample={sample} blocked />);
  assert.equal(panel(), null);
  await hover();
  await act(async () => { indicator().focus(); });
  assert.equal(panel(), null);
  await render(<Usage sample={sample} />);
  assert.equal(panel(), null);
  await hover();
  assert.ok(panel());
});

test("Quota notices expose an English reason, readable window, local reset time and only available actions", async t => {
  const { host, render, button } = mount(t);
  const actions: string[] = [];
  const resetsAt = "2030-02-10T02:30:00Z";
  await render(<UsageLimitCard notice={{ message: "Weekly allowance exhausted.", window: "seven_day", resetsAt }}
    onSwitchModel={() => actions.push("model")} onOpenTerminal={() => actions.push("terminal")} />);
  const card = host.querySelector<HTMLElement>('[aria-label="Usage limit"]')!;
  assert.match(card.textContent!, /Weekly allowance exhausted\./u);
  assert.match(card.textContent!, /7-day window/u);
  const expected = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" }).format(new Date(resetsAt));
  assert.equal(card.querySelector("time")?.textContent, "Resets " + expected);
  assert.equal(card.querySelector("time")?.dateTime, new Date(resetsAt).toISOString());
  await click(button("Switch model"));
  await click(button("Open terminal"));
  assert.deepEqual(actions, ["model", "terminal"]);
  await render(<UsageLimitCard notice={{ message: "Ω" }} />);
  assert.match(card.textContent!, /The current model has reached its usage limit/u);
  assert.equal(card.querySelector("time"), null);
  assert.equal(card.querySelector("button"), null);
  for (const absent of [null, undefined]) {
    await render(<UsageLimitCard notice={absent} />);
    assert.equal(host.querySelector('[aria-label="Usage limit"]'), null);
  }
});

test("Compact dispatches once per click, preserves the draft, and keeps errors dismissible after the details close", async t => {
  const { host, render, indicator, panel, button } = mount(t);
  const control = new FakeControl();
  control.handle("conversation.send", () => null);
  const client = new ControlClient(control.open, "usage-test");
  await act(async () => client.start());
  t.after(() => client.stop());
  const draft = { ...blankDraft, text: "Keep my draft" };
  const show = (replying = false, id = "usage") => render(<ConversationInput sessionId={id} client={client}
    status={{ canSend: true }} replying={replying} unsent={draft} contextUsage={sample} />);
  const requests = () => control.requests.filter(request => request.method === "conversation.send").map(request => request.params.input);
  await show();
  await click(indicator());
  const release = control.hold("conversation.send");
  const compact = button("Compact context");
  await act(async () => { compact.click(); compact.click(); });
  assert.equal(panel(), null);
  await click(indicator());
  assert.equal(button("Compact context").disabled, true);
  await key(indicator(), "Escape");
  assert.deepEqual(requests(), [{ sessionId: "usage", mode: "auto", text: "/compact" }]);
  await act(async () => release());
  assert.equal(panel(), null);
  assert.equal(host.querySelector("textarea")!.value, draft.text);
  await show(true);
  control.handle("conversation.send", () => { throw new FakeRpcError("RPC detail", -32000); });
  await click(indicator());
  await click(button("Compact context"));
  assert.deepEqual(requests().at(-1), { sessionId: "usage", mode: "queue", text: "/compact" });
  assert.equal(panel(), null);
  assert.equal(host.querySelector('[role="alert"]')?.textContent, "Could not compact context. Try again.");
  await click(host.querySelector<HTMLButtonElement>('[aria-label="Dismiss error"]')!);
  assert.equal(host.querySelector('[role="alert"]'), null);
  const releaseFailure = control.hold("conversation.send");
  await click(indicator());
  await click(button("Compact context"));
  await show(false, "other");
  await act(async () => releaseFailure());
  assert.equal(host.querySelector('[role="alert"]'), null);
  assert.equal(panel(), null);
  await click(indicator());
  assert.equal(button("Compact context").disabled, false);
});

test("Quota actions open the Manager model chooser or terminal and disappear when the notice clears", async t => {
  const { render, button, host } = mount(t);
  const client = new ControlClient(new FakeControl().open, "quota-actions");
  const option = (id: string): ModelOption => ({ id, machineId: "machine", machineName: "Local",
    cli: "codex", flags: [], flagsText: "", fullModel: id, model: id, tier: null, connection: "online" });
  let opens = 0;
  const show = (message?: string) => render(<ConversationInput sessionId="usage" client={client} status={{ canSend: true }}
    quotaLimit={message ? { message } : null} managerModelId="default" modelOptions={[option("default"), option("alternative")]}
    onSwitchManagerModel={() => {}} onOpenManagerTerminal={() => { opens++; }} />);
  await show("Limit reached.");
  await click(button("Open terminal"));
  assert.equal(opens, 1);
  await click(button("Switch model"));
  assert.ok(document.querySelector('[role="listbox"][aria-label="Manager model"]'));
  assert.equal(document.activeElement?.getAttribute("aria-label"), "Search models");
  await show();
  assert.equal(host.querySelector('[aria-label="Usage limit"]'), null);
});
