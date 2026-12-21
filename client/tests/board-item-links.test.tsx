import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { BoardItem, BoardLink } from "../src/generated/contract";
import { createBrowserFixture } from "./browser-fixture";
import { FakeRpcError } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const sessionId = "session:demo";
const itemId = "ENG-102";
const ticket = "https://linear.app/team/issue/ENG-102";
const report = "https://reports.example.org/result";
const timestamp = "2026-12-15T00:00:00Z";

function link(url: string): BoardLink {
  return { url, label: url === ticket ? "Ticket" : "Report", kind: url === ticket ? "ticket" : "report",
    provider: new URL(url).host, externalId: url };
}

async function setup(t: TestContext, links: string[] = [], existingUrl?: string, otherLinks: string[] = []) {
  const scenario = sessionScenario();
  scenario.start();
  const { control } = scenario;
  let item: BoardItem = { sessionId, itemId, title: "Review changes", state: "inProgress", position: 0, version: 4,
    links: links.map(link), meta: {}, createdAt: timestamp, updatedAt: timestamp };
  const other = { ...item, itemId: "ENG-103", title: "Next item", position: 1, links: otherLinks.map(link) };
  const save = () => control.setBoard(sessionId, { items: [item, other], events: [] });
  save();
  function update(links: BoardLink[]) {
    item = { ...item, links, version: item.version + 1 };
    save();
    return item;
  }
  control.handle("board.linkItem", input => {
    const added = link(input.url);
    return update([...item.links, { ...added, label: input.label ?? added.label }]);
  });
  control.handle("board.unlinkItem", input => update(item.links.filter(link => link.url !== input.url)));
  const browser = createBrowserFixture({ existingUrl });
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: browser.bridge } });
  t.after(() => { Object.assign(window, { troupe: previous }); });
  const { view, client } = await openWorkspace(t, control, undefined, sessionId);
  await press(view, "Board");
  const open = (name: RegExp) => press(view.querySelector(".board-item-list, [aria-label='Work items']")!, name);
  await open(/Review changes/);
  const panel = () => view.querySelector(".browser-split")!;
  const input = () => {
    const field = panel().querySelector<HTMLInputElement>('.standby-card input[aria-label="Link URL"]');
    assert.ok(field, "Provide a link input in the work item card");
    return field;
  };
  const label = () => {
    const field = panel().querySelector<HTMLInputElement>('.standby-card input[aria-label="Link label"]');
    assert.ok(field, "Provide an optional label in the work item link form");
    return field;
  };
  const edit = (value: string, field = input()) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  const version = () => client.store.getState().boardDetails[sessionId].items.find(row => row.itemId === itemId)?.version;
  const publishNewer = (links: BoardLink[]) => act(async () => {
    update(links);
    await client.loadBoard(sessionId, { force: true });
  });
  const address = () => panel().querySelector<HTMLInputElement>(".browser-url-text")!.value;
  const requests = (method: "board.linkItem" | "board.unlinkItem" | "conversation.send") =>
    control.requests.filter(req => req.method === method).map(req => req.params.input);
  const reads = () => control.requests.filter(req => req.method === "board.read" && req.params.input.mode === "current").length;
  const click = (name: string) => press(panel(), name);
  return { control, browser, panel, view, input, edit, address, click, open, scenario, requests, reads, label, update, version, publishNewer };
}

