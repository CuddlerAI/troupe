import { useCallback, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";
import { useEscapeHandler } from "./escape-stack";
import type { HealthStatus, WidgetKpi, WidgetMode, WidgetPayload } from "./generated/contract";

type Series = NonNullable<WidgetPayload["series"]>;
type ProgressData = NonNullable<WidgetPayload["progress"]>;

const formatValue = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2, useGrouping: false }).format;

const formatDetail = new Intl.NumberFormat("en-US", { maximumFractionDigits: 4, useGrouping: false }).format;

function Progress({ data, fallbackTone }: { data: ProgressData; fallbackTone: HealthStatus }) {
  return <ul className="widget-progress" data-mode="progress">
    {data.items.map(({ label, cur, max, tone }, index) => {
      const resolved = tone ?? fallbackTone;
      const ratio = max > 0 ? Math.max(0, Math.min(1, cur / max)) : cur > 0 ? 1 : 0;
      const pct = Math.round(ratio * 100);
      const count = `${formatValue(cur)}/${formatValue(max)}`;
      return <li key={index} className="widget-progress-item" data-tone={resolved} title={`${label} · ${count}`}>
        <div className="widget-progress-row">
          <span className="widget-progress-label">{label}</span>
          <strong className="widget-progress-count mono">{count}</strong>
        </div>
        <div className="widget-progress-track" role="progressbar" aria-label={label}
          aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct} aria-valuetext={count}>
          <span className="widget-progress-fill" style={{ width: `${pct}%` }} />
        </div>
      </li>;
    })}
  </ul>;
}

let selectedPoint: { anchor: Element; clear(): void } | null = null;

function dismissPoint(anchor: Element) {
  if (selectedPoint?.anchor !== anchor) return;
  selectedPoint.clear();
  selectedPoint = null;
}

function visiblePoint(anchor: Element, safeTop: number) {
  const point = anchor.getBoundingClientRect();
  let left = Math.max(0, point.left), right = Math.min(window.innerWidth, point.right);
  let top = Math.max(safeTop, point.top), bottom = Math.min(window.innerHeight, point.bottom);
  for (let parent = anchor.parentElement; parent; parent = parent.parentElement) {
    const style = window.getComputedStyle(parent);
    const clipX = /^(auto|scroll|hidden|clip|overlay)$/.test(style.overflowX || style.overflow);
    const clipY = /^(auto|scroll|hidden|clip|overlay)$/.test(style.overflowY || style.overflow);
    if (!clipX && !clipY) continue;
    const bounds = parent.getBoundingClientRect();
    if (clipX) {
      left = Math.max(left, bounds.left);
      right = Math.min(right, bounds.right);
    }
    if (clipY) {
      top = Math.max(top, bounds.top);
      bottom = Math.min(bottom, bounds.bottom);
    }
  }
  return bottom > top && right > left ? { left, right, top, bottom } : null;
}

function PointTooltip({ anchor, label, id }: { anchor: Element; label: string; id: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useEscapeHandler(true, () => dismissPoint(anchor));
  useLayoutEffect(() => {
    const tip = ref.current!;
    const header = anchor.closest(".project-home")?.querySelector(".home-header");
    const cardHeader = anchor.closest(".widget-card")?.querySelector(":scope > header");
    const dismiss = () => dismissPoint(anchor);
    function place() {
      const gap = 8;
      const safeTop = Math.max(44, header?.getBoundingClientRect().bottom ?? 0, cardHeader?.getBoundingClientRect().bottom ?? 0);
      const rect = visiblePoint(anchor, safeTop);
      if (!rect || window.innerHeight - safeTop <= gap * 2) {
        dismiss();
        return;
      }
      tip.style.setProperty("--tooltip-height", (window.innerHeight - safeTop - gap * 2) + "px");
      const { width, height } = tip.getBoundingClientRect();
      const centered = (rect.left + rect.right - width) / 2;
      const above = rect.top - gap - height;
      const fitsAbove = above >= safeTop + gap;
      tip.style.left = Math.max(gap, Math.min(centered, window.innerWidth - width - gap)) + "px";
      tip.style.top = Math.max(safeTop + gap, Math.min(fitsAbove ? above : rect.bottom + gap, window.innerHeight - height - gap)) + "px";
    }
    place();
    const observer = new window.ResizeObserver(place);
    observer.observe(anchor);
    observer.observe(tip);
    if (header) observer.observe(header);
    if (cardHeader) observer.observe(cardHeader);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    window.addEventListener("blur", dismiss);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      window.removeEventListener("blur", dismiss);
    };
  }, [anchor]);
  return createPortal(<div role="tooltip" className="widget-tooltip" id={id} ref={ref}>{label}</div>, document.body);
}

