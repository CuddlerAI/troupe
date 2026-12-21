import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { Entity, PortableTeamTemplate, TeamRole } from "../../src/generated/contract";
import { FakeControl } from "../fake-control";
import { checkUiBaseline, eachWindow } from "./browser";
import { checkTeamEditor, checkTemplatePointers, checkWindowClearance, setupTemplateWindow } from "./template-dialog-layout";

const handbook = "Design handbook";
const directory = "design-system-accessibility-review";
const repoUrl = "https://git.example.org/design/" + directory + "/shared-team-templates.git";
const designerInstructions = "Review interaction and accessibility.\n\nCheck keyboard navigation and document each finding with a reproducible example.";
const absolutePath = "/workspace/" + directory + "/design-handbook.md";

function organizationControl() {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const portable: PortableTeamTemplate = {
    schemaVersion: 1, name: "Accessibility reviewers", slug: "accessibility-reviewers",
    description: "Review interaction, typography and shared design system components.",
    roleDefinitions: [{ name: "Designer", slug: "designer", instructions: "Review the screens in " + absolutePath, writesCode: false }],
    docs: ["design-handbook"], roles: [{
      roleSlug: "designer", count: 2, overrides: "Check keyboard navigation first.",
      modelPreferences: [{ cli: "codex", model: "gpt-review", reasoning: "high" }],
      skills: [{ skill: "accessibility-review", sourceUrl: "https://git.example.org/design/design-system-review-skills.git" }],
    }],
  };
  publish({ resource: "orgRegistry", value: {
    id: "org-registry:design", orgName: "Design systems", availableCommit: "b".repeat(40),
    config: { name: "Design", source: { kind: "git", url: repoUrl }, lockedCommit: "a".repeat(40) },
    lastSyncedAt: "2026-12-01T10:00:00Z", teams: [portable, { ...portable, name: "Design critique", slug: "design-critique",
      description: "Review a new design with the product team." }],
    docs: [{ slug: "design-handbook", title: handbook, content: "Start the review at " + absolutePath },
      { slug: "conventions", title: "Review conventions", content: "Record findings and assign an owner." }],
  } });
  const members = ["Designer", "Engineer", "Expert", "QA", "Reviewer", "Scribe"].map<TeamRole>((name, index) => {
    const roleId = "role:" + name.toLowerCase();
    publish({ resource: "role", value: { id: roleId, config: {
      name, instructions: name === "Designer" ? designerInstructions : "Review the design as " + name + ".",
      writesCode: name === "Engineer",
    } } });
    return { roleId, count: index === 0 ? 2 : 0, cliOrder: ["cli-profile:review"], overrides: "", skills: [] };
  });
  publish({ resource: "machine", value: {
    id: "machine:design", config: { name: "gpu-box-01", canSleep: false }, address: { kind: "ssh", host: "design" },
    hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online", cliHealth: [], toolHealth: [],
  } });
  publish({ resource: "cliProfile", value: { id: "cli-profile:review", config: {
    name: "Review profile", cli: "codex", model: "gpt-6.2-astra", reasoning: "ultra", machineId: "machine:design", flags: [],
  } } });
  publish({ resource: "team", value: { id: "team:design", config: {
    name: "Design review", roles: members,
  } } });
  publish({ resource: "team", value: { id: "team:qa", config: {
    name: "Product review", roles: members.slice(2),
  } } });
  control.handle("orgRegistry.previewPublish", () => ({
    portable, files: [{ path: "teams/design-review.json", status: "new" }, { path: "roles/designer.md", status: "modified" }],
    rulesValid: true, droppedLocalSkills: ["workstation-tools"], credentialFindings: [], hostingToolStatus: "ready",
    absolutePathFindings: [{ object: "designer", field: "instructions", line: 1, kind: "path", summary: absolutePath }],
  }));
  return control;
}

