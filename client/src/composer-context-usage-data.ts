import { isRecord } from "./is-record";

function count(value: unknown) {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

const compactNumber = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });
export const formatTokens = (tokens: number) => compactNumber.format(tokens).replace(/K$/u, "k");

export function readContextUsage(value: unknown) {
  if (!isRecord(value)) return;
  const used = count(value.usedTokens);
  if (used === undefined) return;
  const windowSize = count(value.contextWindow) || undefined;
  const reported = value.percent;
  const ratio = typeof reported === "number" && Number.isFinite(reported) && reported >= 0
    ? Math.min(100, reported) : windowSize ? Math.min(100, used / windowSize * 100) : undefined;
  const percent = ratio === undefined ? undefined : Math.round(ratio);
  const breakdown = [
    ["Input", count(value.inputTokens)], ["Cache read", count(value.cacheReadTokens)], ["Output", count(value.outputTokens)],
  ] as const;
  return { used, windowSize, percent, breakdown };
}

const windowLabels = new Map([["five_hour", "5-hour window"], ["seven_day", "7-day window"], ["primary", "Primary window"], ["secondary", "Secondary window"]]);

function englishText(value: unknown) {
  if (typeof value !== "string" || /[^\x20-\x7e\s\p{Script=Latin}\p{M}\p{P}\p{Sc}\p{Sm}]/u.test(value)) return "";
  return value.trim().replace(/\s+/gu, " ");
}

function quotaReason(message: string) {
  const english = englishText(message);
  if (english) return english;
  if (/^\s*Codex\b/iu.test(message)) return "Codex usage limit reached.";
  if (/^\s*Claude\b/iu.test(message)) return "Claude usage limit reached.";
  return "The current model has reached its usage limit.";
}

function quotaReset(value: unknown) {
  if (typeof value !== "string") return;
  const match = /^(\d{4}-\d{2}-\d{2})T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/iu.exec(value);
  if (!match) return;
  const day = new Date(match[1] + "T00:00:00Z");
  if (!Number.isFinite(day.getTime()) || day.toISOString().slice(0, 10) !== match[1]) return;
  const instant = new Date(value);
  return Number.isFinite(instant.getTime()) ? instant : undefined;
}

const resetTime = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });

export function formatQuotaReset(date: Date) {
  return resetTime.format(date);
}

export function readQuotaLimitNotice(value: unknown) {
  if (!isRecord(value) || typeof value.message !== "string") return;
  const period = englishText(value.window);
  return { summary: quotaReason(value.message), windowLabel: windowLabels.get(period) ?? period, reset: quotaReset(value.resetsAt) };
}
