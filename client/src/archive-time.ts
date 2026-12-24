import type { ArchiveRecord, Session, Snapshot } from "./generated/contract";

type ArchiveTime = string | null | undefined;
type ArchiveTimes = ReadonlyMap<string, ArchiveTime>;

const labels = {
  today: "Today",
  yesterday: "Yesterday",
  week: "Last 7 days",
  month: "This month",
  older: "Older",
};
export type ArchiveBucketKey = keyof typeof labels;

export function recordArchiveTime(record: ArchiveRecord) {
  return record.archivedAt ?? record.boardSummary?.archivedAt;
}

export function archiveTimestampOf(snapshot: Pick<Snapshot, "archives">, sessionId: string) {
  const record = snapshot.archives.find(item => item.sessionId === sessionId);
  return record && recordArchiveTime(record);
}

function parseTime(iso: ArchiveTime) {
  if (!iso) return undefined;
  const date = new Date(iso);
  return Number.isFinite(date.getTime()) ? date : undefined;
}

export function sortArchivedSessions<T extends Pick<Session, "id" | "name">>(sessions: readonly T[], archivedAtBySession: ArchiveTimes) {
  return sessions.map(session => ({ session, time: parseTime(archivedAtBySession.get(session.id))?.getTime() ?? -Infinity }))
    .sort((a, b) => b.time - a.time || a.session.name.localeCompare(b.session.name) || a.session.id.localeCompare(b.session.id))
    .map(item => item.session);
}

function localDay(date: Date) {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86_400_000;
}

function bucketOf(date: Date | undefined, now: Date): ArchiveBucketKey {
  if (!date) return "older";
  const days = localDay(now) - localDay(date);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days <= 7) return "week";
  if (date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth()) return "month";
  return "older";
}

export function archiveBucketOf(iso: ArchiveTime, now: Date): ArchiveBucketKey {
  return bucketOf(parseTime(iso), now);
}

export function groupArchivedByTimeBucket<T extends Pick<Session, "id">>(
  sessions: readonly T[], archivedAtBySession: ArchiveTimes, now: Date,
) {
  const buckets = new Map<ArchiveBucketKey, T[]>();
  for (const session of sessions) {
    const key = archiveBucketOf(archivedAtBySession.get(session.id), now);
    const rows = buckets.get(key);
    if (rows) rows.push(session);
    else buckets.set(key, [session]);
  }
  return Array.from(buckets, ([key, sessions]) => ({ key, label: labels[key], sessions }));
}

const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const pad = (value: number) => String(value).padStart(2, "0");
const clock = (date: Date) => `${pad(date.getHours())}:${pad(date.getMinutes())}`;
const monthDay = (date: Date) => `${months[date.getMonth()]} ${date.getDate()}`;
const calendarDate = (date: Date, now: Date) => date.getFullYear() === now.getFullYear()
  ? monthDay(date) : `${date.getFullYear()}-${pad(date.getMonth() + 1)}`;

export function formatBucketArchiveTime(iso: ArchiveTime, bucketKey: ArchiveBucketKey, now: Date) {
  const date = parseTime(iso);
  if (!date) return "No date";
  if (bucketKey === "today" || bucketKey === "yesterday") return clock(date);
  return bucketKey === "older" ? calendarDate(date, now) : monthDay(date);
}

export function formatCompactArchiveTime(iso: ArchiveTime, now: Date) {
  const date = parseTime(iso);
  if (!date) return "No date";
  const key = bucketOf(date, now);
  if (key === "today") return clock(date);
  return key === "yesterday" ? "Yest" : calendarDate(date, now);
}

export function formatFullArchiveTime(iso: ArchiveTime) {
  const date = parseTime(iso);
  return date ? `${monthDay(date)}, ${date.getFullYear()}, ${clock(date)}` : "No date";
}
