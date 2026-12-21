const assert = require("node:assert/strict");
const { createServer } = require("node:http");
const { mkdtempSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { _electron } = require("playwright-core");

async function until(label, predicate, timeout = 12000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const result = await predicate();
    if (result) return result;
    await delay(50);
  }
  throw Error("Timed out waiting for " + label);
}

async function verifyTabControls({ app, page, browser, tabs, address, views, ready, guest, local, localOrigin, report }) {
  const tab = (name) => tabs.getByRole("tab", { name, exact: true });
  const newTab = browser.getByRole("button", { name: "New tab", exact: true });
  const devTools = browser.getByRole("button", { name: "Toggle DevTools" });
  const evaluateGuest = (id, expression) => app.evaluate(({ webContents }, [id, expression]) =>
    webContents.fromId(id).executeJavaScript(expression), [id, expression]);
  async function pressGuestShortcut(id, key, extraModifiers = []) {
    await app.evaluate(({ webContents }, id) => {
      global.fixture.win.focus();
      webContents.fromId(id).focus();
    }, id);
    await until("keyboard focus in the actual guest", () =>
      app.evaluate(({ webContents }, id) => webContents.fromId(id).isFocused(), id));
    await app.evaluate(({ webContents }, [id, keyCode, extras]) => {
      const wc = webContents.fromId(id);
      const modifiers = [process.platform === "darwin" ? "meta" : "control", ...extras];
      wc.sendInputEvent({ type: "keyDown", keyCode, modifiers });
      wc.sendInputEvent({ type: "keyUp", keyCode, modifiers });
    }, [id, key, extraModifiers]);
  }
  const clickGuest = (id, selector) => app.evaluate(async ({ webContents }, [id, selector]) => {
    const wc = webContents.fromId(id);
    const bounds = await wc.executeJavaScript("document.querySelector(" + JSON.stringify(selector) + ").getBoundingClientRect().toJSON()");
    const point = { x: Math.floor(bounds.x + bounds.width / 2), y: Math.floor(bounds.y + bounds.height / 2), button: "left", clickCount: 1 };
    wc.focus();
    wc.sendInputEvent({ type: "mouseDown", ...point });
    wc.sendInputEvent({ type: "mouseUp", ...point });
  }, [id, selector]);
  const counter = () => evaluateGuest(local.id, "document.querySelector('#counter').textContent");
  await clickGuest(local.id, "#counter");
  await until("click inside the native 404 document", async () => await counter() === "1");
  await pressGuestShortcut(local.id, "L");
  await until("guest shortcut focuses and selects the full address", async () =>
    await app.evaluate(() => global.fixture.win.webContents.isFocused()) && address.evaluate(el =>
      el === document.activeElement && el.value.length > 0 && el.selectionStart === 0 && el.selectionEnd === el.value.length));
  await address.fill("draft");
  await address.press("Escape");
  assert.equal(await address.inputValue(), local.url);
  console.log("PASS click inside 404 document, guest Cmd/Ctrl+L selects the address, Escape restores it");

  const count = await tabs.getByRole("tab").count();
  await clickGuest(local.id, "#child");
  const child = await ready(localOrigin + "/child");
  await tab("Child page").waitFor();
  assert.equal(await tab("Child page").getAttribute("aria-selected"), "true");
  assert.equal(await tabs.getByRole("tab").count(), count + 1);
  await tab("Child page").press("ArrowLeft");
  const previous = tabs.getByRole("tab", { selected: true });
  await until("ArrowLeft activates the previous tab", async () => await previous.innerText() !== "Child page");
  await previous.press("ArrowRight");
  assert.equal((await ready(localOrigin + "/child")).id, child.id);
  await tab("Signed in").click();
  assert.equal((await ready(local.url)).id, local.id);
  await browser.getByRole("button", { name: "Close tab Child page", exact: true }).click();
  assert.equal((await ready(local.url)).id, local.id);
  await until("background tab closes", async () => await tabs.getByRole("tab").count() === count);
  assert.equal(await app.evaluate(({ webContents }, id) => !!webContents.fromId(id), child.id), false);
  await pressGuestShortcut(local.id, "E", ["shift"]);
  await page.getByRole("region", { name: "Explorer panel" }).waitFor();
  await until("Explorer hides native page", async () => await guest(true) === null);
  await views.getByRole("tab", { name: "Browser", exact: true }).click();
  assert.equal((await ready(local.url)).id, local.id);
  assert.equal(await counter(), "1");
  await pressGuestShortcut(local.id, "B", ["alt"]);
  await page.getByRole("button", { name: "Show right sidebar" }).waitFor();
  await until("collapsed sidebar hides native page", async () => await guest(true) === null);
  await app.evaluate(({ webContents }) => {
    const focused = webContents.getFocusedWebContents();
    if (focused !== global.fixture.win.webContents) throw Error("Return keyboard focus to the main window when collapsing a focused guest.");
    const modifiers = [process.platform === "darwin" ? "meta" : "control", "alt"];
    focused.sendInputEvent({ type: "keyDown", keyCode: "B", modifiers });
    focused.sendInputEvent({ type: "keyUp", keyCode: "B", modifiers });
  });
  assert.equal((await ready(local.url)).id, local.id);
  assert.equal(await counter(), "1");
  console.log("PASS target=_blank adds a tab, arrows switch, guest shortcuts switch to Explorer and two consecutive sidebar toggles preserve the guest DOM");

  await newTab.click();
  await until("blank tab focuses address", () => address.evaluate(el => el === document.activeElement && el.value === ""));
  assert.equal(await tab("New Tab").getAttribute("aria-selected"), "true");
  assert.equal(await devTools.isDisabled(), true);
  await address.fill(localOrigin + "/slow");
  await address.press("Enter");
  await ready(localOrigin + "/slow");
  const stop = browser.getByRole("button", { name: "Stop loading" });
  await stop.click();
  const reload = browser.getByRole("button", { name: "Reload", exact: true });
  await reload.click();
  await tab("Slow page 2").waitFor();
  await reload.waitFor();
  console.log("PASS New tab focuses the address, Stop interrupts a pending subresource and Reload fetches the document again");

  await devTools.click();
  const slow = await ready(localOrigin + "/slow");
  await until("visible detached DevTools frontend", async () =>
    await devTools.getAttribute("aria-pressed") === "true" && app.evaluate(async ({ webContents }, id) => {
      const wc = webContents.fromId(id);
      return wc.isDevToolsOpened() && wc.devToolsWebContents
        && await wc.devToolsWebContents.executeJavaScript("document.body?.classList.contains('undocked')");
    }, slow.id));
  await devTools.click();
  await until("DevTools closed", async () => await devTools.getAttribute("aria-pressed") === "false"
    && app.evaluate(({ webContents }, id) => !webContents.fromId(id).isDevToolsOpened(), slow.id));
  console.log("PASS DevTools button opens the real undocked frontend and closes it");

  const card = page.locator(".board-item-card", { hasText: "Evidence pages" });
  await card.click();
  const reopened = await ready(report);
  const cardTabs = await tabs.getByRole("tab").count();
  await tab("Slow page 2").click();
  assert.equal((await ready(localOrigin + "/slow")).id, slow.id);
  await card.click();
  assert.equal((await ready(report)).id, reopened.id);
  assert.equal(await tabs.getByRole("tab").count(), cardTabs);
  await tab("Signed in").click();
  assert.equal((await ready(local.url)).id, local.id);
  assert.equal(await counter(), "1");
  console.log("PASS reopening the task card reuses its linked tab and retains the manually opened pages");

  await evaluateGuest(local.id, "localStorage.setItem('acceptance', 'stored'); document.cookie = 'acceptance=stored; path=/'");
  const stored = () => evaluateGuest(local.id, "[localStorage.getItem('acceptance'), document.cookie, document.querySelector('#counter')?.textContent]");
  assert.deepEqual(await stored(), ["stored", "acceptance=stored", "1"]);
  await browser.getByRole("button", { name: /clear (browser )?session/i }).click();
  const cleared = await until("Clear session removes storage and reloads the live document", async () => {
    const result = await stored();
    return result[0] === null && result[1] === "" && result[2] === "0" && result;
  });
  assert.deepEqual(cleared, [null, "", "0"]);
  console.log("PASS Clear session removes the guest cookie and LocalStorage and reloads its document");

  const remaining = await tabs.getByRole("tab").count();
  for (let i = remaining; i > 0; i--) {
    await browser.getByRole("button", { name: /^Close tab / }).first().click();
    if (i > 1) await until("closed tab leaves the strip", async () => await tabs.getByRole("tab").count() === i - 1);
  }
  await tab("New Tab").waitFor();
  assert.equal(await tabs.getByRole("tab").count(), 1);
  await until("closing the last tab focuses the blank address", () => address.evaluate(el => el === document.activeElement && !el.value));
  assert.equal(await guest(), null);
  console.log("PASS closing the last tab keeps a focused blank browser open");
}

