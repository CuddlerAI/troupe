import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { sessionScenario } from "./session-scenario";
import { ArchiveSummaryBar, formatArchiveFilePaths, sortArchiveFiles } from "../src/archive-record";
import type { ArchiveFile, ArchiveRecord } from "../src/generated/contract";

const file = (path: string): ArchiveFile => ({ id: path, path, byteSize: "7", copied: true });

test("archive paths retain the location inside each session, including when an external file is listed", () => {
  const root = "/home/user/.local/share/troupe/runs/fe756bab0bd53ed3/project/4f979addeff6f1e98f87e278a1b430ba";
  const files = [file(root + "/spec.md"), file(root + "/panes/rd/result.md"), file("/shared/release.md")];
  assert.deepEqual([...formatArchiveFilePaths(files).values()], ["spec.md", "panes/rd/result.md", "/shared/release.md"]);
});

test("legacy archive file paths drop a shared directory of at least two components", () => {
  const files = [file("/runs/1/result.md"), file("/runs/1/panes/reviewer/result.md")];
  assert.deepEqual([...formatArchiveFilePaths(files).values()], ["result.md", "panes/reviewer/result.md"]);
  const separate = [file("/runs/1/result.md"), file("/runs/11/result.md")];
  assert.deepEqual([...formatArchiveFilePaths(separate).values()], separate.map(item => item.path));
  assert.equal(formatArchiveFilePaths([]).size, 0);
});

test("a single long archive path shows its trailing directory and file or just its filename", () => {
  const prefix = "/data/" + "tenant/".repeat(14);
  for (const [path, expected] of [
    [prefix + "reports/result.md", "reports/result.md"],
    [prefix + "x".repeat(70) + "/result.md", "result.md"],
    ["/work/short.md", "/work/short.md"],
  ]) {
    assert.equal(formatArchiveFilePaths([file(path)]).get(path), expected);
  }
});

test("archive file sorting places task documents, then pane and manager artifacts, then role handbooks in stable order", () => {
  const root = "/home/manager/troupe/runs/0123456789abcdef/project/123456789abcdef0/";
  const input = ["panes/qa/role.md", "manager/result.md", "delivery-summary.md", "panes/rd/result.md", "spec.md", "manager/role.md"];
  const files = input.map(path => file(root + path));
  assert.deepEqual(sortArchiveFiles(files).map(item => item.path.slice(root.length)), [
    "delivery-summary.md", "spec.md", "manager/result.md", "panes/rd/result.md", "panes/qa/role.md", "manager/role.md",
  ]);
  assert.deepEqual(files.map(item => item.path.slice(root.length)), input);
});

test("sorting legacy archives ignores a parent directory named manager", () => {
  const root = "/home/manager/project/";
  const files = ["panes/rd/report.md", "manager/report.md", "delivery-summary.md"].map(path => file(root + path));
  assert.deepEqual(sortArchiveFiles(files).map(item => item.path.slice(root.length)), [
    "delivery-summary.md", "panes/rd/report.md", "manager/report.md",
  ]);
});

test("a mixed archive shortens long external paths and preserves the session-relative hierarchy", () => {
  const root = "/home/user/troupe/runs/fe756bab0bd53ed3/project/4f979addeff6f1e98f87e278a1b430ba/";
  const sessionArtifact = "panes/rd/" + "exports/".repeat(8) + "result.md";
  const external = "/shared/" + "department/".repeat(7);
  const files = [file(root + sessionArtifact), file(external + "reports/output.md"), file(external + "x".repeat(65) + "/other.md")];
  assert.deepEqual([...formatArchiveFilePaths(files).values()], [sessionArtifact, "reports/output.md", "other.md"],
    "Keep the session suffix and shorten each external label longer than 64 characters to its final directory and filename, or just the filename.");
});

test("long legacy labels shorten after removing the shared prefix and sort using the unshortened hierarchy", () => {
  const root = "/home/manager/" + "project/".repeat(8);
  const pane = file(root + "panes/rd/" + "artifacts/".repeat(6) + "reports/pane.md");
  const manager = file(root + "manager/" + "release/".repeat(8) + "reports/manager.md");
  const release = file(root + "documents/v2/delivery.md");
  const files = [pane, manager, release];
  assert.deepEqual([...formatArchiveFilePaths(files).values()], ["reports/pane.md", "reports/manager.md", "documents/v2/delivery.md"],
    "Remove the common directory before applying the 64-character label limit.");
  assert.deepEqual(sortArchiveFiles(files), [release, pane, manager],
    "Use the session-relative or prefix-stripped directory for ordering so shortening labels cannot move pane and manager artifacts into the top-level group.");
});

test("the archive summary shows the local archive time after the outcome, with a frozen-board fallback", () => {
  const session = sessionScenario().update({ phase: "archived" });
  const archivedAt = new Date(2026, 11, 17, 15, 47).toISOString();
  const boardSummary = { archivedAt: new Date(2026, 11, 16, 7, 9).toISOString(), finalRev: "1", eventsPruned: false,
    roleFinalStates: [], keyMilestones: [], summary: { doneCount: 0, totalCount: 0, latestTitle: "Archived" } };
  const render = (time: Partial<ArchiveRecord>) => renderToStaticMarkup(createElement(ArchiveSummaryBar, {
    session, archiveSplitOpen: false, onToggle() {},
    record: { sessionId: session.id, outcome: "merged", pending: [], leftovers: [], files: [], prs: [], screens: [], summary: [], ...time },
  }));
  const html = render({ archivedAt, boardSummary });
  assert.match(html, /Archive · Merged<\/strong>.*<svg .*<time .*?>Dec 17, 2026, 15:47<\/time>/);
  assert.ok(html.includes(archivedAt));
  assert.match(render({ boardSummary }), /Dec 16, 2026, 07:09/);
  assert.doesNotMatch(render({}), /<time/);
});
