import assert from "node:assert/strict";
import test from "node:test";
import { formatRoleCountCompact, formatRoleStartup, roleStartupCounts } from "../src/role-startup";
import { button, click, fill, mountTemplates, openTemplateDetails } from "./org-dom";
import { skillScenario } from "./skill-scenario";

test("role startup labels distinguish on-demand and pre-started instances", () => {
  for (const [count, full, compact] of [
    [0, "On-demand", "On-demand"], [1, "Pre-start ×1", "× 1"], [3, "Pre-start ×3", "× 3"],
  ] as const) {
    assert.equal(formatRoleStartup(count), full);
    assert.equal(formatRoleCountCompact(count), compact);
  }
  assert.deepEqual(roleStartupCounts(0), [0, 1, 2, 3, 4, 5]);
  assert.deepEqual(roleStartupCounts(8), [0, 1, 2, 3, 4, 5, 8]);
});

test("new template and newly selected roles save on demand", async t => {
  const { control } = skillScenario();
  control.handle("team.create", input => ({ id: "team:new", ...input }));
  const view = await mountTemplates(t, control);
  await click(button(view, "New team template"));
  const form = view.querySelector("form")!;
  const counts = () => [...form.querySelectorAll<HTMLSelectElement>(".count-select")];
  assert.deepEqual(counts().map(field => field.value), ["0", "0"]);
  assert.deepEqual([...counts()[0].options].map(option => option.textContent),
    ["On-demand (0)", "Pre-start ×1", "Pre-start ×2", "Pre-start ×3", "Pre-start ×4", "Pre-start ×5"]);
  assert.equal(button(form, "Set all to on-demand").disabled, true);
  await fill(counts()[0], "3");
  const firstRole = form.querySelector<HTMLButtonElement>(".role-toggle")!;
  assert.equal(firstRole.getAttribute("aria-pressed"), "true");
  await click(firstRole);
  assert.equal(firstRole.getAttribute("aria-pressed"), "false");
  await click(firstRole);
  assert.equal(firstRole.getAttribute("aria-pressed"), "true");
  assert.deepEqual(counts().map(field => field.value), ["0", "0"]);
  await fill(form.querySelector("#tpl-team-name")!, "On call");
  await click(button(form, "Save template"));
  const saved = control.requests.find(r => r.method === "team.create")?.params.input as { config: { roles: { count: number }[] } };
  assert.deepEqual(saved.config.roles.map(role => role.count), [0, 0]);
});

test("existing template counts are preserved until the editor sets all roles to on-demand", async t => {
  const { control, teams } = skillScenario();
  const [team] = teams();
  const roles = team.config.roles.map((member, i) => ({ ...member, count: i === 0 ? 8 : 1 }));
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "team", value: { ...team, config: { ...team.config, roles } },
  } } });
  const view = await mountTemplates(t, control);
  const card = () => view.querySelector<HTMLElement>(".template-team-card")!;
  const details = () => openTemplateDetails(view, "team", team.config.name);
  const counts = [...card().querySelectorAll(".template-team-tags > span")].map(tag => {
    assert.ok(tag.querySelector('svg[aria-label="Pre-start count"]'));
    return [tag.firstChild?.textContent, tag.querySelector("b")?.textContent?.trim()];
  });
  assert.deepEqual(counts, [["RD", "8"], ["Reviewer", "1"]]);
  await click(button(await details(), "Edit team"));
  assert.deepEqual([...view.querySelectorAll<HTMLSelectElement>(".count-select")].map(field => field.value), ["8", "1"]);
  await click(button(view, "Save template"));
  assert.deepEqual(teams()[0].config.roles, roles);
  await click(button(await details(), "Edit team"));
  const bulk = button(view, "Set all to on-demand");
  assert.equal(bulk.disabled, false);
  await click(bulk);
  assert.equal(bulk.disabled, true);
  assert.deepEqual(teams()[0].config.roles, roles);
  await click(button(view, "Save template"));
  assert.deepEqual(teams()[0].config.roles, roles.map(member => ({ ...member, count: 0 })));
  assert.match(card().textContent!, /2 roles.*On-demand/);
  assert.equal(card().querySelector(".template-team-tags b"), null);
  const startup = (await details()).querySelectorAll(".template-startup");
  assert.deepEqual([...startup].map(el => el.textContent), ["On-demand", "On-demand"]);
});