async function checkFit(area: Locator) {
  const overflow = await area.evaluate(el => {
    const panels = [el, ...el.querySelectorAll("section, article, .modal-body, .template-members, .template-drawer-body"), document.documentElement];
    return panels.filter(panel => panel.scrollWidth > panel.clientWidth + 1)
      .map(panel => panel.getAttribute("aria-label") || panel.className || panel.tagName);
  });
  assert.deepEqual(overflow, [], "Horizontal overflow in " + overflow.join(", "));
  const buttons = area.getByRole("button");
  assert.ok(await buttons.count() > 0);
  for (const button of await buttons.all()) {
    await button.scrollIntoViewIfNeeded();
    const clipped = await button.evaluate(el => new Promise<string | null>(resolve => {
      const observer = new IntersectionObserver(([entry]) => {
        observer.disconnect();
        const bounds = entry.boundingClientRect;
        const visible = entry.intersectionRect;
        const fits = bounds.width > 0 && bounds.height > 0 &&
          visible.width >= bounds.width - 1 && visible.height >= bounds.height - 1;
        resolve(fits ? null : el.getAttribute("aria-label") || el.textContent || el.tagName);
      });
      observer.observe(el);
    }));
    assert.equal(clipped, null, "Clipped button: " + clipped);
  }
}

async function checkModel(area: Locator) {
  const trigger = await area.evaluate(el => el.matches("button"));
  const selector = trigger
    ? ".combo-model-primary > .model-id, .combo-model-primary > .tier-chip, .combo-model-secondary > .combo-model-caption"
    : ".model-spec > .host-chip, .model-spec > .model-id, .model-spec > .tier-chip";
  assert.deepEqual(await area.locator(selector).allTextContents(), trigger
    ? ["gpt-6.2-astra", "ultra", "Codex · gpu-box-01"]
    : ["gpu-box-01", "gpt-6.2-astra", "ultra"]);
  if (trigger) {
    const rowGap = await area.evaluate(el => {
      const primary = el.querySelector(".combo-model-primary")!.getBoundingClientRect();
      const secondary = el.querySelector(".combo-model-secondary")!.getBoundingClientRect();
      return secondary.top - primary.bottom;
    });
    assert.ok(Math.abs(rowGap - 1) < 0.5, `Keep a 1px gap between the template model and Machine rows, measured ${rowGap}px.`);
  }
  assert.ok(await area.evaluate((el, labels) => {
    const bounds = el.getBoundingClientRect();
    return [...el.querySelectorAll(labels)].every(part => {
      const range = document.createRange();
      range.selectNodeContents(part);
      const box = range.getBoundingClientRect();
      const wrapper = part.getBoundingClientRect();
      return box.width > 0 && box.left >= Math.max(bounds.left, wrapper.left) - 1 &&
        box.right <= Math.min(bounds.right, wrapper.right) + 1 &&
        box.top >= bounds.top - 1 && box.bottom <= bounds.bottom + 1;
    });
  }, selector), "Show the complete model, tier and Machine labels inside their container.");
}