test("an empty work item submits HTTPS once with Enter and opens the returned link before refresh completes", async t => {
  const { control, panel, edit, input, address, requests, reads, view } = await setup(t);
  const release = control.hold("board.linkItem");
  const refresh = control.hold("board.read");
  await edit("  " + ticket + "  ");
  await act(async () => {
    for (let i = 0; i < 2; i++) input().form!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.ok(button(panel(), "Add link").disabled);
  assert.deepEqual(requests("board.linkItem"), [{ sessionId, itemId, url: ticket, expectedVersion: 4 }]);
  assert.equal(address(), "");
  await act(async () => release());
  assert.equal(address(), ticket);
  assert.equal(view.querySelector(".board-link-pill")?.textContent, "Ticket");
  assert.equal(reads(), 2);
  await act(async () => refresh());
  assert.equal(view.querySelector(".board-link-pill")?.textContent, "Ticket");
});

test("invalid URLs and control plane rejections keep the input, tabs and board intact", async t => {
  const { control, panel, input, edit, click, requests, reads, address, view } = await setup(t);
  control.handle("board.linkItem", () => { throw new FakeRpcError("Project link rejected", -32602); });
  for (const value of ["", "http://example.org", "https://localhost/path", "https://", report]) {
    await edit(value);
    await click("Add link");
    assert.match(panel().querySelector(".standby-card [role=alert]")!.textContent!, value === report ? /rejected/i : /HTTPS/);
    assert.equal(input().value, value);
    assert.equal(address(), "");
    assert.equal(view.querySelector(".board-link-pill"), null);
  }
  assert.equal(requests("board.linkItem").length, 1);
  assert.equal(reads(), 1);
});

test("link current page uses the active ready HTTPS tab and excludes blank, failed, local and already linked pages", async t => {
  const { browser, panel, click, address, requests } = await setup(t, [], ticket);
  const absent = () => assert.doesNotMatch(panel().textContent!, /Link current page/);
  await act(async () => browser.publish({ status: "failed", reason: "Failed" }, "tab-1"));
  absent();
  for (const url of ["", "http://example.org", "https://127.0.0.1"]) {
    await act(async () => browser.publish({ status: "ready", url, reason: undefined }, "tab-1"));
    absent();
  }
  await act(async () => browser.publish({ url: ticket, title: "Review ticket" }, "tab-1"));
  assert.match(panel().querySelector(".standby-card")!.textContent!, /linear.app|Review ticket/);
  await click("Link current page");
  assert.deepEqual(requests("board.linkItem"), [{ sessionId, itemId, url: ticket, expectedVersion: 4 }]);
  assert.equal(address(), ticket);
  await click("Manage links");
  absent();
});

test("asking the Manager identifies the work item, prevents repeats and reports delivery failure inline", async t => {
  const { control, panel, click, requests, scenario } = await setup(t);
  const release = control.hold("conversation.send");
  await click("Ask Manager to link");
  assert.ok(button(panel(), "Ask Manager to link").disabled);
  await click("Ask Manager to link");
  assert.equal(requests("conversation.send").length, 1);
  assert.match(control.managerInput[0].text, /ENG-102/);
  assert.match(control.managerInput[0].text, /ticket/i);
  assert.match(control.managerInput[0].text, /PR|pull request/);
  await act(async () => release());
  assert.match(panel().textContent!, /sent/i);
  control.handle("conversation.send", () => { throw new FakeRpcError("Delivery failed", -32000); });
  await click("Ask Manager to link");
  assert.match(panel().querySelector(".standby-card [role=alert]")!.textContent!, /Manager/);
  await act(async () => { scenario.update({ conversationState: { kind: "stopped" } }); });
  assert.doesNotMatch(panel().textContent!, /Ask Manager to link/);
  assert.ok(button(panel(), "Add link"));
});

for (const phase of ["archived", "frozen"]) {
  test(phase + " work items hide all link controls even when the editor was open", async t => {
    const { scenario, panel, open, click } = await setup(t, [ticket], report);
    await click("Manage links");
    assert.ok(button(panel(), "Remove Ticket"));
    await act(async () => {
      if (phase === "archived") scenario.update({ phase: "archived" });
      else scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
    });
    const readOnly = () => {
      assert.ok(panel());
      assert.doesNotMatch(panel().textContent!, /Manage links|Add link|Link current page|Ask Manager|Remove/);
      assert.equal(panel().querySelector('input[aria-label="Link URL"]'), null);
    };
    readOnly();
    await open(/Next item/);
    readOnly();
  });
}

test("link management adds a second page and removing the displayed page falls back to the next link then an empty card", async t => {
  const { click, edit, address, requests, input, browser, view, panel } = await setup(t, [ticket]);
  await click("Manage links");
  assert.equal(panel().querySelector(".browser-viewport-host")?.getAttribute("data-native-hidden"), "true");
  await edit(report);
  await click("Add link");
  assert.equal(address(), report);
  assert.equal(view.querySelectorAll(".board-link-pill").length, 2);
  await act(async () => browser.publish({ url: report + "/redirected", sourceUrl: report }));
  await click("Manage links");
  await click("Remove Report");
  assert.equal(address(), ticket);
  assert.deepEqual(browser.snapshot().tabs.map(tab => tab.url), [ticket]);
  await click("Manage links");
  await click("Remove Ticket");
  assert.deepEqual(requests("board.unlinkItem"), [
    { sessionId, itemId, url: report, expectedVersion: 5 },
    { sessionId, itemId, url: ticket, expectedVersion: 6 },
  ]);
  assert.equal(address(), "");
  assert.equal(input().value, "");
  assert.deepEqual(browser.snapshot().tabs.map(tab => tab.url), [""]);
  assert.equal(view.querySelector(".board-link-pill"), null);
  await press(view, "Hide right sidebar");
  await press(view, "Show right sidebar");
  assert.equal(address(), "");
  assert.ok(input());
});

test("a failed removal leaves the displayed page and link intact", async t => {
  const { control, click, panel, address, view } = await setup(t, [ticket]);
  control.handle("board.unlinkItem", () => { throw new FakeRpcError("Version mismatch", -32602); });
  await click("Manage links");
  await click("Remove Ticket");
  assert.match(panel().querySelector(".standby-card [role=alert]")!.textContent!, /remove/i);
  assert.equal(address(), ticket);
  assert.equal(view.querySelector(".board-link-pill")?.textContent, "Ticket");
  assert.ok(button(panel(), "Remove Ticket"));
});

test("late link results cannot open a page or replace another work item's input", async t => {
  const { control, edit, click, open, input, address, panel, reads } = await setup(t);
  const release = control.hold("board.linkItem");
  await edit(ticket);
  await click("Add link");
  await open(/Next item/);
  assert.equal(input().value, "");
  assert.equal(button(panel(), "Add link").disabled, false);
  await edit(report);
  await act(async () => release());
  assert.equal(input().value, report);
  assert.equal(address(), "");
  assert.equal(reads(), 1);
  assert.equal(panel().querySelector("[role=alert]"), null);
});

test("an open background page is identified separately and removing a background link preserves the displayed tab", async t => {
  const { browser, click, address, requests, panel } = await setup(t, [ticket], report);
  await click("Manage links");
  assert.doesNotMatch(panel().textContent!, /Link current page/);
  await click("Link open page");
  assert.deepEqual(requests("board.linkItem"), [{ sessionId, itemId, url: report, expectedVersion: 4 }]);
  assert.equal(address(), report);
  await click("Manage links");
  await click("Remove Ticket");
  assert.equal(address(), report);
  assert.deepEqual(browser.snapshot().tabs.map(tab => tab.url), [report]);
});

test("closing and reopening the browser discards late Manager errors and link drafts", async t => {
  const { control, view, edit, input, click, panel } = await setup(t, [], report);
  control.handle("conversation.send", () => { throw new FakeRpcError("Delivery failed", -32000); });
  const release = control.hold("conversation.send");
  await edit(ticket);
  await click("Ask Manager to link");
  await press(view, "Hide right sidebar");
  await press(view, "Show right sidebar");
  await act(async () => release());
  assert.equal(input().value, "");
  assert.equal(panel().querySelector("[role=alert]"), null);
  assert.equal(button(panel(), "Ask Manager to link").disabled, false);
});

test("a close notification during unlink refresh opens only one blank tab", async t => {
  const { browser, click, input } = await setup(t, [ticket]);
  const { bridge } = browser;
  const { createTab, closeTab, getSnapshot } = bridge;
  let closing: (() => Promise<void>) | undefined;
  bridge.closeTab = async (...args) => { closing = () => closeTab(...args); };
  bridge.getSnapshot = async scope => {
    const notify = closing;
    closing = undefined;
    await notify?.();
    return getSnapshot(scope);
  };
  bridge.createTab = async scope => {
    await new Promise<void>(resolve => setImmediate(resolve));
    await createTab(scope);
  };
  await click("Manage links");
  await click("Remove Ticket");
  await act(async () => { await new Promise<void>(resolve => setImmediate(resolve)); });
  assert.equal(input().value, "");
  assert.deepEqual(browser.snapshot().tabs.map(tab => tab.url), [""]);
});

test("link editor trims optional labels, clears both drafts and omits whitespace-only labels", async t => {
  const { edit, label, input, click, requests, address } = await setup(t);
  assert.equal(label().placeholder, "Label (optional)");
  await edit(ticket);
  await edit("  Review ticket  ", label());
  await act(async () => { label().form!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })); });
  assert.equal(address(), ticket);
  assert.deepEqual(requests("board.linkItem"), [{ sessionId, itemId, url: ticket, label: "Review ticket", expectedVersion: 4 }]);
  await click("Manage links");
  assert.equal(input().value, "");
  assert.equal(label().value, "");
  await edit(report);
  await edit("  ", label());
  await click("Add link");
  assert.deepEqual(requests("board.linkItem")[1], { sessionId, itemId, url: report, expectedVersion: 5 });
});

