import assert from "node:assert/strict";
import test from "node:test";
import { archiveBucketOf, archiveTimestampOf, formatBucketArchiveTime, formatCompactArchiveTime, formatFullArchiveTime,
  groupArchivedByTimeBucket, sortArchivedSessions } from "../src/archive-time";
import type { ArchiveRecord } from "../src/generated/contract";

const now = new Date(2026, 11, 17, 15, 47);
const local = (day: number, hour = 9) => new Date(2026, 11, day, hour, 5).toISOString();

test("archive lookup prefers the top-level time and supports old board summaries", () => {
  const frozen = { archivedAt: local(1), eventsPruned: false, finalRev: "1", keyMilestones: [], roleFinalStates: [],
    summary: { doneCount: 0, totalCount: 0, latestTitle: "Archived" } };
  const record: ArchiveRecord = { sessionId: "past", boardSummary: frozen, files: [], leftovers: [], outcome: "merged",
    pending: [], prs: [], screens: [], summary: [] };
  const snapshot = { archives: [record, { ...record, sessionId: "recent", archivedAt: now.toISOString() }] };
  assert.equal(archiveTimestampOf(snapshot, "recent"), now.toISOString());
  assert.equal(archiveTimestampOf(snapshot, "past"), frozen.archivedAt);
  assert.equal(archiveTimestampOf(snapshot, "missing"), undefined);
});

test("archive ordering uses instants, then name and ID, leaving missing and invalid times last", () => {
  const dates = new Map([["z", "2026-12-17T09:30:00+08:00"], ["y", "2026-12-17T01:30:00Z"],
    ["x", "2026-12-17T01:30:00Z"], ["b", "2026-12-17T04:30:00Z"], ["a", "bad"]]);
  const sessions = ["c", "z", "a", "b", "y", "x"].map(id => ({ id, name: id === "z" ? "Alpha" : "Same" }));
  const sorted = sortArchivedSessions(sessions, dates);
  assert.deepEqual(sorted.map(s => s.id), ["b", "z", "x", "y", "a", "c"]);
  assert.equal(sessions[0].id, "c");
});

test("a single archive uses local calendar days and falls back to Older for unknown dates", () => {
  assert.equal(archiveBucketOf(local(17, 0), now), "today");
  assert.equal(archiveBucketOf(local(16, 23), now), "yesterday");
  assert.equal(archiveBucketOf(local(10), now), "week");
  assert.equal(archiveBucketOf(local(9), now), "month");
  for (const time of [local(0), "invalid", null, undefined]) assert.equal(archiveBucketOf(time, now), "older");
});

test("local calendar boundaries include day seven and omit empty buckets across month and year changes", () => {
  const dates = new Map([["ahead", local(17, 16)], ["today", local(17, 0)], ["yesterday", local(16, 23)],
    ["two", local(15)], ["seven", local(10)], ["eight", local(9)], ["prior", local(0)], ["bad", "invalid"]]);
  const sessions = [...dates.keys(), "missing"].map(id => ({ id, name: id }));
  const groups = groupArchivedByTimeBucket(sessions, dates, now);
  assert.deepEqual(groups.map(group => [group.key, group.label, group.sessions.map(s => s.id)]), [
    ["today", "Today", ["ahead", "today"]], ["yesterday", "Yesterday", ["yesterday"]],
    ["week", "Last 7 days", ["two", "seven"]], ["month", "This month", ["eight"]],
    ["older", "Older", ["prior", "bad", "missing"]],
  ]);
  const january = new Date(2027, 0, 2, 0, 1);
  const edge = new Map([["a", local(31, 23)], ["b", local(25)]]);
  const groupsInJanuary = groupArchivedByTimeBucket([{ id: "a" }, { id: "b" }], edge, january);
  assert.deepEqual(groupsInJanuary.map(group => group.key), ["week", "older"]);
  assert.equal(formatBucketArchiveTime(local(31), "week", january), "Dec 31");
});

test("calendar days stay local across daylight saving changes", t => {
  const original = process.env.TZ;
  t.after(() => { if (original === undefined) delete process.env.TZ; else process.env.TZ = original; });
  process.env.TZ = "America/New_York";
  const midnight = new Date(2026, 2, 9, 0, 5);
  const dates = new Map([["a", "2026-03-09T03:55:00Z"], ["b", "2026-03-08T04:55:00Z"]]);
  assert.deepEqual(groupArchivedByTimeBucket([{ id: "a" }, { id: "b" }], dates, midnight).map(b => b.key),
    ["yesterday", "week"]);
  assert.equal(formatFullArchiveTime(dates.get("a")), "Mar 8, 2026, 23:55");
});

test("bucket and compact dates distinguish yesterday, older years and undated records", () => {
  const lastYear = new Date(2025, 0, 31).toISOString();
  assert.equal(formatBucketArchiveTime(local(17, 0), "today", now), "00:05");
  assert.equal(formatBucketArchiveTime(local(16), "yesterday", now), "09:05");
  assert.equal(formatBucketArchiveTime(local(9), "month", now), "Dec 9");
  assert.equal(formatBucketArchiveTime(local(0), "older", now), "Nov 30");
  assert.equal(formatBucketArchiveTime(lastYear, "older", now), "2025-01");
  assert.equal(formatCompactArchiveTime(local(17), now), "09:05");
  assert.equal(formatCompactArchiveTime(local(16), now), "Yest");
  assert.equal(formatCompactArchiveTime(local(15), now), "Dec 15");
  assert.equal(formatCompactArchiveTime(lastYear, now), "2025-01");
  assert.equal(formatFullArchiveTime(now.toISOString()), "Dec 17, 2026, 15:47");
  for (const value of [undefined, null, "", "invalid"]) {
    assert.equal(formatBucketArchiveTime(value, "older", now), "No date");
    assert.equal(formatCompactArchiveTime(value, now), "No date");
    assert.equal(formatFullArchiveTime(value), "No date");
  }
});
