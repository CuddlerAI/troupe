import "./dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test, { type TestContext } from "node:test";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import type { WidgetMode, WidgetPayload } from "../src/generated/contract";
import { ciHealth } from "./ci-health";
import { WidgetChart } from "../src/widget-chart";

async function renderChart(t: TestContext, mode: WidgetMode, payload?: WidgetPayload, wrap = (chart: ReactNode) => chart) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(wrap(<WidgetChart mode={mode} payload={payload} />)));
  for (const point of host.querySelectorAll(".widget-point")) {
    t.mock.method(point, "getBoundingClientRect", () => new window.DOMRect(100, 150, 16, 16));
  }
  return host;
}

test("progress mode renders labels, cur/max counts, clamped fill widths and semantic tones", async t => {
  const payload: WidgetPayload = {
    status: "warn",
    progress: {
      items: [
        { label: "Comments", cur: 198, max: 211, tone: "ok" },
        { label: "useEffect", cur: 71, max: 71, tone: "warn" },
        { label: "cli_parsers boundary", cur: 1, max: 0, tone: "error" },
        { label: "Cleared gate", cur: 0, max: 0, tone: "ok" },
        { label: "Fallback tone", cur: 2, max: 4 },
      ],
    },
  };
  const host = await renderChart(t, "progress", payload);
  const list = host.querySelector('ul[data-mode="progress"]');
  assert.ok(list);
  const rows = [...list.querySelectorAll("li.widget-progress-item")];
  assert.equal(rows.length, 5);
  assert.equal(rows[0].getAttribute("data-tone"), "ok");
  assert.equal(rows[0].querySelector(".widget-progress-label")?.textContent, "Comments");
  assert.equal(rows[0].querySelector(".widget-progress-count")?.textContent, "198/211");
  assert.match(rows[0].querySelector(".widget-progress-fill")?.getAttribute("style") ?? "", /width:\s*94%/);
  assert.equal(rows[1].getAttribute("data-tone"), "warn");
  assert.equal(rows[1].querySelector(".widget-progress-count")?.textContent, "71/71");
  assert.match(rows[1].querySelector(".widget-progress-fill")?.getAttribute("style") ?? "", /width:\s*100%/);
  assert.equal(rows[2].getAttribute("data-tone"), "error");
  assert.equal(rows[2].querySelector(".widget-progress-count")?.textContent, "1/0");
  assert.match(rows[2].querySelector(".widget-progress-fill")?.getAttribute("style") ?? "", /width:\s*100%/);
  assert.equal(rows[2].querySelector('[role="progressbar"]')?.getAttribute("aria-valuemax"), "100");
  assert.equal(rows[2].querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow"), "100");
  assert.equal(rows[2].querySelector('[role="progressbar"]')?.getAttribute("aria-valuetext"), "1/0");
  assert.equal(rows[3].getAttribute("data-tone"), "ok");
  assert.equal(rows[3].querySelector(".widget-progress-count")?.textContent, "0/0");
  assert.match(rows[3].querySelector(".widget-progress-fill")?.getAttribute("style") ?? "", /width:\s*0%/);
  assert.equal(rows[4].getAttribute("data-tone"), "warn");
  assert.equal(rows[4].querySelector('[role="progressbar"]')?.getAttribute("aria-valuetext"), "2/4");
});

test("progress mode shows empty notice when items are missing", async t => {
  const host = await renderChart(t, "progress", { status: "neutral", progress: { items: [] } });
  assert.equal(host.querySelector('ul[data-mode="progress"]'), null);
  assert.match(host.textContent ?? "", /No data for this view/);
});

const series = { unit: "modules", points: [{ x: "First week", y: 5 / 3 }, { x: "Second week", y: 0.125 }] };
const heatmap = { cols: ["First week", "Second week"], rows: [{ name: "Full module name", vals: [0, 12] }] };

test("heatmap clamps negative values to the first color and keeps the original values", async t => {
  const host = await renderChart(t, "heatmap", { status: "ok", heatmap: {
    cols: ["Negative", "Zero", "Mid", "Max"], rows: [{ name: "Changes", vals: [-4, 0, 8, 12] }],
  } });
  const cells = [...host.querySelectorAll<HTMLElement>(".widget-heatmap td span")];
  assert.deepEqual(cells.map(cell => cell.textContent), ["-4", "0", "8", "12"]);
  assert.deepEqual(cells.map(cell => cell.style.backgroundColor),
    ["var(--heatmap-1)", "var(--heatmap-1)", "var(--heatmap-3)", "var(--heatmap-4)"]);
});

for (const { mode, payload, labels } of [
  { mode: "line", payload: { status: "ok", series }, labels: ["First week · 1.6667 modules", "Second week · 0.125 modules"] },
  { mode: "bar", payload: { status: "ok", series }, labels: ["First week · 1.6667 modules", "Second week · 0.125 modules"] },
  { mode: "heatmap", payload: { status: "ok", heatmap }, labels: ["Full module name · First week · 0", "Full module name · Second week · 12"] },
] as const) {
  test(mode + " data points expose full values on hover and focus, and dismiss on leave, blur or Escape", async t => {
    const host = await renderChart(t, mode, payload);
    const points = [...host.querySelectorAll<HTMLElement | SVGElement>('[tabindex="0"]')];
    const tooltip = () => document.querySelector('[role="tooltip"]');
    if (mode === "bar") {
      assert.ok(points.every(point => point.matches('li > [role="img"]') && !point.parentElement!.hasAttribute("aria-label")),
        "Name the graphic inside each list item");
    }
    assert.deepEqual(points.map(point => point.getAttribute("aria-label")), [...labels]);
    assert.equal(tooltip(), null);
    await act(async () => points[0].dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
    assert.equal(tooltip()?.textContent, labels[0]);
    assert.equal(tooltip()?.parentElement, document.body);
    assert.equal(points[0].getAttribute("aria-describedby"), tooltip()?.id);
    await act(async () => points[0].dispatchEvent(new window.MouseEvent("mouseout", { bubbles: true, relatedTarget: host })));
    assert.equal(tooltip(), null);
    for (const [index, point] of points.entries()) {
      await act(async () => point.focus());
      assert.equal(tooltip()?.textContent, labels[index]);
      assert.equal(document.activeElement, point);
      assert.equal(point.getAttribute("aria-describedby"), tooltip()?.id);
    }
    const escape = new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    await act(async () => points[1].dispatchEvent(escape));
    assert.equal(escape.defaultPrevented, true);
    assert.equal(tooltip(), null);
    assert.equal(points[1].hasAttribute("aria-describedby"), false);
    assert.equal(document.activeElement, points[1]);
    await act(async () => points[0].focus());
    await act(async () => points[0].blur());
    assert.equal(tooltip(), null);
  });
}

test("line charts give each marker a fixed-size, keyboard-focusable target outside the scaled SVG", async t => {
  const host = await renderChart(t, "line", { status: "ok", series });
  const styles = document.createElement("style");
  styles.textContent = readFileSync(resolve(__dirname, "../../src/project-home.css"), "utf8");
  document.head.appendChild(styles);
  t.after(() => styles.remove());
  const points = [...host.querySelectorAll<HTMLElement>('.widget-line-plot > [role="img"][tabindex="0"]')];
  assert.equal(points.length, series.points.length);
  for (const point of points) {
    const style = window.getComputedStyle(point);
    assert.ok(parseFloat(style.width) >= 16 && parseFloat(style.height) >= 16,
      "Give the marker at least 16 CSS pixels in both directions, independent of the SVG scale");
    await act(async () => point.focus());
    assert.equal(document.activeElement, point);
  }
});

test("a hovered point replaces another card's focused tooltip and window blur clears the active point", async t => {
  const first = await renderChart(t, "line", { status: "warn", series });
  const second = await renderChart(t, "heatmap", { status: "ok", heatmap });
  const focused = first.querySelector<HTMLElement>(".widget-point")!;
  const hovered = second.querySelector<HTMLElement>(".widget-point")!;
  await act(async () => focused.focus());
  const hover = () => act(async () => hovered.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  await hover();
  const tips = document.querySelectorAll('[role="tooltip"]');
  assert.equal(tips.length, 1, "Use only one tooltip across all visible Widgets");
  assert.equal(hovered.getAttribute("aria-describedby"), tips[0].id);
  assert.equal(focused.hasAttribute("aria-describedby"), false);
  await act(async () => focused.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  assert.equal(document.querySelector('[role="tooltip"]'), null);
  await hover();
  await act(async () => window.dispatchEvent(new window.Event("blur")));
  assert.equal(document.querySelector('[role="tooltip"]'), null);
  assert.equal(hovered.hasAttribute("aria-describedby"), false);
});

test("chart tooltips stay below headers and dismiss beyond a clipping ancestor or the viewport", async t => {
  const host = await renderChart(t, "bar", { status: "warn", series }, chart => <main className="project-home">
    <header className="home-header" />
    <section><article className="widget-card"><header />{chart}</article></section>
  </main>);
  const body = host.querySelector<HTMLElement>(".widget-body")!;
  const header = host.querySelector(".home-header")!;
  const cardHeader = host.querySelector(".widget-card header")!;
  const wrapper = host.querySelector("section")!;
  body.style.overflowY = "auto";
  let bodyTop = 120, cardHeaderTop = 90;
  t.mock.method(body, "getBoundingClientRect", () => new window.DOMRect(0, bodyTop, window.innerWidth, 200));
  t.mock.method(header, "getBoundingClientRect", () => new window.DOMRect(0, 0, window.innerWidth, 77));
  t.mock.method(cardHeader, "getBoundingClientRect", () => new window.DOMRect(0, cardHeaderTop, 400, 30));
  const point = host.querySelector<HTMLElement>(".widget-point")!;
  let rect = new window.DOMRect(window.innerWidth - 10, 124, 10, 16);
  t.mock.method(point, "getBoundingClientRect", () => rect);
  t.mock.method(window.HTMLElement.prototype, "getBoundingClientRect", () => new window.DOMRect(0, 0, 130, 30));
  const hover = () => act(async () => point.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  const scroll = () => act(async () => body.dispatchEvent(new window.Event("scroll")));
  const tooltip = () => document.querySelector<HTMLElement>('[role="tooltip"]');
  await hover();
  const tip = tooltip()!;
  assert.equal(tip.style.left, (window.innerWidth - 138) + "px");
  assert.equal(tip.style.top, "148px", "Flip below the point to keep the card and Project headers clear");
  rect = new window.DOMRect(0, 280, 10, 16);
  await scroll();
  assert.equal(tip.style.left, "8px");
  assert.equal(tip.style.top, "242px");
  rect = new window.DOMRect(0, 330, 10, 16);
  await scroll();
  assert.equal(tooltip(), null, "Dismiss an anchor scrolled out of its Widget while still inside the viewport");
  bodyTop = 50;
  cardHeaderTop = 20;
  rect = new window.DOMRect(0, 100, 10, 16);
  await hover();
  assert.equal(tooltip()?.style.top, "124px", "Place the tooltip below the fixed Project header even after its card header scrolls away");
  rect = new window.DOMRect(window.innerWidth + 10, 128, 10, 16);
  await scroll();
  assert.equal(tooltip(), null, "Dismiss when the anchor leaves the viewport");
  wrapper.style.overflowX = "hidden";
  t.mock.method(wrapper, "getBoundingClientRect", () => new window.DOMRect(0, 80, 200, 400));
  rect = new window.DOMRect(220, 130, 10, 16);
  await hover();
  assert.equal(tooltip(), null, "Respect horizontal clipping independently on an outer ancestor");
});

test("CI bars keep execution visible under queue spikes and expose actual waits on hover and focus", async t => {
  const points = ciHealth.series.points.map((point, i) => i ? point : {
    ...point, stack: 900, detail: "Run 51026075698 · Passed · rd/ci-health · Exec 13.1m · Queue 900.0m · Total 913.1m",
  });
  const host = await renderChart(t, "bar", { ...ciHealth, series: { ...ciHealth.series, points } });
  const bars = [...host.querySelectorAll<HTMLElement>('.widget-stacks .widget-point[tabindex="0"]')];
  assert.equal(bars.length, points.length);
  assert.deepEqual(bars.map(bar => bar.dataset.tone), points.map(point => point.tone));
  assert.deepEqual(bars.map(bar => bar.getAttribute("aria-label")), points.map(point => point.detail));
  assert.equal(bars[1].querySelector(".widget-stack"), null);
  const height = (bar: HTMLElement, selector: string) => parseFloat(bar.querySelector<HTMLElement>(selector)!.style.height);
  assert.ok(height(bars[1], ".widget-exec") > 25);
  assert.ok(height(bars[0], ".widget-stack") > 0);
  assert.ok(height(bars[0], ".widget-exec") + height(bars[0], ".widget-stack") <= 100);
  await act(async () => bars[0].dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  assert.equal(document.querySelector('[role="tooltip"]')?.textContent, points[0].detail);
  await act(async () => bars[1].focus());
  assert.equal(document.querySelector('[role="tooltip"]')?.textContent, points[1].detail);
  await act(async () => bars[1].blur());
  assert.equal(document.querySelector('[role="tooltip"]'), null);
});

test("CI bars retain failed results without a timing baseline or queue timestamps", async t => {
  const series = { unit: "minutes", points: [{ x: "7", y: 0.5, tone: "error" as const }] };
  const kpi = { label: "Pass rate", headline: "0.0%", sub: "No passed runs" };
  const host = await renderChart(t, "bar", { status: "error", kpi, series });
  assert.ok(host.querySelector('.widget-stacks [data-tone="error"]'));
  assert.match(host.textContent!, /No passed runs/);
  assert.doesNotMatch(host.textContent!, /Queue|P90/);
});

for (const mode of ["kpi", "bar", "line"] as const) {
  test("CI " + mode + " keeps both metrics and the passed-only timing summary", async t => {
    const host = await renderChart(t, mode, ciHealth);
    const summary = host.querySelector(".widget-metrics")!;
    assert.ok(summary);
    assert.deepEqual([...summary.querySelectorAll("strong")].map(el => el.textContent), ["73.1%", "14.6m"]);
    assert.match(summary.textContent!, /Pass rate/);
    assert.match(summary.textContent!, /P90 21.4m · queue avg 19.6m/);
    if (mode === "line") {
      assert.ok(host.querySelector(".widget-line polyline"));
      assert.equal(host.querySelector(".widget-line circle"), null);
      const point = host.querySelector<HTMLElement>(".widget-line .widget-point")!;
      await act(async () => point.focus());
      assert.equal(document.querySelector('[role="tooltip"]')?.textContent, ciHealth.series.points[0].detail);
    }
  });
}

test("ordinary single KPIs and series keep their original views", async t => {
  const payload = { status: "neutral", kpi: { headline: "42", sub: "Items" }, series } as const;
  for (const mode of ["kpi", "bar", "line"] as const) {
    const host = await renderChart(t, mode, payload);
    assert.equal(host.querySelector(".widget-metrics, .widget-stacks"), null);
    if (mode === "kpi") assert.equal(host.querySelector(".widget-kpi")?.textContent, "42Items");
    if (mode === "bar") assert.equal(host.querySelectorAll(".widget-bars li").length, 2);
    if (mode === "line") assert.equal(host.querySelectorAll(".widget-line circle").length, 2);
  }
});