test("link editor preserves both drafts on validation and repository rejection without refreshing", async t => {
  const { control, input, edit, label, click, reads, panel } = await setup(t);
  control.handle("board.linkItem", () => { throw new FakeRpcError("PR must belong to the current Project repository", -32602); });
  await edit("  My PR  ", label());
  for (const url of ["https:///bad", "https://github.com/other/project/pull/1"]) {
    await edit(url);
    await click("Add link");
    assert.ok(panel().querySelector(".standby-card [role=alert]"));
    assert.equal(input().value, url);
    assert.equal(label().value, "  My PR  ");
    assert.equal(reads(), 1);
  }
});

for (const shortcut of ["Link current page", "Link open page"]) {
  test("link editor ignores draft labels for " + shortcut, async t => {
    const background = shortcut === "Link open page";
    const { click, edit, label, requests } = await setup(t, background ? [ticket] : [], report);
    if (background) await click("Manage links");
    await edit("Draft label", label());
    await click(shortcut);
    assert.deepEqual(requests("board.linkItem"), [{ sessionId, itemId, url: report, expectedVersion: 4 }]);
  });
}

for (const phase of ["archived", "frozen"]) {
  test("link editor keeps the current tab when an unlinked work item becomes " + phase, async t => {
    const { scenario, panel, browser, address, click } = await setup(t, [], report);
    await click("Back to page");
    const before = browser.snapshot();
    assert.equal(address(), report);
    await act(async () => {
      if (phase === "archived") scenario.update({ phase: "archived" });
      else scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
    });
    assert.ok(!browser.calls.some(([method]) => method === "createTab"), "Changing edit permissions must not create a blank tab");
    assert.deepEqual(browser.snapshot(), before);
    assert.equal(address(), report);
    assert.equal(panel().querySelector(".item-link-form, .browser-link-toggle"), null);
    assert.doesNotMatch(panel().textContent!, /Manage links|Add link|Link (current|open) page|Ask Manager|Remove/);
  });
}

