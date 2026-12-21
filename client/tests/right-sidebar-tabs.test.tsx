import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { RightSidebarBar } from "../src/right-sidebar-bar";
import { RIGHT_SIDEBAR_TABS, rightSidebarShortcut } from "../src/right-sidebar-tabs";

test("Roles and Terminal are distinct shortcuts and only archived tasks offer Archive", () => {
  assert.deepEqual(RIGHT_SIDEBAR_TABS.map(tab => tab.id), ["roles", "terminal", "browser", "explorer", "archive"]);
  assert.equal(rightSidebarShortcut("r", "KeyR", false, true), "roles");
  assert.equal(rightSidebarShortcut("T", "KeyT", false, true), "terminal");
  assert.equal(rightSidebarShortcut("R", "KeyR", true, true), undefined);
  for (const hasArchive of [false, true]) {
    const markup = renderToStaticMarkup(<RightSidebarBar activeTab="terminal" hasArchive={hasArchive}
      mac onSelect={() => {}} onToggle={() => {}} />);
    assert.equal(markup.includes("right-sidebar-tab-archive"), hasArchive);
    assert.equal(markup.match(/<circle [^>]*fill="currentColor"/g)?.length, 2);
    assert.match(markup, /Roles \(⌘⇧R\)/);
  }
});
