import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import type { ControlProfile, ControlState, LocalStatus } from "../../src/control-profiles";
import type { Entity, Machine, Plugin, SkillPack } from "../../src/generated/contract";
import { sessionScenario } from "../session-scenario";
import { checkEqualRowCards, checkSidebarFooter, checkUiBaseline, eachWindow } from "./browser";
import { installUpdateFixture } from "./desktop-updates";

declare const window: Window & {
  controlProfiles?: {
    getState(): Promise<ControlState>;
    getLocalStatus(): Promise<LocalStatus>;
    listLocalSshHosts(): Promise<never[]>;
    listTailscalePeers(): Promise<{ status: "notInstalled" }>;
    saveProfile(): Promise<ControlState>;
    deleteProfile(): Promise<ControlState>;
    selectProfile(id: string): Promise<ControlState>;
    interactiveLogin(): { write(): void; close(): void };
  };
  showUpdate?(status: "idle" | "available" | "downloading" | "downloaded"): void;
};

function setupControlAndUpdates() {
  const profiles: ControlProfile[] = [
    { id: "lab", name: "troupe-lab", host: "dev-linux-01.internal", user: "dev" },
    { id: "stage", name: "staging-control", host: "stage-01.internal", user: "ops", proxyJump: "bastion.internal" },
  ];
  let activeId = "lab";
  const makeState = (id: string): ControlState => ({
    profiles,
    activeProfileId: id,
    override: null,
    target: profiles.find(p => p.id === id) ?? profiles[0],
    scope: id,
  });
  window.controlProfiles = {
    getState: async () => makeState(activeId),
    getLocalStatus: async () => ({
      host: "Desktop", installed: false, running: false, hcRunning: false,
      serviceManager: "launchd", serviceName: "ai.troupe.control", trpVersion: "0.14.2",
    }),
    listLocalSshHosts: async () => [],
    listTailscalePeers: async () => ({ status: "notInstalled" }),
    saveProfile: async () => makeState(activeId),
    deleteProfile: async () => makeState(activeId),
    selectProfile: async id => {
      activeId = id;
      return makeState(id);
    },
    interactiveLogin: () => ({ write() {}, close() {} }),
  };
}