test("link editor reuses the visible browser and both ready tabs across work items", async t => {
  const { browser, open, panel, address } = await setup(t, [ticket], report, [report]);
  const pane = panel();
  pane.querySelector(".browser-viewport-host")!.getBoundingClientRect = () => new window.DOMRect(0, 0, 360, 480);
  const tabs = [...pane.querySelectorAll('[role="tab"]')];
  assert.equal(tabs.length, 2);
  assert.equal(address(), ticket);
  const start = browser.calls.length;
  await open(/Next item/);
  assert.equal(address(), report);
  assert.ok(!browser.calls.slice(start).some(([method, , visible]) => method === "setVisible" && visible === false),
    "Keep the native browser visible when switching between ready tabs");
  assert.ok(panel() === pane, "Reuse the browser panel for the same Session");
  assert.ok(tabs.every(tab => panel().contains(tab)), "Keep the existing tabs mounted across work items");
});

test("link editor opens the latest link when a newer board arrives before the add response", async t => {
  const { control, click, edit, input, publishNewer, version, address, browser } = await setup(t);
  const release = control.hold("board.linkItem");
  await edit(ticket);
  await click("Add link");
  await publishNewer([{ ...link(ticket), label: "Updated ticket" }]);
  assert.equal(version(), 6);
  await act(async () => release());
  assert.equal(address(), ticket, "Open the added link even if a higher version arrived first");
  assert.equal(browser.snapshot().tabs[0].title, "Updated ticket");
  assert.equal(version(), 6);
  await click("Manage links");
  assert.equal(input().value, "");
});

test("link editor falls back to the latest links when a newer board arrives before the remove response", async t => {
  const { control, click, publishNewer, version, address, browser } = await setup(t, [ticket]);
  const release = control.hold("board.unlinkItem");
  await click("Manage links");
  await click("Remove Ticket");
  await publishNewer([link(report)]);
  assert.equal(version(), 6);
  await act(async () => release());
  assert.equal(address(), report, "Use the latest work item for navigation after unlinking");
  assert.deepEqual(browser.snapshot().tabs.map(tab => tab.url), [report]);
  assert.equal(version(), 6);
});