async function main() {
  const isMac = process.platform === "darwin";
  assert.ok(isMac || process.platform === "linux", "Use macOS or Linux to run the Electron browser acceptance suite.");
  const data = mkdtempSync(join(tmpdir(), "troupe-browser-"));
  let app;
  let slowLoads = 0;
  const server = createServer((request, response) => {
    if (request.url === "/redirect") {
      response.writeHead(302, { Location: "http://127.0.0.1:" + server.address().port + "/signed-in" });
    } else if (request.url === "/login") {
      response.writeHead(200, { "Content-Type": "text/html" });
      return response.end("<title>Login</title><script>window.opener.document.title = 'Signed in'; window.close()</script>");
    } else if (request.url === "/slow") {
      slowLoads++;
      response.writeHead(200, { "Content-Type": "text/html", "Cache-Control": "no-store" });
      return response.end("<title>Slow page " + slowLoads + "</title>" + (slowLoads === 1 ? '<script src="/hold.js"></script>' : ""));
    } else if (request.url === "/hold.js") {
      return;
    } else if (["/report", "/ticket", "/child"].includes(request.url)) {
      const title = { "/report": "Local report", "/ticket": "Local ticket", "/child": "Child page" }[request.url];
      response.writeHead(200, { "Content-Type": "text/html" });
      return response.end("<title>" + title + "</title>");
    } else {
      response.writeHead(404, { "Content-Type": "text/html" });
    }
    response.end('<title>Local status page</title><button id="counter" onclick="this.textContent = Number(this.textContent) + 1">0</button><a id="child" target="_blank" href="/child">Open child</a>');
  });
  try {
    await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
    const port = server.address().port;
    const localOrigin = "http://127.0.0.1:" + port;
    const report = isMac ? "https://example.com/" : localOrigin + "/report";
    const cookie = { url: report, name: "report_fixture" };
    const launch = async () => {
      app = await _electron.launch({ executablePath: require("electron"), chromiumSandbox: true, args: [
        ...(isMac ? ["--use-mock-keychain"] : ["--ozone-platform=headless", "--ozone-override-screen-size=1600,1000", "--disable-gpu"]),
        "--user-data-dir=" + data, "--fixture-port=" + port, "--disable-background-networking", join(__dirname, "app.cjs"),
      ] });
      const page = await app.firstWindow();
      page.setDefaultTimeout(15000);
      return page;
    };
    let page = await launch();
    assert.equal(await app.evaluate(() => process.versions.electron), "45.5.0");
    console.log("runtime", await app.evaluate(() => ({ electron: process.versions.electron, chrome: process.versions.chrome, platform: process.platform, arch: process.arch, viewport: global.fixture.win.getContentBounds() })));
    const guest = (visibleOnly = false) => app.evaluate(({ WebContentsView }, visibleOnly) => {
      const view = global.fixture.win.contentView.children.find(child => child instanceof WebContentsView && child.webContents !== global.fixture.win.webContents && (!visibleOnly || child.getVisible()));
      return view ? { url: view.webContents.getURL(), visible: view.getVisible(), bounds: view.getBounds(), id: view.webContents.id } : null;
    }, visibleOnly);
    const ready = async (destination, allowChildPath = false) => {
      const state = await until("visible native page " + destination, async () => {
        const view = await guest(true);
        if (!view?.visible || !view.url) return;
        const pageUrl = new URL(view.url);
        if (view.url === destination || pageUrl.host === destination) return view;
        if (allowChildPath) {
          const source = new URL(destination);
          if (pageUrl.origin === source.origin && pageUrl.pathname.startsWith(source.pathname + "/")) return view;
        }
      }, 35000);
      return state;
    };
    await page.locator(".chat-exec-card-main").click();
    await page.locator(".board-item-card", { hasText: "Evidence pages" }).click();
    const first = await ready(report);
    await page.getByRole("button", { name: "Open in External Browser" }).click();
    assert.deepEqual(await app.evaluate(() => global.fixture.external), [report]);
    console.log("PASS linked card mounts a real web page and routes the external action to the fixture");
    const facts = await app.evaluate(async ({ WebContentsView }) => {
      const view = global.fixture.win.contentView.children.at(-1);
      return { native: view instanceof WebContentsView, page: await view.webContents.executeJavaScript(
        "({ title: document.title, bridge: typeof window.troupe, node: typeof require, notify: Notification.permission })") };
    });
    assert.equal(facts.native, true);
    assert.match(facts.page.title, isMac ? /Example Domain/ : /Local report/);
    assert.equal(facts.page.bridge, "undefined");
    assert.equal(facts.page.node, "undefined");
    assert.equal(facts.page.notify, "denied");
    console.log("PASS guest sandbox", facts);
    const downloadCanceled = await app.evaluate(async (_, url) => {
      const contents = global.fixture.win.contentView.children.at(-1).webContents;
      return new Promise((resolve, reject) => {
        const deadline = setTimeout(() => reject(Error("No download event")), 15000);
        contents.session.once("will-download", (event, item) => {
          clearTimeout(deadline);
          const canceled = event.defaultPrevented;
          if (!canceled) item.cancel();
          resolve(canceled);
        });
        contents.downloadURL(url);
      });
    }, localOrigin + "/report");
    assert.equal(downloadCanceled, true);
    console.log("PASS real download canceled before writing");
    const browser = page.getByRole("region", { name: "Browser panel" });
    const host = browser.locator(".browser-viewport-host");
    const overlay = async (n, visible) => {
      await browser.locator('[data-overlay-count="' + n + '"]').waitFor();
      await until("native visibility " + visible, async () => (await guest())?.visible === visible);
    };
    await page.getByRole("button", { name: "+ New", exact: true }).click();
    await overlay(1, false);
    const modal = page.getByRole("dialog", { name: "Create Project & Team" });
    await modal.getByRole("button", { name: "Manager model" }).click();
    await overlay(2, false);
    await page.keyboard.press("Escape");
    await overlay(1, false);
    await modal.getByRole("button", { name: "Cancel", exact: true }).click();
    await overlay(0, true);
    console.log("PASS nested overlays 0 -> 1 -> 2 -> 1 -> 0");
    const divider = await page.getByRole("separator", { name: "Resize right panel" }).boundingBox();
    const x = divider.x + divider.width / 2, y = divider.y + divider.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await until("drag hides guest", async () => (await guest())?.visible === false);
    await page.mouse.move(x - 42, y);
    await page.mouse.up();
    const after = await ready(report);
    assert.ok(after.bounds.x < x - 20);
    await app.evaluate(() => global.fixture.win.webContents.setZoomFactor(1.25));
    const expected = await host.evaluate(el => {
      const r = el.getBoundingClientRect(), dip = n => Math.round(n * 1.25);
      return { x: dip(r.left), y: dip(r.top), width: dip(r.right) - dip(r.left), height: dip(r.bottom) - dip(r.top) };
    });
    const actual = await until("zoomed DIP bounds", async () => {
      const view = await guest();
      return view && Object.entries(expected).every(([k,v]) => view.bounds[k] === v) && view.bounds;
    });
    console.log("PASS split drag and 1.25x DIP bounds", actual);
    await app.evaluate(() => global.fixture.win.webContents.setZoomFactor(1));
    const tabs = browser.getByRole("tablist", { name: "Browser tabs" });
    const destinations = isMac
      ? [["Linear", "linear.app", /Linear/], ["GitHub", "github.com", /Pull Request #44367/], ["GitLab", "gitlab.com", /merge requests|Enhance the LDAP/i]]
      : [["Local ticket", localOrigin + "/ticket", /Local ticket/]];
    for (const [tab, domain, titlePattern] of destinations) {
      await tabs.locator('[data-lazy="true"]').getByRole("tab", { name: tab, exact: true }).click();
      const view = await ready(domain);
      const title = await until("loaded document for " + tab, async () => {
        const documentTitle = await app.evaluate(({ webContents }, id) => webContents.fromId(id)
          .executeJavaScript("document.readyState === 'complete' && document.title"), view.id);
        return documentTitle && titlePattern.test(documentTitle) && documentTitle;
      }, 40000);
      console.log(isMac ? "PASS public HTTPS" : "PASS local linked page", tab, view.url, title);
    }
    if (isMac) {
      await tabs.getByRole("tab", { name: "ENG-108", exact: true }).click();
      const linear = await ready("https://linear.app/workspace/issue/ENG-108", true);
      console.log("PASS anonymous Linear ticket route reached", linear.url, "(private issue content requires owner login)");
    }
    await page.getByRole("button", { name: "Example", exact: true }).click();
    await ready(report);
    const term = page.getByRole("button", { name: "Open rd terminal", exact: true });
    await term.click();
    await page.getByRole("region", { name: "Pane rd", exact: true }).waitFor();
    const terminalInput = page.locator('.right-split [data-pane-input="pane:rd"] textarea');
    const terminalFocus = () => until("RD xterm input focus", () => terminalInput.evaluate(el => el === document.activeElement));
    await terminalFocus();
    assert.equal(await guest(true), null);
    const views = page.getByRole("tablist", { name: "Right sidebar tabs" });
    await views.getByRole("tab", { name: "Browser", exact: true }).click();
    assert.equal((await ready(report)).id, first.id);
    assert.equal(await browser.getByRole("textbox", { name: "Address" }).evaluate(el => el === document.activeElement), true);
    await views.getByRole("tab", { name: "Roles", exact: true }).click();
    await terminalFocus();
    assert.equal(await guest(true), null);
    console.log("PASS switching to Roles hides live pages and returning restores the original guest");
    const api = async (method, ...args) => page.evaluate(([method, args]) => window.troupe.browser[method](...args), [method, args]);
    const scope = await page.evaluate(async () => (await window.troupe.control.getState()).scope);
    await views.getByRole("tab", { name: "Browser", exact: true }).click();
    const address = browser.getByRole("textbox", { name: "Address" });
    assert.equal((await ready(report)).id, first.id);
    for (const invalid of ["file:///fixture", "javascript:void(0)"]) {
      await address.fill(invalid);
      await address.press("Enter");
      await browser.getByRole("alert").waitFor();
      assert.equal((await ready(report)).id, first.id);
      await address.press("Escape");
      assert.equal(await address.inputValue(), report);
    }
    await address.fill("localhost:" + port + "/redirect");
    await address.press("Enter");
    const local = await ready(localOrigin + "/signed-in");
    assert.equal(local.url, "http://127.0.0.1:" + port + "/signed-in");
    await until("original HTTP 404 document", () => app.evaluate(({ webContents }, id) =>
      webContents.fromId(id).getTitle() === "Local status page", local.id));
    await app.evaluate(({ webContents }, id) => webContents.fromId(id).executeJavaScript(
      "window.open('about:blank', 'fixture-login', 'width=640,height=740').location.href = '/login'", true), local.id);
    await until("login popup updates its opener", () => app.evaluate(({ webContents }, id) =>
      webContents.fromId(id).getTitle() === "Signed in", local.id));
    console.log("PASS localhost input, cross-host redirect, original 404 document and sign-in popup with window.opener");
    await verifyTabControls({ app, page, browser, tabs, address, views, ready, guest, local, localOrigin, report });
    const readCookie = (scope) => app.evaluate(async ({ session }, { scope, cookie }) =>
      (await session.fromPartition("persist:troupe-browser-" + scope.slice(0,16)).cookies.get(cookie)).map(entry => entry.value), { scope, cookie });
    const openScope = scope => api("openUrl", scope, report);
    await openScope(scope);
    const put = (scope, value) => app.evaluate(async ({ session }, { scope, value, cookie }) => {
      const storage = session.fromPartition("persist:troupe-browser-" + scope.slice(0,16));
      await storage.cookies.set({ ...cookie, value, expirationDate: Date.now() / 1000 + 3600 });
      await storage.cookies.flushStore();
    }, { scope, value, cookie });
    await put(scope, "A");
    const scopeB = await page.evaluate(async () => (await window.troupe.control.saveProfile({ name: "Fixture B", host: "fixture-b.invalid" })).scope);
    assert.notEqual(scopeB, scope);
    assert.equal(await guest(), null);
    await openScope(scopeB);
    assert.deepEqual(await readCookie(scopeB), []);
    await put(scopeB, "B");
    assert.deepEqual(await readCookie(scopeB), ["B"]);
    assert.deepEqual(await readCookie(scope), ["A"]);
    await api("clearSession", scopeB);
    assert.deepEqual(await readCookie(scopeB), []);
    assert.deepEqual(await readCookie(scope), ["A"]);
    console.log("PASS profile switch destroys guest, isolates cookies and clears only active scope");
    await app.close();
    app = undefined;
    page = await launch();
    assert.deepEqual(await readCookie(scope), ["A"]);
    assert.deepEqual(await readCookie(scopeB), []);
    console.log("PASS synthetic persistent cookie survives Electron process restart");
  } finally {
    server.close();
    server.closeAllConnections();
    if (app) await app.close();
    rmSync(data, { recursive: true });
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