function createSettingsScenario() {
  const scenario = sessionScenario();
  const { control } = scenario;
  control.controlVersion = "0.14.2";
  control.buildCommit = "abc123456789";
  const expectedTrp = "0.14.2+abc123456789.dev." + control.contractVersion.slice(7);

  const longMachineName = "build-worker-eastasia-production-inference-accelerator-02";
  const longModelName = "gpt-5.4-extended-reasoning-preview-2026-12-20-ultra-long";

  const dev: Machine = {
    id: "machine:dev",
    hcMachineId: "dev-hc-id",
    config: { name: "dev-linux-01", canSleep: false, profileId: "mp:linux" },
    address: { kind: "control" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: expectedTrp,
    trpManaged: true,
    setup: { kind: "ready" },
    toolHealth: [],
    cliHealth: [
      {
        cli: "codex",
        version: "0.39.0",
        versionStatus: "supported",
        login: "loggedIn",
        profiles: ["work", "review"],
        models: [
          { model: "gpt-5.4", levels: ["low", "medium", "high", "xhigh"] },
          { model: longModelName, levels: ["medium", "high", "xhigh"] },
        ],
      },
      {
        cli: "claude",
        version: "1.0.48",
        versionStatus: "supported",
        login: "loggedIn",
        models: [{ model: "claude-sonnet-4-6", levels: ["medium", "high", "max"] }],
      },
    ],
  };

  const gpu: Machine = {
    id: "machine:gpu",
    hcMachineId: "gpu-hc-id",
    config: { name: longMachineName, canSleep: true, profileId: null },
    address: { kind: "ssh", host: "gpu-east-02" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "0.14.1",
    trpManaged: true,
    setup: { kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: "0.14.2", currentVersion: "0.14.1" }] },
    toolHealth: [],
    cliHealth: [
      {
        cli: "claude",
        version: "1.0.32",
        versionStatus: "belowBaseline",
        login: "loggedOut",
        models: [],
      },
      {
        cli: "codex",
        version: "0.39.0",
        versionStatus: "supported",
        login: "loggedIn",
        models: [{ model: "gpt-5.4", levels: ["high", "xhigh"] }],
      },
    ],
  };

  const engPack: SkillPack = {
    id: "pack:eng",
    config: {
      name: "troupe-engineering",
      source: { kind: "git", url: "https://github.com/CuddlerAI/troupe-skills.git" },
      enabledSkills: ["tdd", "code-review"],
      lockedCommit: "8f4c21a",
    },
    availableCommit: "b91e04d",
    skills: [
      { name: "tdd", description: "", path: "skills/tdd/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
      { name: "code-review", description: "", path: "skills/code-review/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
    ],
    installations: [],
    teamIds: ["team:core"],
  };

  const linear: Plugin = {
    id: "plugin:linear",
    config: {
      name: "Linear",
      endpoint: { kind: "http", url: "https://mcp.linear.app/mcp", headerEnv: {} },
      auth: { kind: "oauth" },
      roles: { kind: "all" },
    },
    checks: [
      { machineId: "machine:dev", cli: "claude", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "agy", status: "unsupported" },
      { machineId: "machine:gpu", cli: "claude", status: "loginRequired" },
      { machineId: "machine:gpu", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:gpu", cli: "agy", status: "unsupported" },
    ],
  };

  const github: Plugin = {
    id: "plugin:github",
    config: {
      name: "GitHub",
      endpoint: { kind: "http", url: "https://api.githubcopilot.com/mcp/", headerEnv: { Authorization: "GITHUB_MCP_TOKEN" } },
      auth: {
        kind: "pat",
        envNames: ["GITHUB_MCP_TOKEN"],
        credentialFiles: [{ machineId: "machine:dev", path: "/home/dev/.config/troupe/github.env" }],
      },
      roles: { kind: "selected", roleIds: ["role:rd"] },
    },
    checks: [
      { machineId: "machine:dev", cli: "claude", status: "ready" },
      { machineId: "machine:dev", cli: "codex", status: "ready" },
      { machineId: "machine:dev", cli: "agy", status: "ready" },
      { machineId: "machine:gpu", cli: "claude", status: "missing" },
      { machineId: "machine:gpu", cli: "codex", status: "missing" },
      { machineId: "machine:gpu", cli: "agy", status: "missing" },
    ],
  };

  const notion: Plugin = {
    id: "plugin:notion",
    config: {
      name: "Notion",
      endpoint: { kind: "http", url: "https://mcp.notion.com/mcp", headerEnv: {} },
      auth: { kind: "oauth" },
      roles: { kind: "all" },
    },
    checks: [
      { machineId: "machine:dev", cli: "claude", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "agy", status: "unsupported" },
      { machineId: "machine:gpu", cli: "claude", status: "ready", loggedIn: true },
      { machineId: "machine:gpu", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:gpu", cli: "agy", status: "unsupported" },
    ],
  };

  const emit = (entity: Entity) => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  };
  emit({ resource: "machineProfile", value: { id: "mp:linux", config: { name: "Dev Linux", skills: [{ packId: "pack:eng", skill: "tdd" }] } } });
  emit({ resource: "machine", value: dev });
  emit({ resource: "machine", value: gpu });
  emit({ resource: "cliProfile", value: { id: "cli:dev-gpt", config: { name: "dev-linux-01 · gpt-5.4 · high", machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [] } } });
  emit({ resource: "cliProfile", value: { id: "cli:dev-work", config: { name: "dev-linux-01 · gpt-5.4 · high (work)", machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: ["-p", "work"] } } });
  emit({ resource: "cliProfile", value: { id: "cli:dev-long", config: { name: `dev-linux-01 · ${longModelName} · xhigh`, machineId: "machine:dev", cli: "codex", model: longModelName, reasoning: "xhigh", flags: [] } } });
  emit({ resource: "skillPack", value: engPack });
  emit({ resource: "plugin", value: linear });
  emit({ resource: "plugin", value: github });
  emit({ resource: "plugin", value: notion });
  emit({ resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "Write code", writesCode: true } } });
  emit({ resource: "team", value: { id: "team:core", projectId: null, config: { name: "Core Engineering", roles: [] } } });

  const machinesById = new Map<string, Machine>([[dev.id, dev], [gpu.id, gpu]]);
  control.handle("machine.testModel", () => ({ ok: true, latencyMs: 420, detail: null }));
  control.handle("machine.check", ({ id }) => machinesById.get(id) ?? dev);

  return {
    control,
    markAllHealthy() {
      emit({
        resource: "machine",
        value: {
          ...gpu,
          config: { ...gpu.config, profileId: "mp:linux" },
          trpVersion: expectedTrp,
          setup: { kind: "ready" },
          cliHealth: [
            { cli: "claude", version: "1.0.48", versionStatus: "supported", login: "loggedIn", models: [] },
            { cli: "codex", version: "0.39.0", versionStatus: "supported", login: "loggedIn", models: [{ model: "gpt-5.4", levels: ["high"] }] },
          ],
        },
      });
      emit({ resource: "skillPack", value: { ...engPack, availableCommit: null, config: { ...engPack.config, lockedCommit: "b91e04d" } } });
      emit({
        resource: "plugin",
        value: {
          ...linear,
          checks: [
            { machineId: "machine:dev", cli: "claude", status: "ready", loggedIn: true },
            { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true },
            { machineId: "machine:dev", cli: "agy", status: "unsupported" },
            { machineId: "machine:gpu", cli: "claude", status: "ready", loggedIn: true },
            { machineId: "machine:gpu", cli: "codex", status: "ready", loggedIn: true },
            { machineId: "machine:gpu", cli: "agy", status: "unsupported" },
          ],
        },
      });
      emit({
        resource: "plugin",
        value: {
          ...github,
          config: {
            ...github.config,
            auth: {
              kind: "pat",
              envNames: ["GITHUB_MCP_TOKEN"],
              credentialFiles: [
                { machineId: "machine:dev", path: "/home/dev/.config/troupe/github.env" },
                { machineId: "machine:gpu", path: "/home/dev/.config/troupe/github.env" },
              ],
            },
          },
          checks: [
            { machineId: "machine:dev", cli: "claude", status: "ready" },
            { machineId: "machine:dev", cli: "codex", status: "ready" },
            { machineId: "machine:dev", cli: "agy", status: "ready" },
            { machineId: "machine:gpu", cli: "claude", status: "ready" },
            { machineId: "machine:gpu", cli: "codex", status: "ready" },
            { machineId: "machine:gpu", cli: "agy", status: "ready" },
          ],
        },
      });
    },
  };
}

let activeScenario: ReturnType<typeof createSettingsScenario>;

async function check(page: Page, size: string, out: string) {
  await page.evaluate(() => window.showUpdate?.("available"));
  await page.locator(".settings-trigger").click();
  const nav = page.getByRole("complementary", { name: "Settings navigation" });
  await nav.waitFor();
  assert.equal(await nav.locator(".settings-nav-item").count(), 8);

  const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  if (size === "800x600") {
    await resize.press("Home");
    assert.equal(await nav.evaluate(el => el.getBoundingClientRect().width), 200);
  }

  assert.deepEqual((await nav.locator(".settings-nav-heading").allTextContents()).slice(-2), ["Agent Capabilities", "Interface"]);
  const appearance = nav.locator(".settings-nav-group").last().getByRole("button", { name: /^Appearance/ });
  assert.equal(await appearance.locator(".settings-nav-right").textContent(), "Auto");
  assert.ok(await appearance.locator(".settings-nav-label").evaluate(el => el.scrollWidth <= el.clientWidth),
    "Keep the Appearance label and current mode readable in a 200px sidebar");

  const overview = page.getByLabel("Settings: Overview");
  await overview.waitFor();
  assert.equal(await overview.locator(".fleet-kpi-card").count(), 4);
  assert.ok(await overview.locator(".fleet-triage-row").count() >= 4);
  const contentMaxWidth = await overview.locator(".settings-content-max").evaluate(el => getComputedStyle(el).maxWidth);
  assert.equal(contentMaxWidth, "980px", `Expected .settings-content-max to resolve to 980px, got ${contentMaxWidth}; check CSS cascade order`);
  const infraLabels = await nav.locator(".settings-nav-group").filter({ hasText: "Infrastructure" })
    .locator(".settings-nav-item .settings-nav-label").allTextContents();
  assert.deepEqual(infraLabels, ["Control Plane", "Machines & Models"], `Expected Control Plane before Machines & Models, got ${infraLabels.join(", ")}`);
  assert.equal(await nav.locator(".sidebar-foot .settings-foot-row").count(), 1);
  assert.equal(await nav.locator(".sidebar-foot button").count(), 1);
  assert.doesNotMatch((await nav.locator(".sidebar-foot").textContent()) ?? "", /Setup guide/);
  await checkSidebarFooter(page);
  await checkEqualRowCards(page, ".fleet-kpi-grid", ".fleet-kpi-card", size + " Settings Overview KPI cards (issues)");
  await checkEqualRowCards(page, ".fleet-overview-split", ".settings-surface-card", size + " Settings Overview split cards (issues)");
  await checkUiBaseline(page, size + " Settings Overview (issues)");
  await page.screenshot({ path: join(out, "settings-overview-issues-" + size + ".png"), animations: "disabled" });

  const search = nav.getByRole("combobox", { name: "Search settings" });
  await search.fill("work");
  const listbox = nav.getByRole("listbox", { name: "Search results" });
  await listbox.waitFor();
  assert.equal(await search.getAttribute("aria-expanded"), "true");
  assert.ok(await search.getAttribute("aria-controls"));
  assert.ok(await search.getAttribute("aria-activedescendant"));
  assert.ok(await listbox.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return getComputedStyle(el).getPropertyValue("-webkit-app-region") === "no-drag"
      && rect.width > 0 && rect.right <= innerWidth + 1 && rect.bottom <= innerHeight + 1;
  }), "Search popover must stay inside viewport and set no-drag");
  await checkUiBaseline(page, size + " Settings Search popover");
  await page.screenshot({ path: join(out, "settings-search-" + size + ".png"), animations: "disabled" });

  await page.keyboard.press("Escape");
  await listbox.waitFor({ state: "detached" });
  assert.equal(await nav.count(), 1, "Escape in search must not exit Settings");

  await search.fill("build-worker");
  await listbox.waitFor();
  await listbox.getByRole("option").first().click();
  const machinesPage = page.getByLabel("Settings: Machines & Models");
  await machinesPage.waitFor();
  assert.ok(await machinesPage.locator('.host-tab.machine-card[aria-selected="true"]').textContent().then(text => text?.includes("build-worker")));
  assert.ok(await machinesPage.locator(".machine-identity-card .machine-profile").isVisible());
  assert.ok(await machinesPage.locator(".topbar-right").getByRole("button", { name: "+ Add machine", exact: true }).isVisible());
  assert.ok(await machinesPage.locator(".setup-banner.setup-banner-amber svg").isVisible());
  const cardHeights = await machinesPage.locator(".machine-strip .machine-card").evaluateAll(
    nodes => nodes.map(node => Math.round(node.getBoundingClientRect().height)),
  );
  assert.ok(cardHeights.length === 2 && cardHeights.every(h => h <= 84), `Expected compact machine cards <= 84px, got ${cardHeights.join(", ")}`);
  if (size !== "800x600") {
    const singleLineToolbar = await machinesPage.locator(".machines-toolbar").evaluate(el => {
      const children = [...el.children].map(child => child.getBoundingClientRect());
      return children.length === 2 && Math.abs(children[0].top + children[0].height / 2 - (children[1].top + children[1].height / 2)) <= 8;
    });
    assert.ok(singleLineToolbar, `Expected .machines-toolbar to stay on one line at ${size}`);
  }
  await checkUiBaseline(page, size + " Settings Machines & Models");
  await page.screenshot({ path: join(out, "settings-machines-upgraded-" + size + ".png"), animations: "disabled" });

  await nav.getByRole("button", { name: /Control Plane/ }).click();
  const systemPage = page.getByLabel("Settings: Control Plane & Updates");
  await systemPage.waitFor();
  assert.equal(await systemPage.locator(".appearance-card").count(), 0, "Keep Appearance separate from Control Plane");
  assert.equal(await systemPage.locator(".settings-topbar-sub").textContent(), "Connection profiles, desktop updates & setup guide");
  assert.ok(await systemPage.getByRole("button", { name: /Copy pairing code/ }).isVisible());
  assert.ok(await systemPage.getByRole("button", { name: "Check for updates" }).isVisible());
  assert.ok(await systemPage.getByRole("button", { name: "Open Setup Guide" }).isVisible());
  await checkUiBaseline(page, size + " Settings Control Plane");
  await page.screenshot({ path: join(out, "settings-system-" + size + ".png"), animations: "disabled" });

  await search.fill("dark mode");
  await listbox.getByRole("option", { name: /Appearance/ }).click();
  const appearancePage = page.getByLabel("Settings: Appearance");
  await appearancePage.waitFor();
  assert.equal(await appearance.getAttribute("aria-current"), "page");
  assert.equal(await appearancePage.locator(".settings-surface-card").count(), 2);
  await checkUiBaseline(page, size + " Settings Appearance");
  await page.screenshot({ path: join(out, "settings-appearance-" + size + ".png"), animations: "disabled" });

  await nav.getByRole("button", { name: /Overview/ }).click();
  await overview.waitFor();
  activeScenario.markAllHealthy();
  await page.evaluate(() => window.showUpdate?.("idle"));
  await overview.getByText("Your Troupe fleet is healthy").waitFor();
  assert.ok(await nav.locator(".settings-nav-pill-green").isVisible());
  await checkEqualRowCards(page, ".fleet-kpi-grid", ".fleet-kpi-card", size + " Settings Overview KPI cards (healthy)");
  await checkEqualRowCards(page, ".fleet-overview-split", ".settings-surface-card", size + " Settings Overview split cards (healthy)");
  await checkUiBaseline(page, size + " Settings Overview (healthy)");
  await page.screenshot({ path: join(out, "settings-overview-healthy-" + size + ".png"), animations: "disabled" });

  if (size === "800x600") await resize.press("Enter");
  console.log(size + " passed Settings Overview (issues + healthy), Search popover, Machines & Models, Control Plane and Interface → Appearance");
}

eachWindow(
  () => {
    activeScenario = createSettingsScenario();
    return activeScenario.control;
  },
  check,
  async page => {
    await page.addInitScript(installUpdateFixture);
    await page.addInitScript(setupControlAndUpdates);
  },
).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
