import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { chromium, type Browser, type Page } from "playwright-core";
import { checkUiBaseline } from "./browser";

const tmp = mkdtempSync(join(__dirname, "ui-baseline-"));
let browser: Browser;
let page: Page;

before(async () => {
  process.env.TMPDIR = tmp;
  browser = await chromium.launch({ executablePath: process.env.LAYOUT_CHROMIUM || undefined, args: ["--no-sandbox"] });
  page = await browser.newPage({ viewport: { width: 800, height: 600 } });
});

after(async () => {
  await browser?.close();
  rmSync(tmp, { recursive: true, force: true });
});

async function check(label: string, content: string, css = "") {
  await page.setContent(`<!doctype html>
    <style>
      :root { color-scheme: dark; --window-bg: #111; background: var(--window-bg); color: #eee; }
      body { margin: 0; }
      .overlay { position: fixed; top: 0; right: 0; background: #222; }
      ${css}
    </style>
    <div id="root">${content}</div>`);
  await checkUiBaseline(page, label);
}

void test("readable dark window with an interactive overlay", async () => {
  await check("valid", '<p>Readable</p><div class="overlay">Menu</div>', ".overlay { -webkit-app-region: no-drag; }");
});

void test("hidden, clipped, disabled, fading and non-UI text is excluded", async () => {
  await check("excluded", `
    <div hidden>Hidden</div>
    <div style="visibility:hidden">Invisible</div>
    <div style="width:0;height:0">Zero</div>
    <div style="overflow:hidden;height:12px"><div style="margin-top:20px">Clipped</div></div>
    <div style="clip-path:inset(50%)"><span>Masked</span></div>
    <div style="white-space:nowrap;overflow:hidden;text-indent:110vw">Indented</div>
    <div style="position:absolute;top:110vh">Outside</div>
    <div aria-hidden="true"><span>Decoration</span></div>
    <button disabled style="color:#333"><span>Disabled</span></button>
    <div aria-disabled="true"><span>Unavailable</span></div>
    <div style="opacity:.995"><span style="opacity:.994">Fading</span></div>
    <div class="xterm"><span>Terminal</span></div>
    <svg><text y="16">Graph</text></svg>
    <div style="background:linear-gradient(black,white)"><span>Gradient</span></div>
    <div class="overlay" style="pointer-events:none;color:white">Decoration</div>
    <div class="overlay" style="opacity:0">Transparent</div>
    <div class="overlay" style="visibility:hidden">Hidden</div>
    <div class="overlay" style="width:0;height:0"></div>
  `, "body { color: #333; }");
});

void test("low contrast reports the text, colors, measured ratio and fix", async () => {
  await assert.rejects(check("gray", '<span class="note">Unreadable</span>', ".note { color: #777; }"),
    /\[gray\] span\.note "Unreadable" foreground=rgb\(119, 119, 119\), background=rgb\(17, 17, 17\), contrast=4\.217:1.*Adjust.*4\.5:1/);
});

void test("translucent ancestor, host and text colors are composited in paint order", async () => {
  await assert.rejects(check("alpha", `
    <div style="background:rgba(255,255,255,.5)">
      <span style="background:rgba(0,0,0,.5);color:rgba(255,255,255,.5)">Layers</span>
    </div>`), /\[alpha\] span "Layers".*background=rgb\(68, 68, 68\).*contrast=3\./);
});

void test("opaque descendants of gradients are still checked at opacity 0.99", async () => {
  await assert.rejects(check("opaque", `
    <div style="background:linear-gradient(black,white)">
      <span style="background:#eee;opacity:.99">Visible</span>
    </div>`), /\[opaque\] span "Visible".*contrast=1\.000:1/);
});

void test("a fixed descendant can escape the clipping box of its parent", async () => {
  await assert.rejects(check("floating", '<div style="height:1px;overflow:hidden"><span class="overlay">Floating</span></div>',
    ".overlay { top:50px; color:#777; -webkit-app-region:no-drag; }"), /\[floating\] span\.overlay "Floating".*contrast=/);
});

void test("interactive fixed overlays require no-drag", async () => {
  await assert.rejects(check("menu", '<div class="overlay">Menu</div>'),
    /\[menu\] div\.overlay.*fixed.*Set -webkit-app-region: no-drag/);
});

void test("the dark color scheme and window background are independently enforced", async () => {
  await assert.rejects(check("light", "", ":root { color-scheme: light; }"),
    /\[light\] :root.*color-scheme: light.*Set color-scheme: dark/);
  await assert.rejects(check("leak", "", ":root { background: white; }"),
    /\[leak\] :root.*background: rgb\(255, 255, 255\).*background: var\(--window-bg\)/);
});

void test("window width allows one pixel of rounding and rejects document and body overflow", async () => {
  await check("rounding", "Fits", "body { width: 801px; }");
  await assert.rejects(check("window", "Too wide", "body { width: 802px; }"),
    /\[window\] html horizontal overflow:.*802.*Constrain.*\nbody horizontal overflow:.*802.*Constrain/);
});

void test("root overflow and shifted bounds are checked independently of the window scroll width", async () => {
  await assert.rejects(check("overflow", '<div style="width:810px">Wide</div>', "#root { overflow:hidden; }"),
    /\[overflow\] #root horizontal overflow:.*810.*Constrain/);
  await assert.rejects(check("offset", "", "#root { transform:translateX(-2px); }"),
    /\[offset\] #root horizontal overflow:.*bounds=-2.*Constrain/);
});
