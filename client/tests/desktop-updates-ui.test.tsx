import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { DesktopUpdaterApi, DesktopUpdateState, UpdateOptions } from "../src/desktop-updater-api";
import { useControlUpdates } from "../src/desktop-updates";
import { CONTRACT_VERSION } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const update = {
  version: "1.3.0", tag: "v1.3.0", channel: "stable", publishedAt: "2026-12-14T09:00:00Z",
  notes: "More reliable downloads.\n<script>content</script>", contractVersion: "sha256:0123456789abcdef",
  asset: { filename: "Troupe-1.3.0-darwin-arm64.dmg", size: 1024, sha256: "a".repeat(64) },
  downloadUrl: "https://example.org/app.dmg", releaseUrl: "https://example.org/tag/v1.3.0",
};
const idle = { currentVersion: "1.2.0", status: "idle" } satisfies DesktopUpdateState;
const available = { ...idle, status: "available", update } satisfies DesktopUpdateState;
const downloading = { ...available, status: "downloading", progress: { totalBytes: 1024, receivedBytes: 512, percent: 50 } } satisfies DesktopUpdateState;
const downloaded = { ...available, status: "downloaded", installerPath: "/installed.dmg" } satisfies DesktopUpdateState;

async function render(t: TestContext, initial: DesktopUpdateState = idle, read?: DesktopUpdaterApi["getState"]) {
  let state = initial;
  const listeners = new Set<(state: DesktopUpdateState) => void>();
  function publish(next: DesktopUpdateState) {
    state = next;
    for (const listener of listeners) listener(state);
    return state;
  }
  const updater = {
    getState: read ?? (async () => state),
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    checkForUpdates: t.mock.fn(async (options?: UpdateOptions) => {
      if (options?.manual) return publish({ ...idle, status: "upToDate", manualCheck: true });
      const tag = options?.targetTag;
      return publish(tag ? { ...available, update: { ...update, tag, version: tag.slice(1) } } : available);
    }),
    downloadUpdate: t.mock.fn(async () => publish(downloading)),
    cancelDownload: t.mock.fn(async () => publish(available)),
    openInstaller: t.mock.fn(async () => {}),
    revealInstaller: t.mock.fn(async () => {}),
    openReleasePage: t.mock.fn(async () => {}),
  } satisfies DesktopUpdaterApi;
  const { control } = sessionScenario();
  const open = control.open;
  let disconnect!: Parameters<typeof open>[1];
  control.open = (receive, ended) => {
    disconnect = ended;
    return { ...open(receive, ended), desktopVersion: async () => idle.currentVersion };
  };
  const { view, client } = await openWorkspace(t, control, undefined, undefined, { updater });
  async function reconnect(compatible: boolean, version = update.version) {
    control.controlVersion = version;
    control.contractVersion = compatible ? CONTRACT_VERSION : "sha256:1234567890abcdef";
    await act(async () => {
      client.retryNow();
      await control.until(() => client.store.getState().status !== "connecting");
    });
  }
  const emit = (next: DesktopUpdateState) => act(async () => { publish(next); });
  const footer = () => view.querySelector(".sidebar-app-foot")!;
  const dialog = () => {
    const modal = view.querySelector("dialog[open]");
    assert.ok(modal);
    return modal;
  };
  async function failRetry(detail: string, diagnostic: "authFailed" | "other") {
    const release = control.hold("control.info");
    const before = control.requests.length;
    await act(async () => {
      client.retryNow();
      await control.until(() => control.requests.slice(before).some(request => request.method === "control.info"));
      disconnect(detail, diagnostic);
      release();
    });
  }
  return { client, view, updater, emit, footer, dialog, listeners, reconnect, failRetry, publish };
}

test("the sidebar has no update placeholder until a release is available and keeps both neighbouring buttons", async t => {
  const { footer, emit } = await render(t);
  for (const state of [idle, { ...idle, status: "checking" }, { ...idle, status: "upToDate" },
    { ...idle, status: "error", error: "Network unavailable" }] as const) {
    await emit(state);
    assert.equal(footer().children.length, 2);
    assert.equal(footer().querySelector(".appearance-trigger"), null);
    assert.equal(footer().firstElementChild, button(footer(), "Settings"));
    assert.equal(footer().lastElementChild, button(footer(), "Keyboard shortcuts"));
  }
  for (const [state, label] of [[available, "Update available"], [downloading, "Downloading update"], [downloaded, "Update ready"]] as const) {
    await emit(state);
    const trigger = button(footer(), label);
    assert.equal(trigger.title.length > 0, true);
    assert.ok(trigger.querySelector("svg"));
    assert.equal(trigger.parentElement, footer());
    assert.equal(footer().children.length, 3);
    assert.equal(footer().firstElementChild, button(footer(), "Settings"));
    assert.equal(trigger.previousElementSibling, button(footer(), "Settings"));
    assert.equal(trigger.nextElementSibling, button(footer(), "Keyboard shortcuts"));
  }
});