for (const method of ["board.linkItem", "board.unlinkItem"] as const) {
  test("link editor refreshes after a version conflict and retries " + method + " with the latest version", async t => {
    const removing = method === "board.unlinkItem";
    const initial = removing ? [ticket] : [];
    const { control, panel, update, edit, click, requests, reads, version, address } = await setup(t, initial);
    control.handle(method, input => {
      if (input.expectedVersion === 4) {
        update(initial.map(link));
        throw new FakeRpcError("WorkItem version mismatch. Current version is 5", -32602);
      }
      return update(removing ? [] : [link(ticket)]);
    });
    if (removing) await click("Manage links");
    else await edit(ticket);
    const action = removing ? "Remove Ticket" : "Add link";
    await click(action);
    assert.ok(panel().querySelector(".standby-card [role=alert]"));
    assert.equal(reads(), 2, "Refresh board.read after a conflict so retries use the new version");
    assert.equal(version(), 5);
    await click(action);
    assert.deepEqual(requests(method), [4, 5].map(expectedVersion => ({ sessionId, itemId, url: ticket, expectedVersion })));
    assert.equal(version(), 6);
    assert.equal(address(), removing ? "" : ticket);
  });
}

test("link editor identifies same-host pages by title or path and hides background suggestions for unusable tabs", async t => {
  const { panel, browser, click } = await setup(t, [report + "/first"], report);
  await click("Manage links");
  const preview = () => panel().querySelector(".item-link-row .dim-copy[title]");
  assert.equal(preview()?.textContent, "reports.example.org/result");
  assert.equal(preview()?.getAttribute("title"), report);
  await act(async () => browser.publish({ title: "Desktop results" }, "tab-1"));
  assert.equal(preview()?.textContent, "Desktop results");
  for (const patch of [{ status: "failed" }, { status: "ready", url: "" }, { url: "https://localhost/path" }] as const) {
    await act(async () => browser.publish(patch));
    assert.doesNotMatch(panel().textContent!, /Link (current|open) page/);
  }
});

test("link editor distinguishes Remove buttons for identical default labels by host and path", async t => {
  const { panel, click } = await setup(t, [report, report + "/other"]);
  await click("Manage links");
  const names = [...panel().querySelectorAll('.item-link-entry [aria-label^="Remove Report"]')].map(el => el.getAttribute("aria-label")!);
  assert.equal(names.length, 2);
  assert.notEqual(names[0], names[1], "Include the host and path in duplicate Remove names");
  assert.match(names[0], /reports\.example\.org\/result/);
  assert.match(names[1], /reports\.example\.org\/result\/other/);
});

for (const phase of ["archived", "frozen"]) {
  for (const selectAfter of [false, true]) {
    const when = selectAfter ? "selecting an unlinked item after" : "keeping an unlinked item open through";
    test(`read-only standby when ${when} the Session becoming ${phase}`, async t => {
      const { scenario, panel, view, open, click, address, browser } = await setup(t, selectAfter ? [ticket] : [], report);
      if (selectAfter) await click("Manage links");
      assert.ok(button(panel(), "Add link"));
      const before = browser.snapshot();
      const previousUrl = selectAfter ? ticket : report;
      const hidden = () => panel().querySelector(".browser-viewport-host")?.getAttribute("data-native-hidden");
      const checkPage = () => {
        assert.equal(hidden(), "false");
        assert.equal(panel().querySelector(".standby-card"), null);
        assert.equal(address(), previousUrl);
        assert.deepEqual(browser.snapshot(), before);
      };
      await act(async () => {
        if (phase === "archived") scenario.update({ phase: "archived" });
        else scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
      });
      if (selectAfter) {
        checkPage();
        await open(/Next item/);
      }
      const checkStandby = () => {
        const card = panel().querySelector(".standby-card");
        assert.ok(card, "Show the read-only card for the unlinked work item even with a ready tab open");
        assert.equal(hidden(), "true", "Hide the native browser behind the read-only card");
        assert.equal(card.querySelector("strong")?.textContent, selectAfter ? "Next item" : "Review changes");
        assert.equal(card.querySelector('[role="status"]')?.textContent, "No ticket, PR, or report URL is linked to this item yet.");
        assert.ok(!card.textContent?.includes(previousUrl), "Keep the unrelated tab URL out of the work item card");
        assert.equal(address(), "");
        assert.equal(card.querySelector("input, button"), null);
        assert.doesNotMatch(panel().textContent!, /Manage links|Add link|Link (current|open) page|Ask Manager|Remove/);
        assert.deepEqual(browser.snapshot(), before);
      };
      checkStandby();
      await press(view, "Hide right sidebar");
      await press(view, "Show right sidebar");
      checkStandby();
      if (selectAfter) await act(async () => panel().querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')!.click());
      else await click("Back to page");
      checkPage();
      assert.ok(!browser.calls.some(([method]) => method === "createTab"), "Reuse the ready tab without creating a blank one");
    });
  }
}
