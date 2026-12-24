import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import { skillScenario } from "../skill-scenario";
import { checkEqualRowCards, checkSidebarFooter, checkUiBaseline, eachWindow, insideOf } from "./browser";

const local = "9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "5b20d6e1f93a47c8a0e4b6d2c1f8e795";
const unregistered = "Unregistered machine machine:" + other;

let activeScenario: ReturnType<typeof skillScenario>;

async function check(page: Page, size: string, out: string) {
  const step = (text: string) => console.log(size + " passed " + text);
  await page.getByRole("button", { name: "Set up later", exact: true }).click();
  await page.locator(".settings-trigger").click();
  await page.locator('aside[aria-label="Settings navigation"]').getByRole("button", { name: /^Skills/ }).click();

  const skillsPage = page.getByLabel("Settings: Skills");
  await skillsPage.waitFor();
  assert.equal(await skillsPage.locator(".admin-header").count(), 0, "Skills must not duplicate admin-header");
  assert.equal(await skillsPage.getByRole("tablist", { name: "Skills configuration steps" }).getByRole("tab").count(), 2);
  assert.ok(await skillsPage.locator(".topbar-right").getByRole("button", { name: /Preview Effective/ }).isVisible());
  assert.ok(await skillsPage.locator(".topbar-right").getByRole("button", { name: /New Profile/ }).isVisible());
  assert.ok(await skillsPage.locator(".topbar-right").getByRole("button", { name: "+ Import Pack", exact: true }).isVisible());
  assert.ok(await skillsPage.locator(".topbar-project").evaluate(el => el.scrollWidth <= el.clientWidth + 1), "Skills topbar title must not truncate");

  await checkEqualRowCards(page, ".skills-pipeline-bar", ".skills-pipe-step", size + " Skills 2-step switcher cards");
  assert.equal(await skillsPage.locator(".skill-pack .skill-grid-2").count(), 0, "All Skill Packs must start collapsed by default");
  assert.ok(await skillsPage.locator('article[aria-label="Skill Pack Shared Skill"]').getByRole("button", { name: "Select skills" }).isVisible());

  await skillsPage.locator("button.skills-guides-toggle").click();
  await checkEqualRowCards(page, ".skills-guides-panel .skill-grid-2", ".skill-item-card", size + " Built-in Troupe Guides grid");
  await skillsPage.locator("button.skills-guides-toggle").click();
  await skillsPage.locator(".scroll-pane").evaluate(el => { el.scrollTop = 0; });
  await checkSidebarFooter(page);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Skills Step 1 collapsed overflows horizontally");
  await checkUiBaseline(page, size + " Skills Step 1 collapsed");
  await page.screenshot({ path: join(out, "skill-step1-collapsed-" + size + ".png"), animations: "disabled" });
  step("Step 1 default-collapsed Packs, 2-step switcher equal-height cards, and Built-in Guides");

  await skillsPage.locator(".topbar-right").getByRole("button", { name: "+ Import Pack", exact: true }).click();
  const importDialog = page.locator('dialog[open][aria-label="Import Skill Pack"]');
  await importDialog.waitFor();
  assert.equal(await importDialog.getByRole("button", { name: "Preview", exact: true }).count(), 0, "Variant A modal must not render Preview");
  const address = importDialog.locator('input[name="address"]');
  await address.scrollIntoViewIfNeeded();
  assert.ok(await address.evaluate(node => {
    const input = node as HTMLInputElement;
    const box = input.getBoundingClientRect();
    const style = getComputedStyle(input);
    const context = document.createElement("canvas").getContext("2d")!;
    context.font = getComputedStyle(input, "::placeholder").font;
    const available = input.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    return available >= context.measureText(input.placeholder).width && box.width > 0;
  }), "Repository URL input must fit its placeholder");
  await checkUiBaseline(page, size + " Skill Pack minimal Import modal");
  await page.screenshot({ path: join(out, "skill-import-minimal-" + size + ".png"), animations: "disabled" });

  await address.fill("git@GIT.EXAMPLE:common.GIT/");
  const dupBanner = importDialog.locator(".skill-dup-banner");
  await dupBanner.waitFor();
  assert.equal(await importDialog.getByRole("button", { name: "Import Pack", exact: true }).isDisabled(), true);
  assert.ok(await dupBanner.getByRole("button", { name: "Open existing pack" }).isVisible());
  assert.ok(await dupBanner.getByRole("button", { name: "Check for updates" }).isVisible());
  const dupLayout = await importDialog.evaluate(dialogEl => {
    const dialogRect = dialogEl.getBoundingClientRect();
    const bannerRect = dialogEl.querySelector(".skill-dup-banner")!.getBoundingClientRect();
    const footRect = dialogEl.querySelector(".modal-foot")!.getBoundingClientRect();
    return {
      bannerHeight: bannerRect.height,
      footVisible: footRect.bottom <= dialogRect.bottom + 1 && footRect.bottom <= window.innerHeight + 1,
    };
  });
  assert.ok(dupLayout.bannerHeight < 200, `${size} duplicate banner must stay compact (height=${dupLayout.bannerHeight})`);
  assert.ok(dupLayout.footVisible, `${size} modal footer must stay unclipped when duplicate banner is shown`);
  await checkUiBaseline(page, size + " Skill Pack Import duplicate alert");
  await page.screenshot({ path: join(out, "skill-import-duplicate-" + size + ".png"), animations: "disabled" });

  await page.keyboard.press("Escape");
  await importDialog.waitFor({ state: "detached" });
  step("Minimal Variant A Import modal and canonical duplicate alert");

  activeScenario.setImports([
    {
      id: "skill-import:active-demo",
      name: "company-skills",
      source: { kind: "git", url: "https://github.com/org/company-skills.git" },
      stage: "scanning",
      startedAt: "2026-12-23T08:00:00Z",
    },
    {
      id: "skill-import:failed-demo",
      name: "private-internal-pack",
      source: { kind: "git", url: "https://github.com/org/private-internal-pack.git" },
      stage: "failed",
      error: "Authentication failed: repository is not accessible with the configured SSH key.",
      startedAt: "2026-12-23T07:59:00Z",
    },
  ]);
  await skillsPage.locator('article[aria-label="Importing company-skills"]').waitFor();
  await skillsPage.locator('article[aria-label="Failed import private-internal-pack"]').waitFor();
  assert.ok(await skillsPage.getByRole("tab", { name: /1\. Skill Packs/ }).getByText("1 importing").isVisible());
  const stepOpacities = await skillsPage.locator(".skill-importing-step").evaluateAll(nodes =>
    nodes.map(node => Number.parseFloat(getComputedStyle(node).opacity)),
  );
  assert.ok(stepOpacities.length === 3 && stepOpacities.every(value => value >= 0.99),
    `${size} .skill-importing-step must keep opacity 1 so contrast is verified by checkUiBaseline (got ${stepOpacities.join(", ")})`);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Importing/failed cards overflow horizontally");
  await checkUiBaseline(page, size + " Skills in-page importing and failed cards");
  await page.screenshot({ path: join(out, "skill-import-jobs-" + size + ".png"), animations: "disabled" });
  activeScenario.setImports([]);
  await skillsPage.locator('article[aria-label="Importing company-skills"]').waitFor({ state: "detached" });
  step("In-page Importing and Failed cards");

  const sharedCard = skillsPage.locator('article[aria-label="Skill Pack Shared Skill"]');
  await sharedCard.getByRole("button", { name: "Select skills" }).click();
  await sharedCard.locator(".skill-grid-2").waitFor();
  assert.ok(await sharedCard.getByText("Security audit notices").isVisible());
  assert.ok(await sharedCard.getByRole("button", { name: /Select safe/ }).isVisible());
  await checkEqualRowCards(page, 'article[aria-label="Skill Pack Shared Skill"] .skill-grid-2', ".skill-item-card", size + " Expanded Skill Pack cards grid");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Expanded Skill Pack overflows horizontally");
  await checkUiBaseline(page, size + " Skills expanded pack with audit banner and toolbar");
  await page.screenshot({ path: join(out, "skill-pack-expanded-" + size + ".png"), animations: "disabled" });
  step("Expanded PackCard with Security audit notices and Select safe toolbar");

  await skillsPage.locator('article[aria-label="Skill Pack Shared Skill"]').getByRole("button", { name: "Review update" }).click();
  const reviewDialog = page.locator('dialog[open][aria-label="Review update for Shared Skill"]');
  await reviewDialog.waitFor();
  await reviewDialog.getByText("+1 added").waitFor();
  await checkUiBaseline(page, size + " Review Update modal");
  await page.screenshot({ path: join(out, "skill-review-update-" + size + ".png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await reviewDialog.waitFor({ state: "detached" });
  step("Review Update modal with script alerts and impact summary");

  await skillsPage.locator(".topbar-right").getByRole("button", { name: /Preview Effective/ }).click();
  const effectiveDrawer = page.locator('dialog[open][aria-label="Preview Effective Skills"]');
  await effectiveDrawer.waitFor();
  await effectiveDrawer.getByText("Personal review checklist").waitFor();
  await effectiveDrawer.getByRole("tab", { name: "Codex" }).click();
  await effectiveDrawer.getByText("Codex Skill Index Budget").waitFor();
  await effectiveDrawer.getByRole("button", { name: "Show prompt preview" }).click();
  await effectiveDrawer.locator("pre.skills-codex-preview").waitFor();
  await checkUiBaseline(page, size + " Preview Effective drawer");
  await page.screenshot({ path: join(out, "skill-preview-effective-" + size + ".png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await effectiveDrawer.waitFor({ state: "detached" });
  step("Preview Effective right drawer with Codex 12k budget preview");

  await skillsPage.getByRole("tab", { name: /2\. Machines & Profiles/ }).click();
  const switchTheme = (mode: "dark" | "light") => page.evaluate(next => {
    document.documentElement.setAttribute("data-theme", next);
    document.documentElement.style.colorScheme = next;
    document.documentElement.classList.toggle("dark", next === "dark");
  }, mode);
  const prevTheme = await page.evaluate(() => (document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light") as "dark" | "light");
  const machinesPanel = skillsPage.getByLabel("Registered Machines and Sync Health");
  await machinesPanel.waitFor();
  assert.equal(await machinesPanel.locator("table").count(), 0, "All machine sync lists must start collapsed");
  assert.equal((await machinesPanel.textContent())!.includes(local), false, "Machines panel leaked control plane hc core ID");
  assert.ok((await machinesPanel.textContent())!.includes("Control plane"));
  assert.ok((await machinesPanel.textContent())!.includes(unregistered));

  const workerCard = machinesPanel.locator('article[aria-label="Machine worker"]');
  const cpCard = machinesPanel.locator('article[aria-label="Machine Control plane"]');
  await workerCard.locator("button.skills-machine-expand-btn").click();
  await cpCard.locator("button.skills-machine-expand-btn").click();
  assert.equal(await machinesPanel.locator("table").count(), 2, "Multiple machines should expand independently");

  const inside = insideOf(".skills-machine-table-wrap");
  const table = workerCard.locator("table");
  const columnsFit = await table.evaluate(el => {
    const container = el.closest(".skills-machine-table-wrap")!;
    const bounds = container.getBoundingClientRect();
    const headers = Array.from(el.querySelectorAll("th"));
    return headers.length >= 5 && headers.every(header => {
      const text = document.createRange();
      text.selectNodeContents(header);
      return text.getClientRects().length === 1;
    }) && container.scrollWidth <= container.clientWidth + 1 && Array.from(el.querySelectorAll("th, td")).every(cell => {
      const item = cell.getBoundingClientRect();
      return item.width > 0 && item.left >= bounds.left - 1 && item.right <= bounds.right + 1;
    });
  });
  assert.ok(columnsFit, "Machine sync table headers wrap or columns clip");
  const firstCell = table.locator("tbody td").first();
  await firstCell.scrollIntoViewIfNeeded();
  assert.ok(await inside(firstCell), "Sync table row clipped");
  await skillsPage.locator(".scroll-pane").evaluate(el => { el.scrollTop = 0; });
  assert.ok(await skillsPage.locator(".mp-card", { hasText: "Shared" }).isVisible());
  assert.equal(await skillsPage.locator('article[aria-label="Machine Profile Shared"] .mp-card-skills-toggle').count(), 0);

  activeScenario.control.emit({
    kind: "domainChanged",
    change: {
      operation: "upsert",
      entity: {
        resource: "machineProfile",
        value: {
          id: "machine-profile:many-skills",
          config: {
            name: "Full Stack",
            skills: [
              { packId: "skill-pack:common", skill: "review" },
              { packId: "skill-pack:common", skill: "deploy" },
              { packId: "skill-pack:plans", skill: "plan" },
              { packId: "skill-pack:plans", skill: "brief" },
              { packId: "skill-pack:common", skill: "triage" },
              { packId: "skill-pack:common", skill: "extremely-long-skill-identifier-for-ellipsis-verification" },
              { packId: "skill-pack:common", skill: "security-audit" },
              { packId: "skill-pack:common", skill: "release-notes" },
              { packId: "skill-pack:common", skill: "db-migrate" },
              { packId: "skill-pack:common", skill: "perf-trace" },
              { packId: "skill-pack:common", skill: "api-diff" },
              { packId: "skill-pack:common", skill: "incident-runbook" },
            ],
          },
        },
      },
    },
  });
  const manyCard = skillsPage.locator('article[aria-label="Machine Profile Full Stack"]');
  await manyCard.waitFor();
  assert.equal(await manyCard.locator(".mp-card-skills .badge.badge-mono").count(), 6, `${size} .mp-card-skills must default to 6 badges`);
  const manyToggle = manyCard.locator("button.mp-card-skills-toggle");
  assert.equal(await manyToggle.textContent(), "+6 more");
  assert.equal(await manyToggle.getAttribute("aria-expanded"), "false");
  const collapsedCardDiag = await manyCard.evaluate(el => {
    const badges = Array.from(el.querySelectorAll<HTMLElement>(".mp-card-skills .badge.badge-mono"));
    const badgeStylesOk = badges.every(badge => {
      const style = getComputedStyle(badge);
      return style.display !== "flex"
        && style.display !== "inline-flex"
        && style.textOverflow === "ellipsis"
        && style.overflowX === "hidden";
    });
    return {
      height: el.getBoundingClientRect().height,
      overflowsCard: el.scrollWidth > el.clientWidth + 1,
      badgeStylesOk,
    };
  });
  assert.ok(
    !collapsedCardDiag.overflowsCard && collapsedCardDiag.badgeStylesOk && collapsedCardDiag.height < 260,
    `${size} Machine Profile card must stay compact and apply non-flex ellipsis on badges: ${JSON.stringify(collapsedCardDiag)}`,
  );
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Skills Step 2 overflows horizontally");
  await checkUiBaseline(page, size + " Skills Step 2 (light)");
  await page.screenshot({ path: join(out, "skill-step2-" + size + ".png"), animations: "disabled" });
  await switchTheme("dark");
  await checkUiBaseline(page, size + " Skills Step 2 (dark)");
  await page.screenshot({ path: join(out, "skill-step2-dark-" + size + ".png"), animations: "disabled" });
  await switchTheme(prevTheme);
  if (size === "800x600") {
    await manyCard.scrollIntoViewIfNeeded();
    await checkUiBaseline(page, size + " Skills Step 2 Machine Profiles card (light)");
    await page.screenshot({ path: join(out, "skill-step2-profiles-" + size + ".png"), animations: "disabled" });
    await switchTheme("dark");
    await checkUiBaseline(page, size + " Skills Step 2 Machine Profiles card (dark)");
    await page.screenshot({ path: join(out, "skill-step2-profiles-dark-" + size + ".png"), animations: "disabled" });
    await switchTheme(prevTheme);
  }

  await manyToggle.click();
  assert.equal(await manyCard.locator(".mp-card-skills .badge.badge-mono").count(), 12);
  assert.equal(await manyToggle.textContent(), "Show less");
  assert.equal(await manyToggle.getAttribute("aria-expanded"), "true");
  const expandedHeight = await manyCard.evaluate(el => el.getBoundingClientRect().height);
  assert.ok(expandedHeight > collapsedCardDiag.height, `${size} expanded profile card height must exceed collapsed height`);
  await checkUiBaseline(page, size + " Skills Step 2 expanded profile skills (light)");
  await switchTheme("dark");
  await checkUiBaseline(page, size + " Skills Step 2 expanded profile skills (dark)");
  await switchTheme(prevTheme);

  await manyToggle.click();
  assert.equal(await manyCard.locator(".mp-card-skills .badge.badge-mono").count(), 6);
  assert.equal(await manyToggle.textContent(), "+6 more");
  assert.equal(await manyToggle.getAttribute("aria-expanded"), "false");
  await skillsPage.locator(".scroll-pane").evaluate(el => { el.scrollTop = 0; });
  activeScenario.control.emit({
    kind: "domainChanged",
    change: { operation: "delete", key: { resource: "machineProfile", id: "machine-profile:many-skills" } },
  });
  await manyCard.waitFor({ state: "detached" });
  step("Step 2 Machines & Profiles with independent expansion, inline selectors, and profile skill cap");

  activeScenario.setMachineConflicts("machine:worker", [
    { skill: "review", machineId: "machine:worker", cli: "claude", status: "conflict" },
    { skill: "review", machineId: "machine:worker", cli: "codex", status: "conflict" },
    { skill: "review", machineId: "machine:worker", cli: "agy", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "claude", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "codex", status: "conflict" },
    { skill: "deploy", machineId: "machine:worker", cli: "agy", status: "synced" },
  ]);
  await workerCard.getByRole("button", { name: "Resolve 2 conflicts" }).waitFor();
  const conflictTableFits = await table.evaluate(el => {
    const container = el.closest(".skills-machine-table-wrap")!;
    const bounds = container.getBoundingClientRect();
    const headers = Array.from(el.querySelectorAll("th"));
    return headers.length === 6 && headers.every(header => {
      const text = document.createRange();
      text.selectNodeContents(header);
      return text.getClientRects().length === 1;
    }) && container.scrollWidth <= container.clientWidth + 1 && Array.from(el.querySelectorAll("th, td")).every(cell => {
      const item = cell.getBoundingClientRect();
      return item.width > 0 && item.left >= bounds.left - 1 && item.right <= bounds.right + 1;
    });
  });
  assert.ok(conflictTableFits, `${size} Step 2 6-column conflict table clips or overflows`);
  await checkUiBaseline(page, size + " Step 2 conflict table");
  await page.screenshot({ path: join(out, "skill-step2-conflicts-" + size + ".png"), animations: "disabled" });

  const checkProfileModalBounds = async (dialog: ReturnType<typeof page.locator>, label: string) => {
    const diag = await dialog.evaluate(el => {
      const dialogRect = el.getBoundingClientRect();
      const foot = el.querySelector<HTMLElement>(".modal-foot")!;
      const footRect = foot.getBoundingClientRect();
      const saveBtn = foot.querySelector<HTMLButtonElement>('button[type="submit"]')!;
      const saveRect = saveBtn.getBoundingClientRect();
      return {
        docOverflow: document.documentElement.scrollWidth > window.innerWidth + 1,
        dialogOverflow: el.scrollWidth > el.clientWidth + 1,
        dialogBottom: dialogRect.bottom,
        viewportHeight: window.innerHeight,
        footTop: footRect.top,
        footBottom: footRect.bottom,
        saveBottom: saveRect.bottom,
        saveRight: saveRect.right,
        dialogRight: dialogRect.right,
      };
    });
    assert.ok(
      !diag.docOverflow
        && !diag.dialogOverflow
        && diag.footTop >= 0
        && diag.footBottom <= diag.dialogBottom + 1
        && diag.footBottom <= diag.viewportHeight + 1
        && diag.saveBottom <= diag.viewportHeight + 1
        && diag.saveRight <= diag.dialogRight + 1,
      `${label} overflows or clips modal-foot: ${JSON.stringify(diag)}`,
    );
  };

  const sharedProfileCard = skillsPage.locator('article[aria-label="Machine Profile Shared"]');
  await sharedProfileCard.getByRole("button", { name: "Edit" }).click();
  const editProfileDialog = page.locator('dialog[open][aria-label="Edit Machine Profile Shared"]');
  await editProfileDialog.waitFor();
  await checkProfileModalBounds(editProfileDialog, size + " Edit Machine Profile modal");
  const pillAndHeadDiag = await editProfileDialog.evaluate(el => {
    const pills = el.querySelector<HTMLElement>(".mp-pack-pills")!;
    const pillsStyle = getComputedStyle(pills);
    const headName = el.querySelector<HTMLElement>(".mp-head-name")!;
    const headStyle = getComputedStyle(headName);
    return {
      paddingTop: Number.parseFloat(pillsStyle.paddingTop),
      paddingLeft: Number.parseFloat(pillsStyle.paddingLeft),
      headDisplay: headStyle.display,
      headTextOverflow: headStyle.textOverflow,
      headOverflowX: headStyle.overflowX,
    };
  });
  assert.ok(
    pillAndHeadDiag.paddingTop >= 3
      && pillAndHeadDiag.paddingLeft >= 2
      && pillAndHeadDiag.headDisplay !== "flex"
      && pillAndHeadDiag.headDisplay !== "inline-flex"
      && pillAndHeadDiag.headTextOverflow === "ellipsis"
      && pillAndHeadDiag.headOverflowX === "hidden",
    `${size} mp-pack-pills must reserve padding for focus-visible ring and mp-head-name must not apply text-overflow on flex box: ${JSON.stringify(pillAndHeadDiag)}`,
  );
  assert.ok(await editProfileDialog.locator('[role="tablist"][aria-label="Filter by Skill Pack"]').isVisible());
  assert.ok(await editProfileDialog.locator(".mp-skill-row", { hasText: "review" }).isVisible());
  const searchInput = editProfileDialog.locator('input[aria-label="Search skills"]');
  const submitsBeforeEnter = activeScenario.control.requests.filter(
    r => r.method === "machineProfile.update" || r.method === "machineProfile.create",
  ).length;
  await searchInput.focus();
  await searchInput.fill("execution plans");
  assert.equal(await editProfileDialog.locator(".mp-skill-row").count(), 1);
  await page.keyboard.press("Enter");
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const submitsAfterEnter = activeScenario.control.requests.filter(
    r => r.method === "machineProfile.update" || r.method === "machineProfile.create",
  ).length;
  assert.ok(
    await editProfileDialog.isVisible() && submitsAfterEnter === submitsBeforeEnter,
    "Pressing Enter in MachineProfileModal search input must not submit the form",
  );
  await editProfileDialog.locator('button[aria-label="Clear search"]').click();
  await editProfileDialog.locator('[role="group"][aria-label="Filter skills"]').getByRole("button", { name: "Safe only" }).click();
  assert.equal(await editProfileDialog.locator(".mp-skill-row").count(), 3);
  await editProfileDialog.locator('[role="group"][aria-label="Filter skills"]').getByRole("button", { name: "All" }).click();
  assert.equal(await editProfileDialog.locator(".mp-skill-row").count(), 4);
  await editProfileDialog.locator(".mp-skill-row", { hasText: "plan" }).click();
  assert.ok(await editProfileDialog.locator('.mp-foot-meta .badge', { hasText: "+1" }).isVisible());
  if (size === "800x600") {
    const narrowReach = await editProfileDialog.evaluate(el => {
      const split = el.querySelector<HTMLElement>(".mp-split")!;
      const catalog = el.querySelector<HTMLElement>(".mp-catalog-scroll")!;
      const lastMachine = el.querySelector<HTMLElement>(".mp-machine-card:last-child")!;
      lastMachine.scrollIntoView({ block: "end" });
      const splitRect = split.getBoundingClientRect();
      const machineRect = lastMachine.getBoundingClientRect();
      split.scrollTop = 0;
      return {
        catalogClips: catalog.scrollHeight > catalog.clientHeight + 1,
        machineVisibleAfterScroll: machineRect.top >= splitRect.top - 1 && machineRect.bottom <= splitRect.bottom + 1,
      };
    });
    assert.ok(
      !narrowReach.catalogClips && narrowReach.machineVisibleAfterScroll,
      `${size} Edit Machine Profile narrow stacked pane clips or cannot reach machines: ${JSON.stringify(narrowReach)}`,
    );
  }
  await checkUiBaseline(page, size + " Edit Machine Profile modal (light)");
  await page.screenshot({ path: join(out, "skill-profile-edit-light-" + size + ".png"), animations: "disabled" });
  await switchTheme("dark");
  await checkProfileModalBounds(editProfileDialog, size + " Edit Machine Profile modal (dark)");
  await checkUiBaseline(page, size + " Edit Machine Profile modal (dark)");
  await page.screenshot({ path: join(out, "skill-profile-edit-dark-" + size + ".png"), animations: "disabled" });
  await switchTheme(prevTheme);
  await editProfileDialog.locator('button[aria-label="Remove plan"]').click();
  await page.keyboard.press("Escape");
  await editProfileDialog.waitFor({ state: "detached" });

  await skillsPage.locator(".topbar-right").getByRole("button", { name: /New Profile/ }).click();
  const profileDialog = page.locator('dialog[open][aria-label="New Machine Profile"]');
  await profileDialog.waitFor();
  await checkProfileModalBounds(profileDialog, size + " New Machine Profile modal");
  await checkUiBaseline(page, size + " New Machine Profile modal (light)");
  await page.screenshot({ path: join(out, "skill-profiles-modal-" + size + ".png"), animations: "disabled" });
  await switchTheme("dark");
  await checkProfileModalBounds(profileDialog, size + " New Machine Profile modal (dark)");
  await checkUiBaseline(page, size + " New Machine Profile modal (dark)");
  await page.screenshot({ path: join(out, "skill-profile-new-dark-" + size + ".png"), animations: "disabled" });
  await switchTheme(prevTheme);
  await page.keyboard.press("Escape");
  await profileDialog.waitFor({ state: "detached" });

  activeScenario.control.emit({
    kind: "domainChanged",
    change: {
      operation: "upsert",
      entity: {
        resource: "machineProfile",
        value: {
          id: "machine-profile:invalid-probe",
          config: {
            name: "Invalid Probe",
            skills: [
              { packId: "skill-pack:common", skill: "review" },
              { packId: "skill-pack:common", skill: "deploy" },
              { packId: "skill-pack:removed", skill: "ghost-a" },
              { packId: "skill-pack:removed", skill: "ghost-b" },
              { packId: "skill-pack:removed", skill: "ghost-c" },
              { packId: "skill-pack:common", skill: "notes" },
            ],
          },
        },
      },
    },
  });
  const invalidProfileCard = skillsPage.locator('article[aria-label="Machine Profile Invalid Probe"]');
  await invalidProfileCard.waitFor();
  await invalidProfileCard.getByRole("button", { name: "Edit" }).click();
  const invalidDialog = page.locator('dialog[open][aria-label="Edit Machine Profile Invalid Probe"]');
  await invalidDialog.waitFor();
  await checkProfileModalBounds(invalidDialog, size + " Edit Machine Profile with invalid selections");
  const invalidLayoutDiag = await invalidDialog.evaluate((el, isNarrow) => {
    const split = el.querySelector<HTMLElement>(".mp-split")!;
    const manifest = el.querySelector<HTMLElement>(".mp-manifest-scroll")!;
    const scroller = isNarrow ? split : manifest;
    const hint = el.querySelector<HTMLElement>(".mp-invalid-hint")!;
    const invalidItems = Array.from(el.querySelectorAll<HTMLElement>(".mp-invalid-item"));
    const lastValid = el.querySelector<HTMLElement>(".mp-manifest-group:last-of-type .mp-manifest-item:last-child")!;
    const invalidHeightsOk = invalidItems.length === 4 && invalidItems.every(item => item.getBoundingClientRect().height >= 20);
    hint.scrollIntoView({ block: "nearest" });
    const scrollerRectAfterHint = scroller.getBoundingClientRect();
    const hintRect = hint.getBoundingClientRect();
    const hintVisible = hintRect.top >= scrollerRectAfterHint.top - 1 && hintRect.bottom <= scrollerRectAfterHint.bottom + 1;
    lastValid.scrollIntoView({ block: "end" });
    const scrollerRectAfterValid = scroller.getBoundingClientRect();
    const lastValidRect = lastValid.getBoundingClientRect();
    const lastValidVisible = lastValidRect.top >= scrollerRectAfterValid.top - 1 && lastValidRect.bottom <= scrollerRectAfterValid.bottom + 1;
    scroller.scrollTop = 0;
    return {
      manifestClientHeight: manifest.clientHeight,
      invalidHeightsOk,
      hintVisible,
      lastValidVisible,
    };
  }, size === "800x600");
  assert.ok(
    invalidLayoutDiag.manifestClientHeight >= 80
      && invalidLayoutDiag.invalidHeightsOk
      && invalidLayoutDiag.hintVisible
      && invalidLayoutDiag.lastValidVisible,
    `${size} MachineProfileModal right pane clips invalid banner or crushes manifest scroll area: ${JSON.stringify(invalidLayoutDiag)}`,
  );
  await checkUiBaseline(page, size + " Edit Machine Profile with invalid selections (light)");
  await page.keyboard.press("Escape");
  await invalidDialog.waitFor({ state: "detached" });
  activeScenario.control.emit({
    kind: "domainChanged",
    change: { operation: "delete", key: { resource: "machineProfile", id: "machine-profile:invalid-probe" } },
  });
  await invalidProfileCard.waitFor({ state: "detached" });
  step("Edit & New Machine Profile Variant A two-pane workbench (light & dark)");

  await workerCard.getByRole("button", { name: "Resolve 2 conflicts" }).click();
  const resolveDialog = page.locator('dialog[open][aria-label="Resolve Skill Conflicts"]');
  await resolveDialog.waitFor();
  await resolveDialog.locator(".skill-resolve-row").first().waitFor();
  assert.equal(await resolveDialog.locator(".skill-resolve-row").count(), 2);
  await checkUiBaseline(page, size + " Resolve Skill Conflicts modal compact (light)");
  await page.screenshot({ path: join(out, "skill-conflict-modal-" + size + ".png"), animations: "disabled" });

  const reviewRow = resolveDialog.locator('.skill-resolve-row[data-skill="review"]');
  await reviewRow.getByRole("button", { name: "Details & diff" }).click();
  await reviewRow.locator(".skill-diff-box").waitFor();
  const resolveListDiag = await resolveDialog.evaluate(dialogEl => {
    const list = dialogEl.querySelector<HTMLElement>(".skill-resolve-list")!;
    return {
      scrollHeight: list.scrollHeight,
      clientHeight: list.clientHeight,
    };
  });
  assert.ok(
    resolveListDiag.scrollHeight <= resolveListDiag.clientHeight + 1,
    `${size} ResolveSkillConflictsModal .skill-resolve-list clips children vertically; add flex: none (${JSON.stringify(resolveListDiag)})`,
  );
  const diffScrollDiag = await resolveDialog.evaluate(dialogEl => {
    const body = dialogEl.querySelector<HTMLElement>(".skill-resolve-body")!;
    const diffBox = dialogEl.querySelector<HTMLElement>('.skill-resolve-row[data-skill="review"] .skill-diff-box')!;
    const lastLine = diffBox.querySelector<HTMLElement>(".skill-diff-line:last-child")!;
    diffBox.scrollIntoView({ block: "end" });
    const bodyRect = body.getBoundingClientRect();
    const diffRect = diffBox.getBoundingClientRect();
    const lastRect = lastLine.getBoundingClientRect();
    return {
      diffHeight: diffRect.height,
      lastTop: lastRect.top,
      lastBottom: lastRect.bottom,
      bodyTop: bodyRect.top,
      bodyBottom: bodyRect.bottom,
      scrollTop: body.scrollTop,
    };
  });
  assert.ok(
    diffScrollDiag.diffHeight > 40
      && diffScrollDiag.lastTop >= diffScrollDiag.bodyTop - 1
      && diffScrollDiag.lastBottom <= diffScrollDiag.bodyBottom + 1,
    `${size} ResolveSkillConflictsModal .skill-diff-box last line is clipped even after scrolling .skill-resolve-body: ${JSON.stringify(diffScrollDiag)}`,
  );
  await checkUiBaseline(page, size + " Resolve Skill Conflicts modal diff (light)");
  await page.screenshot({ path: join(out, "skill-conflict-diff-" + size + ".png"), animations: "disabled" });

  await switchTheme("dark");
  await checkUiBaseline(page, size + " Resolve Skill Conflicts modal diff (dark)");
  await page.screenshot({ path: join(out, "skill-conflict-diff-dark-" + size + ".png"), animations: "disabled" });
  await switchTheme(prevTheme);
  await resolveDialog.locator(".skill-resolve-body").evaluate(el => { el.scrollTop = 0; });

  const deployRow = resolveDialog.locator('.skill-resolve-row[data-skill="deploy"]');
  await deployRow.getByRole("radio", { name: "Keep local" }).click();
  await resolveDialog.getByRole("button", { name: "Apply", exact: true }).click();
  await resolveDialog.waitFor({ state: "detached" });
  await workerCard.locator(".skills-receipt-banner").waitFor();
  assert.ok(await workerCard.getByRole("button", { name: "Restore backup" }).isVisible());
  assert.ok(await workerCard.locator(".skills-global-tag").first().isVisible());
  assert.ok(await workerCard.locator(".sync-usingLocal").first().isVisible());
  const resolvedTableDiag = await table.evaluate(el => {
    const container = el.closest(".skills-machine-table-wrap")!;
    const bounds = container.getBoundingClientRect();
    const firstColsSingleLine = Array.from(el.querySelectorAll("tbody tr td:first-child button")).every(btn => {
      const range = document.createRange();
      range.selectNodeContents(btn);
      return range.getClientRects().length === 1;
    });
    const cellsInside = Array.from(el.querySelectorAll("th, td")).every(cell => {
      const item = cell.getBoundingClientRect();
      return item.width > 0 && item.left >= bounds.left - 1 && item.right <= bounds.right + 1;
    });
    return {
      firstColsSingleLine,
      cellsInside,
      scrollWidth: container.scrollWidth,
      clientWidth: container.clientWidth,
    };
  });
  assert.ok(
    resolvedTableDiag.firstColsSingleLine
      && resolvedTableDiag.cellsInside
      && resolvedTableDiag.scrollWidth <= resolvedTableDiag.clientWidth + 1,
    `${size} Step 2 resolved table failed fit check: ${JSON.stringify(resolvedTableDiag)}`,
  );
  await checkUiBaseline(page, size + " Step 2 resolved receipt and states (light)");
  await page.screenshot({ path: join(out, "skill-step2-resolved-" + size + ".png"), animations: "disabled" });
  await switchTheme("dark");
  await checkUiBaseline(page, size + " Step 2 resolved receipt and states (dark)");
  await switchTheme(prevTheme);
  await workerCard.getByRole("button", { name: "Restore backup" }).click();
  await workerCard.locator(".skills-receipt-banner").waitFor({ state: "detached" });
  step("Step 2 conflict resolution modal, diff viewer, dark/light contrast, receipt and Restore backup");

  activeScenario.clearPacks();
  await skillsPage.getByRole("tab", { name: /1\. Skill Packs/ }).click();
  await skillsPage.getByText("No Skill Packs imported yet").waitFor();
  await checkEqualRowCards(page, ".skills-onboarding-steps", ".skills-onboard-step", size + " 0-pack onboarding steps");
  await checkUiBaseline(page, size + " Skills 0-pack empty state");
  await page.screenshot({ path: join(out, "skill-empty-" + size + ".png"), animations: "disabled" });
  step("0-pack onboarding empty state");

  await page.locator('aside[aria-label="Settings navigation"]').getByRole("button", { name: /^Roles/ }).click();
  const rolesPage = page.getByLabel("Settings: Roles");
  await rolesPage.waitFor();
  await rolesPage.locator(".topbar-right").getByRole("button", { name: /Import Markdown/ }).click();
  const importMdDialog = page.locator('dialog[open][aria-label="Import Markdown"]');
  await importMdDialog.waitFor();
  await importMdDialog.getByLabel("Import roles and project rules").waitFor();
  assert.ok(await importMdDialog.getByRole("button", { name: "Scan Markdown" }).isVisible());
  await checkUiBaseline(page, size + " Roles Import Markdown modal");
  await page.screenshot({ path: join(out, "roles-import-markdown-" + size + ".png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await importMdDialog.waitFor({ state: "detached" });
  step("Roles Import Markdown modal");
}

eachWindow(() => {
  activeScenario = skillScenario();
  activeScenario.control.controlMachineId = "machine:" + local;
  activeScenario.syncCore(local);
  activeScenario.syncCore(other);
  return activeScenario.control;
}, check).catch(error => { console.error(error); process.exitCode = 1; });
