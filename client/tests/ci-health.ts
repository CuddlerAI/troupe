const runs = [
  [13.1, 84.1], [24.1, 0], [23.8, 21.4], [21.4, 52.5], [20.4, 0], [12.4, 72.4], [12.8, 23.8],
  [16.4, 0], [11.2, 54.5], [17.1, 12.7], [14.3, 0], [16.8, 37], [11.7, 41], [13.7, 0],
  [22.4, 0], [11.6, 15.8], [11.8, 13.4], [0.5, 0], [5.9, 0], [21.4, 16.8], [18.4, 0],
  [15.4, 0], [14.6, 0], [13.5, 15.4], [15.2, 0], [5.8, 0],
];

export const ciHealth = {
  status: "error",
  badge: "19/26 passed",
  note: "Passed runs · exec med 14.6m · P90 21.4m · queue avg 19.6m (9 queued)",
  kpi: { label: "Pass rate", headline: "73.1%", sub: "14.6 min median duration",
    secondaryLabel: "Exec med", secondaryHeadline: "14.6m", secondarySub: "P90 21.4m · queue avg 19.6m" },
  series: {
    unit: "minutes", stackLabel: "Queue",
    points: runs.map(([y, stack], i) => {
      const x = String(51026075698 + i);
      const failed = [1, 2, 11, 13, 15, 16, 17].includes(i);
      const detail = `Run ${x} · ${failed ? "Failed" : "Passed"} · rd/ci-health · Exec ${y.toFixed(1)}m · Queue ${stack.toFixed(1)}m · Total ${(y + stack).toFixed(1)}m`;
      return { x, y, stack, tone: failed ? "error" as const : "ok" as const, detail };
    }),
  },
} as const;