test("update dialog shows release metadata, streams progress, cancels, retries and opens only a verified installer", async t => {
  const { footer, view, updater, emit, dialog } = await render(t, available);
  await press(footer(), "Update available");
  const modal = dialog();
  for (const value of ["1.2.0", "test", "1.3.0", "2026", update.notes]) assert.ok(modal.textContent?.includes(value), value);
  assert.equal(modal.querySelector("script"), null);
  await press(modal, "View release");
  assert.equal(updater.openReleasePage.mock.callCount(), 1);
  await press(modal, "Download update");
  assert.equal(modal.querySelector("progress")?.value, 50);
  assert.match(modal.textContent!, /50%/);
  assert.match(modal.textContent!, /512 B of 1.0 KiB/);
  await press(modal, "Cancel download");
  assert.equal(updater.cancelDownload.mock.callCount(), 1);
  await press(modal, "Download update");
  await press(modal, "Close update");
  assert.equal(view.querySelector("dialog[open]"), null);
  await press(footer(), "Downloading update");
  await emit({ ...available, status: "error", error: "SHA-256 verification failed" });
  assert.match(dialog().textContent!, /SHA-256/);
  assert.equal(footer().querySelector(".sidebar-update"), null);
  await press(dialog(), "Retry download");
  assert.equal(updater.downloadUpdate.mock.callCount(), 3);
  await emit(downloaded);
  await press(dialog(), "Close update");
  await press(footer(), "Update ready");
  assert.match(dialog().textContent!, /running terminals/i);
  await press(dialog(), "Show in Finder");
  await press(dialog(), "Open installer");
  assert.equal(updater.revealInstaller.mock.callCount(), 1);
  assert.equal(updater.openInstaller.mock.callCount(), 1);
});

test("refreshing an open update keeps the dialog mounted and shows the latest release", async t => {
  const { footer, emit, dialog } = await render(t, downloaded);
  await press(footer(), "Update ready");
  const before = dialog();
  await emit({ ...downloaded, lastCheckedAt: "2026-12-16T09:00:00Z" });
  assert.equal(dialog(), before);
  await emit({ ...available, update: { ...update, version: "1.4.0", tag: "v1.4.0" } });
  assert.equal(dialog(), before);
  assert.match(before.textContent!, /Troupe 1\.4\.0/);
  assert.ok(button(before, "Download update"));
});

test("Settings shows bound versions, manual check feedback, errors and direct access to available updates", async t => {
  const { view, footer, emit, updater, dialog, client } = await render(t);
  assert.equal(client.store.getState().controlVersion, "test");
  await press(footer(), "Settings");
  const settings = view.querySelector('[aria-label="Settings navigation"]')!;
  const settingsFoot = settings.querySelector(".sidebar-foot")!;
  assert.equal(settingsFoot.querySelectorAll("button").length, 1);
  assert.match(settingsFoot.textContent ?? "", /vtest/);
  assert.doesNotMatch(settingsFoot.textContent ?? "", /Setup guide/);
  await press(settings, /Control Plane/);
  const systemPage = view.querySelector('[aria-label="Settings: Control Plane & Updates"]')!;
  assert.ok(systemPage);
  assert.match(systemPage.textContent!, /Desktop.*1\.2\.0/);
  assert.match(systemPage.textContent!, /Control plane.*test/);
  await press(systemPage, "Check for updates");
  assert.deepEqual(updater.checkForUpdates.mock.calls[0].arguments, [{ manual: true }]);
  assert.match(systemPage.textContent!, /Up to date/);
  assert.doesNotMatch(systemPage.textContent!, /versions are aligned/);
  assert.match(systemPage.textContent!, /Desktop is up to date \(v1\.2\.0\); Control plane is vtest\./);
  await emit({ ...idle, status: "error", manualCheck: true, error: "Network unavailable" });
  assert.match(systemPage.textContent!, /Network unavailable/);
  await emit(available);
  updater.checkForUpdates.mock.mockImplementationOnce(async () => {
    throw Error("Rate limit exceeded");
  });
  await press(systemPage, "Check for updates");
  assert.match(systemPage.querySelector('[role="alert"]')?.textContent ?? "", /Rate limit exceeded/);
  await press(systemPage, "View update");
  assert.match(dialog().textContent!, /1\.3\.0/);
  await press(dialog(), "Close update");
  await act(async () => client.store.setState({ controlVersion: idle.currentVersion }));
  await emit({ ...idle, status: "upToDate", manualCheck: true });
  assert.match(systemPage.textContent!, /Desktop and Control Plane versions are aligned\./);
  await act(async () => client.stop());
  assert.equal(client.store.getState().controlVersion, undefined);
});