function ChartPoint({ as: Tag, label, tone, style, children }: {
  as: "span" | "td"; label: string; tone?: HealthStatus | null; style?: CSSProperties; children?: ReactNode;
}) {
  const id = useId();
  const [anchor, setAnchor] = useState<Element | null>(null);
  const pointRef = useCallback((point: Element | null) => () => {
    if (selectedPoint?.anchor === point) selectedPoint = null;
  }, []);
  function select(event: SyntheticEvent<Element>) {
    const point = event.currentTarget;
    if (selectedPoint?.anchor === point) return;
    selectedPoint?.clear();
    selectedPoint = { anchor: point, clear: () => setAnchor(null) };
    setAnchor(point);
  }
  return <Tag className="widget-point" ref={pointRef} tabIndex={0} style={style} role={Tag === "span" ? "img" : undefined}
    data-tone={tone} aria-label={label} aria-describedby={anchor ? id : undefined}
    onMouseEnter={select}
    onMouseLeave={event => {
      if (document.activeElement !== event.currentTarget) dismissPoint(event.currentTarget);
    }}
    onFocus={select} onBlur={event => dismissPoint(event.currentTarget)}>
    {children}
    {anchor && <PointTooltip anchor={anchor} id={id} label={label} />}
  </Tag>;
}

function seriesLabel({ x, y, detail, stack }: Series["points"][number], { unit, stackLabel }: Series) {
  if (detail) return detail;
  const value = (n: number) => formatDetail(n) + (unit ? " " + unit : "");
  return `${x} · ${value(y)}` + (stack == null ? "" : ` · ${stackLabel ?? "Stack"} ${value(stack)}`);
}

function Metrics({ kpi, badge, standalone }: { kpi: WidgetKpi; badge?: string | null; standalone?: boolean }) {
  const queue = kpi.secondarySub?.match(/ · queue avg (.+)$/)?.[1];
  return <div className="widget-metrics" data-mode={standalone ? "kpi" : undefined}>
    <div>
      {kpi.label && <span className="widget-metric-label">{kpi.label}</span>}
      <div className="widget-metric-value">
        <strong className="mono">{kpi.headline}</strong>
        {badge && <span className="widget-sample">{standalone ? badge : badge.replace(/ passed$/, "")}</span>}
      </div>
      {!kpi.secondaryHeadline && kpi.sub && <span>{kpi.sub}</span>}
    </div>
    {kpi.secondaryHeadline && <div>
      {kpi.secondaryLabel && <span className="widget-metric-label">{kpi.secondaryLabel}</span>}
      <div className="widget-metric-value">
        <strong className="mono">{kpi.secondaryHeadline}</strong>
        <span className="widget-metric-compact">{queue ? "Q " + queue : kpi.secondaryLabel}</span>
      </div>
      {kpi.secondarySub && <span className="widget-metric-sub">{kpi.secondarySub}</span>}
    </div>}
  </div>;
}

function Axis({ points, compact }: { points: Series["points"]; compact?: boolean }) {
  function tick(x: string) {
    return compact && /^\d+$/.test(x) ? <span title={x}>#{x.slice(-4)}</span> : <span>{x}</span>;
  }
  return <span className="widget-axis">{tick(points[0].x)}{points.length > 1 && tick(points[points.length - 1].x)}</span>;
}

function Line({ series, dual }: { series: Series; dual: boolean }) {
  const { points, unit } = series;
  const values = points.map(point => point.y);
  const low = Math.min(0, ...values);
  const high = Math.max(0, ...values);
  const step = 96 / Math.max(1, points.length - 1);
  const positions = points.map((point, index) => ({
    ...point,
    px: points.length === 1 ? 50 : 2 + step * index,
    py: 94 - 88 * (point.y - low) / (high - low || 1),
  }));
  return <div className="widget-line" data-mode="line">
    <span className="widget-scale">{formatValue(high)} {unit}</span>
    <div className="widget-line-plot" role="group" aria-label={unit || "Trend"}>
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
        <polyline fill="none" stroke="currentColor" strokeWidth="2" vectorEffect="non-scaling-stroke"
          points={positions.map(p => `${p.px},${p.py}`).join(" ")} />
        {!dual && positions.map((point, index) => <circle key={index} cx={point.px} cy={point.py} r="1.3" fill="currentColor" />)}
      </svg>
      {positions.map((point, index) => <ChartPoint as="span" key={index} label={seriesLabel(point, series)} tone={point.tone}
        style={{ left: point.px + "%", top: point.py + "%", width: dual ? `min(16px, ${step}%)` : undefined }} />)}
    </div>
    <Axis points={points} compact={dual} />
  </div>;
}

function Bars({ series }: { series: Series }) {
  const max = Math.max(...series.points.map(p => Math.abs(p.y))) || 1;
  return <ul className="widget-bars" data-mode="bar">
    {series.points.map((point, index) => <li key={index}>
      <ChartPoint as="span" label={seriesLabel(point, series)}>
        <span>{point.x}</span><i><b style={{ width: `${Math.abs(point.y) * 100 / max}%` }} /></i><strong>{formatValue(point.y)}</strong>
      </ChartPoint>
    </li>)}
  </ul>;
}

