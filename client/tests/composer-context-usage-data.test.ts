import assert from "node:assert/strict";
import test from "node:test";
import type { useContextUsage, UsageLimitCard } from "../src/composer-context-usage";
import { formatQuotaReset, formatTokens, readContextUsage, readQuotaLimitNotice } from "../src/composer-context-usage-data";
import type { ContextUsage, QuotaLimitNotice } from "../src/generated/contract";

type UsageInput = Parameters<typeof useContextUsage>[1];
type NoticeInput = Parameters<typeof UsageLimitCard>[0]["notice"];
type RejectedBy<Value, Input> = Value extends Input ? never : Value;

test("The usage hook and quota card accept contract telemetry and reject incompatible fields at compile time", () => {
  const usage = { usedTokens: 1, updatedAt: "2030-01-01T00:00:00Z" } satisfies ContextUsage;
  const notice = { message: "Limit reached." } satisfies QuotaLimitNotice;
  assert.equal(readContextUsage(usage satisfies UsageInput)?.used, 1);
  assert.equal(readQuotaLimitNotice(notice satisfies NoticeInput)?.summary, notice.message);
  const wrongUsage = { usedTokens: "1", updatedAt: usage.updatedAt };
  const wrongNotice = { message: 123 };
  assert.equal(readContextUsage(wrongUsage satisfies RejectedBy<typeof wrongUsage, UsageInput>), undefined);
  assert.equal(readQuotaLimitNotice(wrongNotice satisfies RejectedBy<typeof wrongNotice, NoticeInput>), undefined);
});

test("Usage parsing rounds percentages, caps overages and preserves independent token counts", () => {
  assert.deepEqual(readContextUsage({ usedTokens: 746, contextWindow: 1000, inputTokens: 720, cacheReadTokens: 0, outputTokens: 26 }), {
    used: 746, windowSize: 1000, percent: 75, breakdown: [["Input", 720], ["Cache read", 0], ["Output", 26]],
  });
  assert.equal(readContextUsage({ usedTokens: 896, contextWindow: 1000 })?.percent, 90);
  assert.equal(readContextUsage({ usedTokens: 1100, contextWindow: 1000 })?.percent, 100);
  assert.equal(readContextUsage({ usedTokens: 10, contextWindow: 1000, percent: 3.8 })?.percent, 4);
  assert.equal(readContextUsage({ usedTokens: 10, percent: 100.8 })?.percent, 100);
  assert.equal(readContextUsage({ usedTokens: 10, percent: 0 })?.percent, 0);
  assert.deepEqual([formatTokens(0), formatTokens(42_000), formatTokens(1_200_000)], ["0", "42k", "1.2M"]);
});

test("Usage parsing rejects malformed required telemetry and skips only unavailable optional values", () => {
  for (const input of [null, [], false, {}, "100", { usedTokens: "100" }, { usedTokens: -1 }, { usedTokens: NaN },
    { usedTokens: 1.5 }, { usedTokens: Infinity }, { usedTokens: Number.MAX_SAFE_INTEGER + 1 }]) {
    assert.equal(readContextUsage(input), undefined);
  }
  assert.deepEqual(readContextUsage({ usedTokens: 0, contextWindow: 0, percent: Infinity, inputTokens: [], outputTokens: -1 }), {
    used: 0, windowSize: undefined, percent: undefined, breakdown: [["Input", undefined], ["Cache read", undefined], ["Output", undefined]],
  });
  for (const percent of [null, "4", NaN, -1]) {
    assert.equal(readContextUsage({ usedTokens: 100, contextWindow: 200, percent })?.percent, 50);
  }
});

test("Quota reasons retain English text and identify the CLI or the exhausted fallback order", () => {
  const reasons = [
    ["  Rate limit reached →  retries ≥ 3 × 2.  ", "Rate limit reached → retries ≥ 3 × 2."],
    ["Claude usage limit · retry at 3 pm.", "Claude usage limit · retry at 3 pm."],
    ["Codex Ω", "Codex usage limit reached."], ["Claude Ω", "Claude usage limit reached."],
    ["All configured models have reached their usage limits.", "All configured models have reached their usage limits."],
    ["All configured models have reached their usage limits. Work will resume after the reset.", "All configured models have reached their usage limits. Work will resume after the reset."],
    ["Ω", "The current model has reached its usage limit."],
  ];
  for (const [message, expected] of reasons) assert.equal(readQuotaLimitNotice({ message })?.summary, expected);
  for (const input of [null, [], false, "quota", {}, { message: {} }]) assert.equal(readQuotaLimitNotice(input), undefined);
  for (const [window, label] of [["five_hour", "5-hour window"], ["seven_day", "7-day window"], ["primary", "Primary window"],
    ["secondary", "Secondary window"], ["Custom period", "Custom period"], ["Ω", ""], [42, ""]]) {
    assert.equal(readQuotaLimitNotice({ message: "Limit reached.", window })?.windowLabel, label);
  }
});

test("Quota resets require an ISO instant and valid calendar day before conversion to local time", () => {
  const reset = (resetsAt: unknown) => readQuotaLimitNotice({ message: "Limit reached.", resetsAt })?.reset;
  for (const invalid of [null, 12, "2030", "42", "2030-02-28", "invalid", "2030-02-28T09:00:00",
    "2030-02-31T09:00:00Z", "2030-02-29T09:00:00+08:00", "2030-04-31T09:00:00Z", "2030-13-01T00:00:00Z",
    "2030-02-28T24:00:00Z", "2030-02-28T09:00:00+25:00"]) {
    assert.equal(reset(invalid), undefined);
  }
  const instant = reset("2032-02-29T01:00:00.12345+08:00");
  assert.ok(instant);
  assert.equal(instant.toISOString(), "2032-02-28T17:00:00.123Z");
  assert.equal(formatQuotaReset(instant), new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" }).format(instant));
});