async function checkLocal(page: Page, size: string, out: string) {
  const width = page.viewportSize()!.width;
  const teamGrid = page.locator(".template-team-grid");
  const roles = page.locator(".template-role-grid");
  const viewTeam = page.getByRole("button", { name: "View team Design review" });
  const team = teamGrid.locator(".template-team-card").filter({ has: viewTeam });
  await team.waitFor();
  const designer = team.locator(".template-team-tags > span").filter({ hasText: "Designer" });
  assert.equal((await designer.locator("b").innerText()).trim(), "2");
  await designer.locator('svg[aria-label="Pre-start count"]').waitFor();
  for (const tag of await teamGrid.locator(".template-team-tags > span:has(b)").all()) {
    const { name, gap, centerOffset } = await tag.evaluate(el => {
      const name = el.firstChild;
      const icon = el.querySelector("b svg");
      if (!(name instanceof Text) || !icon) throw new Error("Render the Role name before its count icon.");
      const range = document.createRange();
      range.selectNodeContents(name);
      const textRect = range.getBoundingClientRect();
      const svgRect = icon.getBoundingClientRect();
      return {
        name: name.data,
        gap: svgRect.left - textRect.right,
        centerOffset: Math.abs((textRect.top + textRect.bottom) / 2 - (svgRect.top + svgRect.bottom) / 2),
      };
    });
    const measurement = `${size} Team tag ${name}: gap=${gap}px, center offset=${centerOffset}px`;
    assert.ok(gap >= 2 && centerOffset <= 1.5,
      measurement + ". Set display: inline-flex, align-items: center and gap: 4px on .template-team-tags > span.");
    console.log(measurement);
  }
  assert.match(await teamGrid.innerText(), /On-demand/);
  assert.ok(await team.locator(".template-team-tags").evaluate(strip => {
    const tags = [...strip.children];
    const last = tags[tags.length - 1];
    const top = tags[0].getBoundingClientRect().top;
    const oneLine = tags.every(tag => Math.abs(tag.getBoundingClientRect().top - top) < 1);
    const canScroll = strip.scrollWidth <= strip.clientWidth || ["auto", "scroll"].includes(getComputedStyle(strip).overflowX);
    strip.scrollLeft = strip.scrollWidth;
    const lastVisible = last.getBoundingClientRect().right <= strip.getBoundingClientRect().right + 1;
    strip.scrollLeft = 0;
    return oneLine && canScroll && lastVisible;
  }), "Keep the Team's Role tags on one scrollable line, including the last member.");
  assert.doesNotMatch(await team.innerText(), /gpt-6.2-astra/);
  assert.doesNotMatch(await roles.innerText(), /Review interaction/);
  const teamBoxes = await teamGrid.locator(".template-team-card").evaluateAll(cards => cards.map(card => card.getBoundingClientRect().toJSON()));
  assert.equal(teamBoxes.length, 2);
  if (width >= 1280) assert.equal(teamBoxes[0].top, teamBoxes[1].top, "Arrange Team cards in multiple columns on desktop.");
  if (width >= 1920) {
    const contentWidth = (await page.getByLabel("Settings: Templates", { exact: true }).boundingBox())!.width;
    assert.ok((await roles.boundingBox())!.width >= contentWidth - 120, "Use the available Settings width for the Role grid.");
    const columns = await roles.locator(".template-role-card").evaluateAll(cards => {
      const top = cards[0].getBoundingClientRect().top;
      return cards.filter(card => Math.abs(card.getBoundingClientRect().top - top) < 1).length;
    });
    assert.equal(columns, 4, "Show four Role cards across the first row on wide displays.");
  }
  const picker = roles.getByRole("button", { name: "Default model for Designer" });
  await checkModel(picker);
  await page.screenshot({ path: join(out, "templates-local-" + size + ".png") });
  await picker.hover();
  await checkUiBaseline(page, size + " template model hover");
  await checkFit(teamGrid);
  await checkFit(roles);

  await viewTeam.click();
  const details = page.getByRole("dialog", { name: "Design review", exact: true });
  if (size === "800x600") await checkWindowClearance(details);
  const centered = await details.evaluate(el => {
    const box = el.getBoundingClientRect();
    const topGap = parseFloat(getComputedStyle(el).getPropertyValue("--dialog-top-gap")) || 24;
    return Math.abs(box.left + box.right - innerWidth) < 3 && Math.abs(box.top + box.bottom - innerHeight - (topGap - 24)) < 3 &&
      box.width <= innerWidth && box.height <= innerHeight;
  });
  assert.ok(centered, "Center the Team details dialog within the viewport.");
  const rows = details.locator("tbody tr");
  assert.equal(await rows.count(), 6);
  const startup = rows.locator("td:nth-child(2)");
  assert.deepEqual(await startup.allTextContents(), ["Pre-start ×2", ...Array<string>(5).fill("On-demand")]);
  assert.ok(await startup.evaluateAll(cells => cells.every(cell => {
    const range = document.createRange();
    range.selectNodeContents(cell);
    return range.getClientRects().length === 1 && range.getBoundingClientRect().width <= cell.clientWidth;
  })), "Keep every Startup value on one line inside its table cell.");
  await checkModel(rows.first().locator("td").last());
  const teamActions = details.locator("footer").getByRole("button");
  assert.deepEqual(await teamActions.allTextContents(), ["Delete team", "Edit team", "Share", "Use in new project"]);
  await checkFit(details);
  await page.screenshot({ path: join(out, "templates-team-" + size + ".png") });
  if (size === "800x600") {
    await checkTeamEditor(page, details);
    console.log(size + " passed macOS title bar clearance and Team editor access-badge placement");
  } else {
    await page.keyboard.press("Escape");
  }
  await details.waitFor({ state: "hidden" });
  assert.ok(await viewTeam.evaluate(el => document.activeElement === el), "Restore focus to the Team card after closing its details or editor.");

  const roleButton = roles.getByRole("button", { name: "View role Designer" });
  await roleButton.click();
  const drawer = page.getByRole("dialog", { name: "Designer", exact: true });
  await drawer.getByText(designerInstructions, { exact: true }).waitFor();
  await checkModel(drawer.getByRole("button", { name: "Default model for Designer" }));
  assert.deepEqual(await drawer.locator("footer").getByRole("button").allTextContents(), ["Edit role", "Delete role"]);
  await checkFit(drawer);
  assert.ok(await drawer.evaluate(el => {
    const box = el.getBoundingClientRect();
    return box.left > 0 && Math.abs(box.right - innerWidth) <= 1 && box.top <= 1 && Math.abs(box.bottom - innerHeight) <= 1;
  }), "Dock the full-height Role drawer to the right of the viewport.");
  await page.screenshot({ path: join(out, "templates-role-" + size + ".png") });
  await checkTemplatePointers(page, drawer, roleButton);
  await drawer.waitFor({ state: "hidden" });
  console.log(size + " passed Team and Role cards, complete model labels, selection drags, draft preservation and nested menu dismissal");
}

