import assert from "node:assert/strict";
import { join } from "node:path";
import { deflateSync } from "node:zlib";
import type { Locator, Page } from "playwright-core";
import type { ExplorerEntry, ExplorerRoot } from "../../src/generated/contract";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkUiBaseline, eachWindow, measureContrast, usesColorToken } from "./browser";

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    crc ^= bytes[i];
    for (let bit = 0; bit < 8; bit++) {
      crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Uint8Array): Buffer {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, 4, "ascii");
  const body = Buffer.from(data);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), body])), 0);
  return Buffer.concat([head, body, crc]);
}

function buildSamplePng(width: number, height: number): Buffer {
  const stride = width * 4 + 1;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const row = y * stride;
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      const px = row + 1 + x * 4;
      const border = x < 2 || y < 2 || x >= width - 2 || y >= height - 2;
      const accent = y >= 18 && y < 34 && x >= 18 && x < width - 18;
      const card = y >= 48 && y < height - 18 && x >= 18 && x < width - 18;
      const highlight = card && y >= 72 && y < 96;
      const [r, g, b] = border ? [96, 165, 250]
        : accent ? [38, 38, 38]
        : highlight ? [30, 58, 95]
        : card ? [23, 23, 23]
        : [14, 14, 14];
      raw[px] = r;
      raw[px + 1] = g;
      raw[px + 2] = b;
      raw[px + 3] = 255;
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", deflateSync(raw)),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

const samplePng = buildSamplePng(320, 180);
const samplePngBase64 = samplePng.toString("base64");

const sessionRoot: ExplorerRoot = {
  id: "session", kind: "session", label: "Session", path: "/runs/0123456789abcdef/session",
  machineId: "machine:primary", branch: null, available: true,
};
const project: ExplorerRoot = {
  id: "project", kind: "project", label: "troupe", path: "/projects/troupe",
  machineId: "machine:primary", branch: "release/next", available: true,
};
const agent: ExplorerRoot = {
  id: "agent:rd", kind: "agent", label: "rd", path: "/worktrees/troupe/rd",
  machineId: "machine:primary", branch: "troupe/rd/explorer-sidebar", available: true,
};
const previewPath = "src/control/machine-connection-status-and-recovery.ts";
const hitLine = 62;
const hitText = "export const connectionStatus = resolveConnectionStatus(machine);";
const lines = Array.from({ length: 2400 }, (_, i) => `step(${i + 1});`);
lines[hitLine - 1] = hitText;
lines[hitLine] = "x".repeat(300);
lines[69] = "export function parseFileLink(rawUrl: unknown) {";
lines[70] = "  if (typeof rawUrl !== \"string\") return null;";
lines[71] = "  return buildResult(rawUrl);";
lines[72] = "}";
const content = lines.join("\n");

const deliveryMarkdown = [
  "# Phase 1 Delivery Report",
  "",
  "All deliverables are ready. Review [PR #371](https://example.com/pull/371) and check the snapshot:",
  "",
  "- [oss-snapshot-preview](oss-snapshot-preview/)",
  "- [README.md](oss-snapshot-preview/README.md)",
  "- [markdown.tsx](client/src/markdown.tsx#L70-L73)",
  "",
  "| Artifact | Notes |",
  "| --- | --- |",
  "| [README.md](oss-snapshot-preview/README.md) | Quickstart guide |",
  "| [visual-qa-1280x800.png](visual-qa-1280x800.png) | Verified screenshot |",
  "| Preview | \u5728\u7ebf\u9884\u89c8\uff1ahttps://preview.example.com/h/0123456789abcdef0123456789abcdef/explorer-preview-wrap-check and <https://example.com/docs> |",
].join("\n");

const snapshotReadme = "# Snapshot README\n\nVerified clean export for Phase 1.";
const archivedNote = "# Archived Delivery Summary\n\nRead-only snapshot preserved from archive storage.";
const archivedNoteBytes = Buffer.from(archivedNote, "utf8");

function entry(path: string, kind: ExplorerEntry["kind"] = "file"): ExplorerEntry {
  return { path, name: path.split("/").at(-1)!, kind, hidden: path.startsWith(".") };
}

function stage() {
  const scenario = sessionScenario();
  scenario.start();
  const { control } = scenario;
  control.emit({
    kind: "domainChanged",
    change: {
      operation: "upsert",
      entity: {
        resource: "machine",
        value: {
          id: "machine:primary",
          config: { name: "workstation-gpu-01-builder", canSleep: false, profileId: null },
          address: { kind: "ssh", host: "127.0.0.1" },
          hcMachineId: "primary",
          hcVersionStatus: "supported",
          setup: { kind: "ready" },
          connection: "online",
          cliHealth: [],
          toolHealth: [],
        },
      },
    },
  });
  const rd1 = { ...pane("pane:rd-1", "rd-1", "primary/rd1"), role: { roleId: "role:rd", agent: "rd-1" } };
  scenario.arrange([rd1], { kind: "leaf", paneId: rd1.id });
  control.transcribe("session:demo", {
    kind: "manager",
    text: [
      "Phase 1 delivery is ready after verifying the inline link rendering across narrow and standard splits. Ask rd-1 and @rd-1 to review [Phase 1 Delivery and Visual Verification Complete Walkthrough Report](delivery-phase1.md) alongside `explorer.resolvePath`, [`client/src/markdown.tsx`](client/src/markdown.tsx#L70-L73), and [PR #371](https://example.com/pull/371) plus [`ui-style-guide`](https://example.com/guide).",
      "",
      "- Report: [delivery-phase1.md](delivery-phase1.md)",
      "- Folder: [oss-snapshot-preview](oss-snapshot-preview/)",
      "- Code: [markdown.tsx](client/src/markdown.tsx#L70-L73)",
      "- Screenshot: [visual-qa-1280x800.png](visual-qa-1280x800.png)",
      "- Archived: [archived-summary.md](archived-summary.md)",
      "- Offline: [remote-log.txt](remote-log.txt)",
      "- Blocked: [/etc/hosts](/etc/hosts)",
    ].join("\n"),
    options: [],
  });
  control.transcribe("session:demo", {
    kind: "roleReport",
    paneId: rd1.id,
    text: "Verified [`style.css`](client/src/markdown.tsx#L70-L73) and [CI run](https://example.com/runs/371) with @rd-1.",
    fileIds: [],
  });
  control.transcribe("session:demo", {
    kind: "prompt",
    promptKind: "question",
    text: "Confirm [**README.md**](oss-snapshot-preview/README.md), [**guide**](https://example.com/guide), and **@rd-1**.",
    action: { kind: "sendText" },
    options: [],
  });
  control.transcribe("session:demo", {
    kind: "manager",
    text: [
      "Autolink visual verification:",
      "",
      "\u5728\u7ebf\u9884\u89c8\uff1ahttps://preview.example.com/h/0123456789abcdef0123456789abcdef/report-preview-long-autolink-wrapping-check-0123456789abcdef\u3002",
      "Angle & parens: <https://example.com/release/notes?tab=summary>, <mailto:rd@example.com>, (\u89c1 https://en.wikipedia.org/wiki/Rust_(programming_language)).",
      "Emphasis & mention isolation: **https://example.com/a__b__c** and https://example.com/rd-1/pr and https://example.com/~~draft~~.",
      "",
      "| Kind | Autolink |",
      "| :--- | --- |",
      "| Bare | \u5728\u7ebf\u9884\u89c8\uff1ahttps://preview.example.com/h/0123456789abcdef0123456789abcdef/table-cell-wrap-check-0123456789 |",
      "| Angle | <https://example.com/table/preview/details?mode=full> |",
    ].join("\n"),
    options: [],
  });
  control.handle("explorer.roots", () => ({ defaultRootId: project.id, roots: [sessionRoot, project, agent] }));
  control.handle("explorer.list", ({ rootId, path }) => {
    let entries: ExplorerEntry[];
    if (rootId === sessionRoot.id) {
      entries = path === "oss-snapshot-preview"
        ? [entry("oss-snapshot-preview/README.md"), entry("oss-snapshot-preview/LICENSE")]
        : [entry("oss-snapshot-preview", "directory"), entry("delivery-phase1.md"), entry("visual-qa-1280x800.png")];
    } else if (rootId === agent.id) {
      entries = [entry("handoff.md")];
    } else if (path === "src") {
      entries = [entry("src/control", "directory")];
    } else if (path === "src/control") {
      entries = [entry(previewPath)];
    } else {
      entries = [
        entry("client", "directory"), entry("docs", "directory"), entry("src", "directory"),
        entry(".gitignore"), entry("Cargo.toml"), entry("GLOSSARY.md"), entry("README.md"),
      ];
    }
    return { rootId: rootId ?? project.id, path: path ?? "", entries, truncated: false };
  });
  control.handle("explorer.search", ({ mode, query, rootId }) => ({
    rootId: rootId ?? project.id, mode, query, truncated: false,
    files: mode === "names" ? [{ path: previewPath, kind: "file" }] : [],
    matches: mode === "contents" ? [{ path: previewPath, line: hitLine, column: 14, text: hitText }] : [],
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => {
    if (path === "delivery-phase1.md") {
      return {
        rootId: rootId ?? sessionRoot.id, path, content: deliveryMarkdown,
        sizeBytes: Buffer.byteLength(deliveryMarkdown), binary: false, truncated: false,
      };
    }
    if (path === "oss-snapshot-preview/README.md") {
      return {
        rootId: rootId ?? sessionRoot.id, path, content: snapshotReadme,
        sizeBytes: Buffer.byteLength(snapshotReadme), binary: false, truncated: false,
      };
    }
    if (path === "visual-qa-1280x800.png") {
      return {
        rootId: rootId ?? sessionRoot.id, path, content: "",
        sizeBytes: samplePng.length, binary: true, truncated: false,
        imageMime: "image/png", imageBase64: samplePngBase64,
      };
    }
    return {
      rootId: rootId ?? project.id, path, content, sizeBytes: Buffer.byteLength(content), binary: false, truncated: false,
    };
  });
  control.handle("explorer.resolvePath", ({ target }) => {
    if (target === "delivery-phase1.md") {
      return { status: "file", rootId: sessionRoot.id, path: "delivery-phase1.md", displayPath: `${sessionRoot.path}/delivery-phase1.md` };
    }
    if (target === "oss-snapshot-preview/" || target === "oss-snapshot-preview") {
      return { status: "directory", rootId: sessionRoot.id, path: "oss-snapshot-preview", displayPath: `${sessionRoot.path}/oss-snapshot-preview` };
    }
    if (target === "oss-snapshot-preview/README.md") {
      return { status: "file", rootId: sessionRoot.id, path: "oss-snapshot-preview/README.md", displayPath: `${sessionRoot.path}/oss-snapshot-preview/README.md` };
    }
    if (target === "client/src/markdown.tsx") {
      return { status: "file", rootId: project.id, path: previewPath, displayPath: `${project.path}/${previewPath}` };
    }
    if (target === "visual-qa-1280x800.png") {
      return { status: "file", rootId: sessionRoot.id, path: "visual-qa-1280x800.png", displayPath: `${sessionRoot.path}/visual-qa-1280x800.png` };
    }
    if (target === "archived-summary.md") {
      return { status: "archiveFile", fileId: "archive-summary", path: "/runs/0123456789abcdef/archived-summary.md", sizeBytes: archivedNoteBytes.length };
    }
    if (target === "remote-log.txt") {
      return {
        status: "offline",
        rootId: "session:remote:0",
        path: "remote-log.txt",
        displayPath: "/remote/runs/demo/remote-log.txt",
        machineId: "machine:primary",
      };
    }
    return { status: "outsideRoots", path: target };
  });
  control.handle("archive.readFile", ({ offset }) => ({
    base64: archivedNoteBytes.subarray(offset).toString("base64"),
    nextOffset: null,
  }));
  return control;
}

async function checkGeometry(page: Page, panel: Locator, controls: Locator[]) {
  const viewport = page.viewportSize()!;
  const bounds = await panel.boundingBox();
  const bar = page.locator(".right-sidebar-bar");
  const header = await bar.boundingBox();
  assert.ok(bounds && header && header.y === 0 && header.y + header.height <= bounds.y + 1,
    "Place the sidebar tabs above the Explorer panel.");
  assert.ok(bounds.width > 0 && bounds.height > 0 && bounds.x >= 0
    && Math.abs(bounds.x + bounds.width - viewport.width) <= 1 && bounds.y + bounds.height <= viewport.height + 1,
    "Keep the Explorer panel within the window.");
  const tabBounds = await bar.getByRole("tablist").boundingBox();
  const toggle = await bar.getByRole("button", { name: "Hide right sidebar" }).boundingBox();
  assert.ok(tabBounds && toggle && tabBounds.x + tabBounds.width <= toggle.x + 1
    && toggle.x + toggle.width <= viewport.width + 1, "Keep sidebar tabs clear of the window controls.");
  const boxes = await Promise.all(controls.map(async control => {
    const rect = await control.boundingBox();
    assert.ok(rect && rect.width > 0 && rect.height > 0
      && rect.x >= bounds.x - 1 && rect.x + rect.width <= bounds.x + bounds.width + 1
      && rect.y >= bounds.y - 1 && rect.y + rect.height <= bounds.y + bounds.height + 1,
      `Keep ${await control.getAttribute("aria-label") || await control.textContent()} fully visible in Explorer.`);
    return rect;
  }));
  boxes.forEach((a, i) => {
    for (const b of boxes.slice(i + 1)) {
      assert.ok(a.x + a.width <= b.x + 1 || b.x + b.width <= a.x + 1
        || a.y + a.height <= b.y + 1 || b.y + b.height <= a.y + 1, "Keep Explorer controls and rows from overlapping.");
    }
  });
  assert.ok(await panel.evaluate(el => [el, ...el.querySelectorAll(".explorer-results, .explorer-source, .explorer-markdown")]
    .every(area => area.scrollWidth <= area.clientWidth + 1) && document.documentElement.scrollWidth <= innerWidth + 1),
    "Contain long branch names, paths, matches, Markdown and file contents in the sidebar.");
}

async function waitForColorToken(el: Locator, prop: "color" | "backgroundColor", token: string, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await usesColorToken(el, prop, token)) return;
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.ok(await usesColorToken(el, prop, token), `Expected ${prop} to resolve to ${token}.`);
}

async function checkInlineLinks(page: Page, chat: Locator, size: string, screenshot: (view: string) => Promise<Buffer>) {
  assert.equal(await chat.locator('a[href^="file:"]').count(), 0);
  const wrappingLink = chat.locator('.markdown-file-link[role="button"]', {
    hasText: "Phase 1 Delivery and Visual Verification Complete Walkthrough Report",
  });
  await wrappingLink.waitFor();
  assert.ok(await usesColorToken(wrappingLink, "color", "--blue"),
    "Render inline file links with --blue.");
  const linkMetrics = await wrappingLink.evaluate(el => {
    const style = getComputedStyle(el);
    const parentStyle = getComputedStyle(el.closest("p")!);
    const lead = el.querySelector<HTMLElement>(".markdown-file-link-lead")!;
    return {
      tag: el.tagName,
      display: style.display,
      borderTopWidth: style.borderTopWidth,
      backgroundColor: style.backgroundColor,
      fontSize: style.fontSize,
      parentFontSize: parentStyle.fontSize,
      rectCount: el.getClientRects().length,
      leadWhiteSpace: getComputedStyle(lead).whiteSpace,
    };
  });
  assert.equal(linkMetrics.tag, "SPAN");
  assert.equal(linkMetrics.display, "inline");
  assert.equal(linkMetrics.borderTopWidth, "0px");
  assert.equal(linkMetrics.backgroundColor, "rgba(0, 0, 0, 0)");
  assert.equal(linkMetrics.fontSize, linkMetrics.parentFontSize);
  assert.equal(linkMetrics.leadWhiteSpace, "nowrap");
  assert.ok(linkMetrics.rectCount > 1, `Long inline file link must wrap across lines at ${size} (got ${linkMetrics.rectCount} rect).`);

  const allLinksKeepIconBound = await chat.evaluate(container => {
    const links = [...container.querySelectorAll<HTMLElement>('.markdown-file-link[role="button"]')];
    return links.length > 0 && links.every(el => {
      const lead = el.querySelector<HTMLElement>(".markdown-file-link-lead");
      const icon = lead?.querySelector<SVGElement>("svg.markdown-file-link-icon");
      const textHost = lead?.querySelector<HTMLElement>(".markdown-file-link-text");
      if (!lead || !icon || !textHost) return false;
      const walker = document.createTreeWalker(textHost, NodeFilter.SHOW_TEXT);
      const firstText = walker.nextNode();
      if (!firstText || !firstText.textContent?.length) return false;
      const range = document.createRange();
      range.setStart(firstText, 0);
      range.setEnd(firstText, 1);
      const iconRect = icon.getBoundingClientRect();
      const charRect = range.getBoundingClientRect();
      return Math.abs((iconRect.top + iconRect.bottom) / 2 - (charRect.top + charRect.bottom) / 2)
        <= Math.max(iconRect.height, charRect.height) / 2
        && iconRect.right <= charRect.left + 8;
    });
  });
  assert.ok(allLinksKeepIconBound, `Every file link icon must stay on the same line as its leading label characters at ${size}.`);

  const codeFileLink = chat.locator('.markdown-file-link[role="button"]', { hasText: "client/src/markdown.tsx" });
  const codeFileStyle = await codeFileLink.locator("code").first().evaluate(el => {
    const style = getComputedStyle(el);
    return { bg: style.backgroundColor, padL: style.paddingLeft, padT: style.paddingTop };
  });
  assert.deepEqual(codeFileStyle, { bg: "rgba(0, 0, 0, 0)", padL: "0px", padT: "0px" });

  const webLink = chat.locator(".markdown-content a", { hasText: "PR #371" });
  assert.ok(await usesColorToken(webLink, "color", "--blue"));
  assert.equal(await webLink.evaluate(el => getComputedStyle(el).textDecorationLine), "none");
  const codeWebStyle = await chat.locator(".markdown-content a code", { hasText: "ui-style-guide" }).evaluate(el => {
    const style = getComputedStyle(el);
    return { bg: style.backgroundColor, padL: style.paddingLeft, padT: style.paddingTop };
  });
  assert.deepEqual(codeWebStyle, { bg: "rgba(0, 0, 0, 0)", padL: "0px", padT: "0px" });

  const plainCode = chat.locator(".markdown-content p > code", { hasText: "explorer.resolvePath" });
  assert.ok(await usesColorToken(plainCode, "backgroundColor", "--secondary"),
    "Keep non-clickable inline code background unchanged.");

  const mentions = chat.locator('.msg-manager-text .inline-mention[role="button"]');
  assert.equal(await mentions.count(), 2);
  const bareMention = mentions.nth(0);
  const atMention = mentions.nth(1);
  assert.ok(await usesColorToken(bareMention, "color", "--blue"));
  assert.ok(await usesColorToken(atMention, "color", "--blue"));
  assert.deepEqual(await bareMention.evaluate(el => ({
    text: el.textContent,
    hasAt: el.dataset.hasAt ?? null,
    before: getComputedStyle(el, "::before").content,
    border: getComputedStyle(el).borderTopWidth,
    bg: getComputedStyle(el).backgroundColor,
    display: getComputedStyle(el).display,
  })), {
    text: "rd-1",
    hasAt: null,
    before: '"@"',
    border: "0px",
    bg: "rgba(0, 0, 0, 0)",
    display: "inline",
  });
  const atMentionState = await atMention.evaluate(el => ({
    text: el.textContent,
    prefix: el.querySelector(".inline-mention-prefix")?.textContent ?? null,
    prevText: el.previousSibling?.textContent ?? null,
    hasAt: el.dataset.hasAt ?? null,
    before: getComputedStyle(el, "::before").content,
    paragraphHasDoubleAt: el.closest("p")?.textContent?.includes("@@") ?? false,
  }));
  assert.deepEqual(atMentionState, {
    text: "@rd-1",
    prefix: "@",
    prevText: " and ",
    hasAt: "true",
    before: "none",
    paragraphHasDoubleAt: false,
  }, "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");

  const reportHeaderMention = chat.locator('.conversation-card > .inline-mention[role="button"]');
  assert.ok(await usesColorToken(reportHeaderMention, "color", "--blue"));
  assert.equal(await reportHeaderMention.evaluate(el => getComputedStyle(el, "::before").content), '"@"');
  const reportBodyAtMention = chat.locator('.conversation-card .markdown-content .inline-mention[role="button"]');
  assert.equal(await reportBodyAtMention.locator(".inline-mention-prefix").textContent(), "@",
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");

  const bareBeforeContrast = await measureContrast(bareMention, "::before");
  const headerBeforeContrast = await measureContrast(reportHeaderMention, "::before");
  const atPrefixContrast = await measureContrast(atMention.locator(".inline-mention-prefix"));
  const reportPrefixContrast = await measureContrast(reportBodyAtMention.locator(".inline-mention-prefix"));
  const chatLinesContrast = await measureContrast(codeFileLink.locator(".markdown-file-link-lines"));
  const reportLinesContrast = await measureContrast(chat.locator(".conversation-card .markdown-file-link-lines"));
  assert.equal(atPrefixContrast.color, bareBeforeContrast.color,
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");

  for (const [label, sample] of [
    ["Inline mention ::before (prose)", bareBeforeContrast],
    ["Inline mention ::before (card)", headerBeforeContrast],
    ["Inline mention .inline-mention-prefix (prose)", atPrefixContrast],
    ["Inline mention .inline-mention-prefix (card)", reportPrefixContrast],
    ["File link .markdown-file-link-lines (prose)", chatLinesContrast],
    ["File link .markdown-file-link-lines (card)", reportLinesContrast],
  ] as const) {
    assert.equal(sample.opacity, 1,
      `${label} must keep opacity: 1 and use color-mix() instead of opacity < 1 so checkUiBaseline validates contrast.`);
    assert.ok(sample.ratio >= 4.5,
      `${label} contrast ${sample.ratio.toFixed(2)}:1 (${sample.color} on ${sample.bg}) is below 4.5:1; raise color-mix percentage or adjust foreground token.`);
  }

  const promptCard = chat.locator(".conversation-prompt");
  assert.ok(await usesColorToken(promptCard.locator('.markdown-file-link[role="button"] strong').first(), "color", "--blue"),
    "Bold file links inside .conversation-prompt must stay --blue instead of inheriting prompt strong color.");
  assert.ok(await usesColorToken(promptCard.locator(".markdown-content a strong"), "color", "--blue"),
    "Bold external links inside .conversation-prompt must stay --blue instead of inheriting prompt strong color.");
  assert.ok(await usesColorToken(promptCard.locator('.inline-mention[role="button"]'), "color", "--blue"),
    "Bold @mentions inside .conversation-prompt must stay --blue.");
  const promptPrefixContrast = await measureContrast(promptCard.locator(".inline-mention-prefix"));
  assert.equal(promptPrefixContrast.opacity, 1);
  assert.ok(promptPrefixContrast.ratio >= 4.5,
    `Inline mention .inline-mention-prefix (prompt) contrast ${promptPrefixContrast.ratio.toFixed(2)}:1 is below 4.5:1; raise color-mix percentage or adjust foreground token.`);

  const widthBeforeHover = await codeFileLink.evaluate(el => el.getBoundingClientRect().width);
  await codeFileLink.locator(".markdown-file-link-lead").hover();
  await waitForColorToken(codeFileLink, "color", "--blue-foreground");
  const hoverMetrics = await codeFileLink.evaluate(el => ({
    width: el.getBoundingClientRect().width,
    textDeco: getComputedStyle(el.querySelector(".markdown-file-link-text")!).textDecorationLine,
    linesDeco: getComputedStyle(el.querySelector(".markdown-file-link-lines")!).textDecorationLine,
    iconDeco: getComputedStyle(el.querySelector("svg.markdown-file-link-icon")!).textDecorationLine,
  }));
  assert.ok(Math.abs(hoverMetrics.width - widthBeforeHover) <= 0.5, "Hovering a file link must not shift layout width.");
  assert.equal(hoverMetrics.textDeco, "underline");
  assert.equal(hoverMetrics.linesDeco, "underline");
  assert.equal(hoverMetrics.iconDeco, "none");
  await checkUiBaseline(page, `${size} inline-links-hover`);
  await page.mouse.move(0, 0);
  await checkUiBaseline(page, `${size} inline-links`);
  await screenshot("inline-links");

  await atMention.locator(".inline-mention-prefix").click();
  await page.getByRole("region", { name: "Pane rd-1", exact: true }).waitFor();
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();

  await bareMention.focus();
  await page.keyboard.press("Enter");
  await page.getByRole("region", { name: "Pane rd-1", exact: true }).waitFor();
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
}

async function checkMarkdownAutolinks(page: Page, chat: Locator, size: string, screenshot: (view: string) => Promise<Buffer>) {
  const autolinkMessage = chat.locator(".msg-manager-text .markdown-content", { hasText: "Autolink visual verification:" });
  await autolinkMessage.waitFor();
  await chat.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await page.locator("button", { hasText: "Jump to latest" }).waitFor({ state: "hidden" });

  const inspectAutolinks = () => autolinkMessage.evaluate(el => {
    const anchors = [...el.querySelectorAll<HTMLAnchorElement>("a")];
    const scroll = el.closest<HTMLElement>(".conversation-scroll")!;
    const tableScroll = el.querySelector<HTMLElement>(".markdown-table-scroll")!;
    const longBare = anchors[0];
    const tableBare = el.querySelector<HTMLAnchorElement>("tbody tr:first-child td a");
    const boldLink = el.querySelector<HTMLAnchorElement>("strong > a");
    return {
      count: anchors.length,
      hrefs: anchors.map(a => a.href),
      texts: anchors.map(a => a.textContent),
      nestedLinks: el.querySelectorAll("a a").length,
      linkMentions: el.querySelectorAll("a .inline-mention").length,
      allBlankRel: anchors.every(a => a.target === "_blank" && a.relList.contains("noopener") && a.relList.contains("noreferrer")),
      boldHref: boldLink?.href ?? null,
      longBareRects: longBare ? longBare.getClientRects().length : 0,
      tableBareOverflowWrap: tableBare ? getComputedStyle(tableBare).overflowWrap : "",
      tableScrollOverflow: tableScroll.scrollWidth > tableScroll.clientWidth + 1,
      chatOverflow: scroll.scrollWidth > scroll.clientWidth + 1,
      pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
    };
  });
  const metrics = await inspectAutolinks();

  assert.equal(metrics.count, 9);
  assert.deepEqual(metrics.texts, [
    "https://preview.example.com/h/0123456789abcdef0123456789abcdef/report-preview-long-autolink-wrapping-check-0123456789abcdef",
    "https://example.com/release/notes?tab=summary",
    "mailto:rd@example.com",
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "https://example.com/a__b__c",
    "https://example.com/rd-1/pr",
    "https://example.com/~~draft~~",
    "https://preview.example.com/h/0123456789abcdef0123456789abcdef/table-cell-wrap-check-0123456789",
    "https://example.com/table/preview/details?mode=full",
  ]);
  assert.equal(metrics.nestedLinks, 0);
  assert.equal(metrics.linkMentions, 0);
  assert.equal(metrics.allBlankRel, true);
  assert.equal(metrics.boldHref, "https://example.com/a__b__c");
  assert.equal(metrics.tableBareOverflowWrap, "anywhere");
  assert.equal(metrics.tableScrollOverflow, false, `Long bare URL in 2-column table must wrap without horizontal scroll at ${size}.`);
  assert.equal(metrics.chatOverflow, false, `Autolinks must not cause conversation horizontal overflow at ${size}.`);
  assert.equal(metrics.pageOverflow, false, `Autolinks must not cause page horizontal overflow at ${size}.`);
  if (size === "800x600") {
    assert.ok(metrics.longBareRects > 1, `Long bare URL must wrap across lines at 800x600 (got ${metrics.longBareRects} rect).`);
    const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
    await resize.press("Home");
    assert.equal(await page.locator("aside.sidebar").evaluate(el => el.getBoundingClientRect().width), 200);
    const narrowSidebar = await inspectAutolinks();
    assert.equal(narrowSidebar.tableScrollOverflow, false, "Keep table bare URL wrapped without horizontal scroll at 800x600 with 200px sidebar.");
    assert.equal(narrowSidebar.chatOverflow, false, "Keep chat free of horizontal overflow at 800x600 with 200px sidebar.");
    assert.equal(narrowSidebar.pageOverflow, false, "Keep page free of horizontal overflow at 800x600 with 200px sidebar.");
    await resize.press("Enter");
  }

  const firstLink = autolinkMessage.locator("a").first();
  assert.ok(await usesColorToken(firstLink, "color", "--blue"), "Render Markdown autolinks with --blue.");
  const widthBeforeHover = await firstLink.evaluate(el => el.getBoundingClientRect().width);
  await firstLink.hover();
  await waitForColorToken(firstLink, "color", "--blue-foreground");
  assert.equal(await firstLink.evaluate(el => getComputedStyle(el).textDecorationLine), "underline");
  assert.ok(Math.abs((await firstLink.evaluate(el => el.getBoundingClientRect().width)) - widthBeforeHover) <= 0.5,
    "Hovering a Markdown autolink must not shift layout width.");
  await checkUiBaseline(page, `${size} markdown-autolinks-hover`);
  await page.mouse.move(0, 0);
  await checkUiBaseline(page, `${size} markdown-autolinks`);
  await screenshot("markdown-autolinks");
  await chat.evaluate(el => { el.scrollTop = 0; });
}

async function check(page: Page, size: string, out: string) {
  const screenshot = (view: string) => page.screenshot({ path: join(out, `explorer-${view}-${size}.png`) });
  const chat = page.locator(".conversation-scroll");
  await checkInlineLinks(page, chat, size, screenshot);
  await checkMarkdownAutolinks(page, chat, size, screenshot);

  const reportChip = chat.locator('.markdown-file-link[role="button"]', { hasText: "delivery-phase1.md" });
  await reportChip.waitFor();
  assert.equal(await chat.locator('a[href^="file:"]').count(), 0);

  await reportChip.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("region", { name: "Explorer panel" });
  const button = (name: string) => panel.getByRole("button", { name, exact: true });
  const root = panel.getByRole("combobox", { name: "Root directory" });
  const toolbar = [root, button("Collapse all"), button("Refresh"), button("More")];
  await panel.locator(".explorer-markdown h1", { hasText: "Phase 1 Delivery Report" }).waitFor();
  await checkGeometry(page, panel, [
    ...toolbar, button("Back"), panel.getByTitle("delivery-phase1.md", { exact: true }),
    button("Preview"), button("Source"), button("Copy path"), button("@ Mention"),
  ]);
  if (size === "800x600") {
    const backBox = (await button("Back").boundingBox())!;
    const previewBox = (await button("Preview").boundingBox())!;
    assert.ok(previewBox.y >= backBox.y + backBox.height - 1,
      "At narrow width, place Markdown Preview/Source switch on its own row below Back.");
  }
  await checkUiBaseline(page, `${size} markdown-preview`);
  await screenshot("markdown-preview");
  await panel.locator(".explorer-markdown .markdown-table-wrap").first().waitFor();
  assert.deepEqual(
    await panel.locator(".explorer-markdown table td a").evaluateAll(nodes => nodes.map(node => [node.textContent, (node as HTMLAnchorElement).href])),
    [
      ["https://preview.example.com/h/0123456789abcdef0123456789abcdef/explorer-preview-wrap-check", "https://preview.example.com/h/0123456789abcdef0123456789abcdef/explorer-preview-wrap-check"],
      ["https://example.com/docs", "https://example.com/docs"],
    ],
    "Render bare and angle-bracket autolinks inside Explorer Markdown preview tables.",
  );
  assert.equal(await panel.locator(".explorer-markdown .markdown-table-toolbar").count(), 0,
    "Omit permanent table toolbars in Explorer Markdown preview.");
  const explorerTable = panel.locator(".explorer-markdown .markdown-table-block").first();
  assert.equal(await explorerTable.count(), 1, "Wrap Explorer Markdown tables in .markdown-table-block.");
  const explorerActions = explorerTable.locator(":scope > .markdown-table-copy-zone > .markdown-table-actions");
  assert.equal(await explorerActions.count(), 1, "Render unified .markdown-table-actions pill in Explorer Markdown preview.");
  assert.equal(await explorerActions.evaluate(el => getComputedStyle(el).opacity), "0",
    "Hide Explorer Markdown table action pill at rest.");
  await explorerTable.locator(":scope > .markdown-table-copy-zone").hover();
  const explorerActionsHandle = await explorerActions.elementHandle();
  assert.ok(explorerActionsHandle);
  await page.waitForFunction(el => !!el && Number(getComputedStyle(el).opacity) >= 0.99, explorerActionsHandle);
  assert.equal(await explorerTable.evaluate(el => {
    const actions = el.querySelector<HTMLElement>(":scope > .markdown-table-copy-zone > .markdown-table-actions");
    const copy = actions?.querySelector<HTMLElement>(":scope > button.markdown-table-copy");
    const expand = actions?.querySelector<HTMLElement>(":scope > button.markdown-table-expand");
    const container = el.closest<HTMLElement>(".explorer-markdown");
    if (!actions || !copy || !expand || !container) return false;
    const actionsRect = actions.getBoundingClientRect();
    const clip = container.getBoundingClientRect();
    if (actionsRect.left < clip.left - 0.5 || actionsRect.right > clip.right + 0.5 || actionsRect.top < clip.top - 0.5 || actionsRect.bottom > clip.bottom + 0.5) {
      return false;
    }
    const overlaps = (a: DOMRect, b: DOMRect) => a.left < b.right - 0.5 && a.right > b.left + 0.5
      && a.top < b.bottom - 0.5 && a.bottom > b.top + 0.5;
    const range = document.createRange();
    return [...el.querySelectorAll("thead th")].every(cell => {
      range.selectNodeContents(cell);
      return [...range.getClientRects()].every(rect => !overlaps(rect, actionsRect));
    });
  }), true, "Keep Explorer table action pill unclipped and clear of header text on hover.");
  await checkUiBaseline(page, `${size} markdown-preview-table-hover`);
  await explorerActions.locator(":scope > button.markdown-table-expand").click();
  const explorerDialog = page.locator('dialog.markdown-table-dialog[aria-label="Expanded table"]');
  await explorerDialog.waitFor();
  assert.equal(await explorerDialog.locator(".markdown-table-dialog-title span").innerText(), "3 rows \u00b7 2 cols");
  const modalAutolinks = await explorerDialog.evaluate(el => {
    const anchors = [...el.querySelectorAll<HTMLAnchorElement>(".markdown-content td a")];
    const scroll = el.querySelector<HTMLElement>(".markdown-table-scroll")!;
    return {
      entries: anchors.map(a => [a.textContent, a.href, getComputedStyle(a).overflowWrap]),
      scrollOverflow: scroll.scrollWidth > scroll.clientWidth + 1,
    };
  });
  assert.deepEqual(modalAutolinks.entries, [
    ["https://preview.example.com/h/0123456789abcdef0123456789abcdef/explorer-preview-wrap-check",
      "https://preview.example.com/h/0123456789abcdef0123456789abcdef/explorer-preview-wrap-check", "anywhere"],
    ["https://example.com/docs", "https://example.com/docs", "anywhere"],
  ], "Render wrapped bare and angle-bracket autolinks inside the expanded table modal.");
  assert.equal(modalAutolinks.scrollOverflow, false, `Expanded table modal must wrap long bare URLs without horizontal scroll at ${size}.`);
  await checkUiBaseline(page, `${size} markdown-preview-table-expanded`);
  await page.keyboard.press("Escape");
  await explorerDialog.waitFor({ state: "detached" });
  await page.mouse.move(0, 0);

  await button("Source").click();
  await panel.locator(".explorer-source").waitFor();
  await checkGeometry(page, panel, [
    ...toolbar, button("Back"), panel.getByTitle("delivery-phase1.md", { exact: true }),
    button("Preview"), button("Source"), button("Copy path"), button("@ Mention"),
  ]);
  await button("Preview").click();
  await panel.locator('.explorer-markdown .markdown-file-link[role="button"]', { hasText: "README.md" }).first().click();
  await panel.locator(".explorer-markdown h1", { hasText: "Snapshot README" }).waitFor();
  await button("Back").click();
  await panel.locator(".explorer-markdown h1", { hasText: "Phase 1 Delivery Report" }).waitFor();

  const codeChip = chat.locator('.markdown-file-link[role="button"]', { hasText: "markdown.tsx" }).last();
  await chat.evaluate(el => { el.scrollTop = 0; });
  await codeChip.focus();
  const scrollBeforeSpace = await chat.evaluate(el => el.scrollTop);
  await page.evaluate(() => {
    const host = window as { spacePrevented?: boolean };
    host.spacePrevented = undefined;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== " ") return;
      host.spacePrevented = event.defaultPrevented;
      window.removeEventListener("keydown", onKeyDown);
    };
    window.addEventListener("keydown", onKeyDown);
  });
  await page.keyboard.press("Space");
  assert.equal(await page.evaluate(() => (window as { spacePrevented?: boolean }).spacePrevented), true,
    "Pressing Space on an inline file link must call preventDefault().");
  const rangeStart = panel.locator('[data-line="70"][aria-current="location"]');
  const rangeEnd = panel.locator('[data-line="73"][aria-current="location"]');
  await rangeStart.waitFor();
  await rangeEnd.waitFor();
  assert.equal(await chat.evaluate(el => el.scrollTop), scrollBeforeSpace,
    "Pressing Space on an inline file link must not scroll the conversation.");
  await checkGeometry(page, panel, [...toolbar, button("Back"), panel.getByTitle(previewPath, { exact: true }), button("Copy path"), button("@ Mention"), rangeStart]);
  await checkUiBaseline(page, `${size} code-range`);
  await screenshot("code-range");

  await chat.locator('.markdown-file-link[role="button"]', { hasText: "oss-snapshot-preview" }).click();
  const revealedDir = panel.locator('.explorer-entry[aria-current="true"]', { hasText: "oss-snapshot-preview" });
  await revealedDir.waitFor();
  await button("oss-snapshot-preview/README.md").waitFor();
  await checkGeometry(page, panel, [...toolbar, button("Names"), button("Contents"), panel.getByPlaceholder("Find files"), revealedDir]);
  await checkUiBaseline(page, `${size} folder-reveal`);
  await screenshot("folder-reveal");

  await chat.locator('.markdown-file-link[role="button"]', { hasText: "visual-qa-1280x800.png" }).click();
  await panel.locator(".explorer-image-stage img").waitFor();
  await panel.locator(".explorer-image-meta", { hasText: "320 × 180 · PNG" }).waitFor();
  await checkGeometry(page, panel, [
    ...toolbar, button("Back"), panel.getByTitle("visual-qa-1280x800.png", { exact: true }),
    button("Copy path"), button("@ Mention"), button("Zoom out"), button("Actual size (100%)"), button("Zoom in"), button("Fit"),
  ]);
  await checkUiBaseline(page, `${size} image-preview`);
  await screenshot("image-preview");

  await chat.locator('.markdown-file-link[role="button"]', { hasText: "archived-summary.md" }).click();
  await panel.locator(".explorer-archive-banner").waitFor();
  await panel.locator(".explorer-markdown h1", { hasText: "Archived Delivery Summary" }).waitFor();
  assert.equal(await button("@ Mention").isDisabled(), true);
  await checkGeometry(page, panel, [
    ...toolbar, button("Back"), panel.getByTitle("/runs/0123456789abcdef/archived-summary.md", { exact: true }),
    button("Preview"), button("Source"), button("Copy path"), button("@ Mention"),
  ]);
  await checkUiBaseline(page, `${size} archived-copy`);
  await screenshot("archived-copy");

  await chat.locator('.markdown-file-link[role="button"]', { hasText: "remote-log.txt" }).click();
  const toast = page.locator('.toast-item[role="alert"]');
  await toast.waitFor();
  await page.waitForFunction(() => {
    const el = document.querySelector('.toast-item[role="alert"]');
    return !!el && Number(getComputedStyle(el).opacity) >= 0.99;
  });
  await toast.getByRole("button", { name: "Retry" }).waitFor();
  await toast.getByRole("button", { name: "Copy path" }).waitFor();
  await checkUiBaseline(page, `${size} error-toast`);
  await screenshot("error-toast");
  await toast.getByRole("button", { name: "Dismiss notification" }).click();

  await button("Back").click();
  const explorerTab = page.getByRole("tab", { name: "Explorer", exact: true });
  assert.match(await explorerTab.getAttribute("title") ?? "", /Explorer.*(?:Ctrl\+Shift\+|⌘⇧)E/);
  await root.selectOption(project.id);
  const modes = [button("Names"), button("Contents")];
  const names = panel.getByPlaceholder("Find files");
  await button("src").click();
  await button("src/control").click();
  await button(previewPath).waitFor();
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button("src"), button("src/control"), button(previewPath)]);
  await screenshot("tree");

  await root.selectOption(agent.id);
  await button("handoff.md").waitFor();
  assert.equal(await button(previewPath).count(), 0);
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button("handoff.md")]);
  await screenshot("worktree");
  await root.selectOption(project.id);
  await button("README.md").waitFor();
  await names.fill("machine");
  await button(previewPath).waitFor();
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button(previewPath)]);
  await screenshot("names");

  await button("Contents").click();
  const contents = panel.getByPlaceholder("Search in files");
  await contents.fill("connection");
  const hit = button(`${previewPath}, line ${hitLine}`);
  await hit.waitFor();
  assert.match(await hit.locator("mark").first().innerText(), /connection/i);
  await checkGeometry(page, panel, [...toolbar, ...modes, contents, hit]);
  await screenshot("contents");

  await hit.click();
  const line = panel.locator(`[data-line="${hitLine}"][aria-current="location"]`);
  await line.waitFor();
  assert.ok(await line.evaluate(el => {
    const rect = el.getBoundingClientRect();
    const view = el.closest(".explorer-source")!.getBoundingClientRect();
    const center = rect.top + rect.height / 2;
    return Math.abs(center - (view.top + view.height / 2)) <= rect.height
      && document.elementFromPoint(rect.left + 2, center)?.closest("[data-line]") === el;
  }), "Scroll the matching line to the center of the preview.");
  const fileTitle = panel.getByTitle(previewPath, { exact: true });
  await checkGeometry(page, panel, [...toolbar, button("Back"), fileTitle, button("Copy path"), button("@ Mention"), line]);
  assert.ok(await fileTitle.evaluate(el => getComputedStyle(el).whiteSpace === "nowrap" && getComputedStyle(el).textOverflow === "ellipsis"),
    "Show the full relative path in a tooltip when the preview title is too narrow.");
  await screenshot("preview");
  await button("Back").click();
  await hit.waitFor();
  assert.equal(await contents.inputValue(), "connection");
  console.log(`Explorer file links, Markdown, code range, folder, image, archive, toast, tree and search passed at ${size}`);
}

eachWindow(stage, check, undefined, ["800x600", "1280x800", "1440x900"]).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