function StackedBars({ series }: { series: Series }) {
  const { points, stackLabel } = series;
  const peak = Math.max(...points.map(p => Math.abs(p.y)));
  const total = Math.max(...points.map(p => Math.abs(p.y) + (p.stack ?? 0)));
  const scale = Math.min(total, peak * 2.5 || total) || 1;
  return <div className="widget-matrix" data-mode="bar">
    <div className="widget-legend">
      <span data-tone="ok">Pass</span><span data-tone="error">Fail</span>
      {stackLabel && <span data-tone="warn">{stackLabel}</span>}
    </div>
    <div className="widget-stacks" role="group" aria-label={series.unit || "Runs"}>
      {points.map((point, index) => {
        const stack = point.stack ?? 0;
        const baseHeight = Math.min(stack > 0 ? 95 : 100, Math.max(8, Math.abs(point.y) / scale * 100));
        const stackHeight = Math.min(100 - baseHeight, Math.max(5, stack / scale * 100));
        return <ChartPoint key={index} as="span" tone={point.tone} label={seriesLabel(point, series)}>
          {stack > 0 && <span className="widget-stack" style={{ height: stackHeight + "%" }} />}
          <span className="widget-exec" style={{ height: baseHeight + "%" }} />
        </ChartPoint>;
      })}
    </div>
    <Axis points={points} compact />
  </div>;
}

function Heatmap({ data }: { data: NonNullable<WidgetPayload["heatmap"]> }) {
  const max = data.rows.reduce((peak, row) => Math.max(peak, ...row.vals), 1);
  return <table className="widget-table widget-heatmap" data-mode="heatmap">
    <thead><tr><th scope="col">Module</th>{data.cols.map((col, i) => <th key={i} scope="col" title={col}>{col}</th>)}</tr></thead>
    <tbody>{data.rows.map(({ name, vals }, row) => <tr key={row}>
      <th scope="row" title={name}>{name}</th>{vals.map((value, col) => <ChartPoint as="td" key={col} label={`${name} · ${data.cols[col]} · ${value}`}>
        <span style={{ backgroundColor: `var(--heatmap-${Math.max(1, Math.min(4, 1 + Math.round(3 * value / max)))})` }}>{value}</span>
      </ChartPoint>)}
    </tr>)}</tbody>
  </table>;
}

function renderWidgetChart(mode: WidgetMode, payload?: WidgetPayload) {
  if (mode === "progress" && payload?.progress?.items.length) return <Progress data={payload.progress} fallbackTone={payload.status} />;
  if ((mode === "line" || mode === "bar") && payload?.series?.points.length) {
    const { kpi, series, badge } = payload;
    const dual = !!kpi?.secondaryHeadline;
    if (mode === "bar" && !series.points.some(p => p.tone || (dual && p.stack != null))) return <Bars series={series} />;
    const plot = mode === "line" ? <Line series={series} dual={dual} /> : <StackedBars series={series} />;
    if (!kpi || (!dual && mode === "line")) return plot;
    return <div className="widget-combined"><Metrics kpi={kpi} badge={badge} />{plot}</div>;
  }
  if (mode === "heatmap" && payload?.heatmap?.rows.length) return <Heatmap data={payload.heatmap} />;
  if (mode === "table" && payload?.table?.rows.length) return <table className="widget-table" data-mode="table">
    <thead><tr>{payload.table.columns.map((col, i) => <th scope="col" key={i}>{col}</th>)}</tr></thead>
    <tbody>{payload.table.rows.map((row, i) => <tr key={i}>
      {row.map((cell, j) => <td key={j} title={cell}>{cell}</td>)}
    </tr>)}</tbody>
  </table>;
  if (mode === "kpi" && payload?.kpi?.secondaryHeadline) return <Metrics kpi={payload.kpi} badge={payload.badge} standalone />;
  if (mode === "kpi" && payload?.kpi) return <div className="widget-kpi" data-mode="kpi">
    <strong>{payload.kpi.headline}</strong>{payload.kpi.sub && <span>{payload.kpi.sub}</span>}
  </div>;
  return null;
}

export function WidgetChart({ mode, payload }: { mode: WidgetMode; payload?: WidgetPayload }) {
  const chart = renderWidgetChart(mode, payload);
  const footerNote = chart && payload?.note;
  const emptyMessage = payload?.note || (payload ? "No data for this view." : "No snapshot yet. Check the primary Machine and integration branch.");
  return <>
    <div className="widget-body">{chart ?? <p className="widget-empty">{emptyMessage}</p>}</div>
    {(payload?.badge || footerNote) && <footer title={[payload.badge, footerNote].filter(Boolean).join(" · ")}>
      {payload.badge && <span className="badge">{payload.badge}</span>} {footerNote}
    </footer>}
  </>;
}