async function check(page: Page, size: string, out: string) {
  await page.getByRole("button", { name: "Set up later" }).click();
  await page.locator(".settings-trigger").click();
  await page.getByRole("button", { name: /Templates/ }).click();
  await checkLocal(page, size, out);
  await page.getByRole("button", { name: "Organization", exact: true }).click();
  const organization = page.locator(".org-templates");
  const templates = organization.getByRole("region", { name: "Shared team templates" });
  const docs = organization.getByRole("region", { name: "Shared docs" });
  const template = templates.getByRole("article").filter({ has: page.getByRole("heading", { name: "Accessibility reviewers" }) });
  await docs.locator("summary").filter({ hasText: handbook }).click();
  await docs.getByRole("button", { name: "Copy" }).waitFor();
  const teamBox = (await templates.boundingBox())!;
  const docBox = (await docs.boundingBox())!;
  if (page.viewportSize()!.width >= 1280) {
    assert.ok(teamBox.x + teamBox.width <= docBox.x && Math.abs(teamBox.y - docBox.y) <= 1,
      "Align the shared Teams and documents side by side on desktop.");
  }
  await organization.getByLabel("Organization", { exact: true }).scrollIntoViewIfNeeded();
  await page.screenshot({ path: join(out, "templates-organization-" + size + ".png") });
  await template.getByRole("button", { name: "Inspect" }).click();
  await template.getByText(absolutePath, { exact: false }).first().waitFor();
  await organization.locator("summary").filter({ hasText: "Manage repositories" }).click();
  await checkFit(organization);
  console.log(size + " passed Organization repository, template details and document controls");

  await template.getByRole("button", { name: /^Import/ }).click();
  const importTeam = page.getByRole("dialog", { name: "Import team" });
  await importTeam.getByRole("radio", { name: "Create copy" }).check();
  await importTeam.getByRole("button", { name: "Designer model 1" }).click();
  await page.getByRole("option", { name: /gpt-6\.2-astra/ }).click();
  await checkFit(importTeam);
  await page.screenshot({ path: join(out, "organization-import-" + size + ".png") });
  console.log(size + " passed Import team with a name conflict and model binding controls");
  await page.keyboard.press("Escape");
  await importTeam.waitFor({ state: "hidden" });

  await page.getByRole("button", { name: "Local", exact: true }).click();
  await page.getByRole("button", { name: "View team Design review" }).click();
  await page.getByRole("dialog", { name: "Design review", exact: true }).getByRole("button", { name: /^Share/ }).click();
  const share = page.getByRole("dialog", { name: "Share to organization" });
  await share.getByText("teams/design-review.json", { exact: false }).waitFor();
  await share.getByRole("button", { name: "Re-scan preview" }).waitFor();
  await share.getByRole("button", { name: "Publish via Pull Request" }).waitFor();
  await checkFit(share);
  await page.screenshot({ path: join(out, "organization-share-" + size + ".png") });
  console.log(size + " passed Share to organization with path review and publication controls");
}

eachWindow(organizationControl, check, setupTemplateWindow, ["800x600", "1024x768", "1280x800", "1440x900", "1920x1080"])
  .catch(error => { console.error(error); process.exitCode = 1; });