test("an old getState result cannot overwrite a newer event or repopulate the closed dialog", async t => {
  let reply!: (state: DesktopUpdateState) => void;
  const { footer, emit, listeners, view } = await render(t, idle, () => new Promise(resolve => { reply = resolve; }));
  assert.equal(listeners.size, 1);
  await emit(available);
  await act(async () => reply(idle));
  await press(footer(), "Update available");
  await emit({ ...idle, status: "checking" });
  await emit({ ...available, update: { ...update, tag: "v2.0.0", version: "2.0.0" } });
  assert.equal(view.querySelector("dialog[open]"), null);
});

test("a compatible control upgrade keeps the workspace open, checks once and lights the Settings update icon", async t => {
  const { reconnect, client, updater, view, footer } = await render(t);
  await reconnect(true);
  assert.equal(client.store.getState().status, "connected");
  assert.match(view.querySelector(".toast-content")!.textContent!, /Control plane upgraded to v1\.3\.0/);
  assert.equal(button(footer(), "Update available").previousElementSibling, button(footer(), "Settings"));
  await press(footer(), "Settings");
  await press(view, /Back to app/);
  await reconnect(true);
  assert.equal(updater.checkForUpdates.mock.callCount(), 1);
  assert.equal(updater.downloadUpdate.mock.callCount(), 0);
  assert.equal(view.querySelectorAll(".toast-content").length, 1);
});

test("a compatible control upgrade preserves an existing verified installer", async t => {
  const { reconnect, updater, footer, view } = await render(t, downloaded);
  await reconnect(true);
  assert.match(view.querySelector(".toast-content")!.textContent!, /Control plane upgraded to v1\.3\.0/);
  assert.ok(button(footer(), "Update ready"));
  assert.equal(updater.checkForUpdates.mock.callCount(), 0);
});

for (const previous of [available, downloaded]) {
  test(`a compatible control upgrade refreshes an older ${previous.status} release`, async t => {
    const { reconnect, updater, footer, emit } = await render(t, { ...previous,
      update: { ...update, version: "1.2.1", tag: "v1.2.1" } });
    await reconnect(true, "1.3.0");
    assert.equal(updater.checkForUpdates.mock.callCount(), 1);
    assert.deepEqual(updater.checkForUpdates.mock.calls[0].arguments, [{ targetTag: "v1.3.0" }]);
    assert.match(button(footer(), "Update available").title, /1\.3\.0/);
    await emit({ ...previous, update: { ...update, version: "1.10.0", tag: "v1.10.0" } });
    await reconnect(true);
    assert.equal(updater.checkForUpdates.mock.callCount(), 1);
  });
}

test("a compatible control upgrade retries an idle check on reconnect without repeating the toast", async t => {
  const { reconnect, updater, footer, view, publish } = await render(t);
  updater.checkForUpdates.mock.mockImplementationOnce(async () => {
    publish({ ...idle, status: "checking" });
    return publish(idle);
  });
  await reconnect(true);
  assert.equal(updater.checkForUpdates.mock.callCount(), 1);
  assert.equal(footer().querySelector(".sidebar-update"), null);
  await reconnect(true);
  assert.equal(updater.checkForUpdates.mock.callCount(), 2);
  assert.ok(button(footer(), "Update available"));
  assert.equal(view.querySelectorAll(".toast-content").length, 1);
});

test("a compatible prerelease checks its exact tag without interrupting a download", async t => {
  const { reconnect, updater, footer, emit } = await render(t, downloading);
  await reconnect(true, "1.4.0-rc.1");
  assert.equal(updater.checkForUpdates.mock.callCount(), 0);
  assert.ok(button(footer(), "Downloading update"));
  await emit(idle);
  await reconnect(true, "1.4.0-rc.1");
  assert.equal(updater.checkForUpdates.mock.callCount(), 1);
  assert.deepEqual(updater.checkForUpdates.mock.calls[0].arguments, [{ targetTag: "v1.4.0-rc.1" }]);
  assert.match(button(footer(), "Update available").title, /1\.4\.0-rc\.1/);
});

test("upgrade announcements are deferred and deduplicated across React resubscriptions", async t => {
  const client = new ControlClient(sessionScenario().control.open, "desk");
  const root = createRoot(document.createElement("div"));
  t.after(() => act(() => root.unmount()));
  const messages: string[] = [];
  function Listener() {
    useControlUpdates(client, undefined, (message: string) => { messages.push(message); });
    return null;
  }
  const subscribe = () => act(async () => root.render(<StrictMode><Listener /></StrictMode>));
  const first = "The control plane is upgrading to v1.3.0.";
  const second = "The control plane is upgrading to v1.4.0.";
  client.store.setState({ upgradeNotice: first });
  await subscribe();
  await subscribe();
  await act(async () => client.store.setState({ upgradeNotice: undefined }));
  await act(async () => client.store.setState({ upgradeNotice: first }));
  assert.deepEqual(messages, [first]);
  await act(async () => {
    client.store.setState({ upgradeNotice: second });
    assert.deepEqual(messages, [first]);
  });
  assert.deepEqual(messages, [first, second]);
});

for (const [diagnostic, detail] of [["authFailed", "Permission denied (publickey)."], ["other", "Control plane handshake timed out"]] as const) {
  test(`a failed retry after a mismatch shows the new ${diagnostic} diagnostic instead of the installer`, async t => {
    const { view, client, reconnect, failRetry } = await render(t);
    await reconnect(false);
    assert.ok(button(view, "Download Troupe v1.3.0"));
    await failRetry(detail, diagnostic);
    assert.equal(client.store.getState().diagnostic, diagnostic);
    assert.ok(!view.querySelector(".required-update"), "unmount the stale installer card after a failed retry");
    assert.equal(view.querySelector(".connection-detail")?.textContent, detail);
    assert.equal(client.store.getState().requiredControlVersion, undefined);
    await act(async () => client.store.setState({ requiredControlVersion: update.version }));
    assert.ok(!view.querySelector(".required-update"), "unmount the stale installer card after a failed retry");
    assert.equal(view.querySelector(".connection-detail")?.textContent, detail);
  });
}

test("the mismatch card targets the required version through cancellation, verification failure, retry and installation", async t => {
  const { client, reconnect, view, updater, emit } = await render(t, { ...downloaded,
    update: { ...update, version: "1.2.1", tag: "v1.2.1" } });
  const target = [{ targetTag: "v1.3.0" }];
  await reconnect(false);
  assert.equal(client.store.getState().status, "offline");
  const card = view.querySelector(".connection-card")!;
  assert.doesNotMatch(card.textContent!, /Open installer|Show in Finder/);
  await press(card, "View release");
  assert.deepEqual(updater.openReleasePage.mock.calls[0].arguments, target);
  await press(card, "Download Troupe v1.3.0");
  assert.deepEqual(updater.downloadUpdate.mock.calls[0].arguments, target);
  assert.equal(card.querySelector("progress")?.value, 50);
  await press(card, "Cancel download");
  assert.equal(updater.cancelDownload.mock.callCount(), 1);
  await press(card, "Download Troupe v1.3.0");
  await emit({ ...available, status: "error", error: "SHA-256 verification failed" });
  assert.match(card.querySelector('[role="alert"]')!.textContent!, /SHA-256/);
  await press(card, "Retry download");
  assert.deepEqual(updater.downloadUpdate.mock.calls[2].arguments, target);
  await emit(downloaded);
  assert.match(card.textContent!, /Installer verified/);
  await press(card, "Open installer");
  await press(card, "Show in Finder");
  assert.deepEqual(updater.openInstaller.mock.calls[0].arguments, target);
  assert.deepEqual(updater.revealInstaller.mock.calls[0].arguments, target);
  await reconnect(false, "1.4.0");
  assert.doesNotMatch(view.querySelector(".connection-card")!.textContent!, /Open installer|Show in Finder|Installer verified/);
  assert.ok(button(view, "Download Troupe v1.4.0"));
  await reconnect(false, idle.currentVersion);
  assert.match(view.querySelector(".connection-card")!.textContent!, /matching version/);
  assert.equal(view.querySelector(".required-update"), null);
  assert.equal(updater.checkForUpdates.mock.callCount(), 0);
});

test("the connection card displays the target while the control plane upgrades", async t => {
  const { control } = sessionScenario();
  const open = control.open;
  let finish!: () => void;
  const upgrade = new Promise<void>(resolve => { finish = resolve; });
  control.open = (...args) => ({ ...open(...args), desktopVersion: async () => idle.currentVersion, upgradeControl: async () => upgrade });
  const { view, client } = await openWorkspace(t, control);
  control.controlVersion = "1.0.0";
  await act(async () => client.retryNow());
  assert.match(view.querySelector(".connection-card")!.textContent!, /Upgrading control plane to v1\.2\.0…/);
  control.controlVersion = idle.currentVersion;
  await act(async () => finish());
  assert.equal(view.querySelector(".connection-card"), null);
});
