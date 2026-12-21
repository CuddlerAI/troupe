import { useCallback, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";
import { useEscapeHandler } from "./escape-stack";
import type { HealthStatus, WidgetMode, WidgetPayload } from "./generated/contract";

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

function ChartPoint({ as: Tag, label, style, children }: {
  as: "span" | "td"; label: string; style?: CSSProperties; children?: ReactNode;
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
    aria-label={label} aria-describedby={anchor ? id : undefined}
    onMouseEnter={select}
    onMouseLeave={event => {
      if (document.activeElement !== event.currentTarget) dismissPoint(event.currentTarget);
    }}
    onFocus={select} onBlur={event => dismissPoint(event.currentTarget)}>
    {children}
    {anchor && <PointTooltip anchor={anchor} id={id} label={label} />}
  </Tag>;
}

function seriesLabel(x: string, y: number, unit: Series["unit"]) {
  return `${x} · ${formatDetail(y)}${unit ? " " + unit : ""}`;
}

function Line({ series }: { series: Series }) {
  const { points, unit } = series;
  const values = points.map(point => point.y);
  const low = Math.min(0, ...values);
  const high = Math.max(0, ...values);
  const positions = points.map((point, index) => ({
    ...point,
    px: points.length === 1 ? 50 : 2 + 96 * index / (points.length - 1),
    py: 94 - 88 * (point.y - low) / (high - low || 1),
  }));
  return <div className="widget-line" data-mode="line">
    <span className="widget-scale">{formatValue(high)} {unit}</span>
    <div className="widget-line-plot" role="group" aria-label={unit || "Trend"}>
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
        <polyline fill="none" stroke="currentColor" strokeWidth="2" vectorEffect="non-scaling-stroke"
          points={positions.map(p => `${p.px},${p.py}`).join(" ")} />
        {positions.map((point, index) => <circle key={index} cx={point.px} cy={point.py} r="1.3" fill="currentColor" />)}
      </svg>
      {positions.map((point, index) => <ChartPoint as="span" key={index} label={seriesLabel(point.x, point.y, unit)}
        style={{ left: point.px + "%", top: point.py + "%" }} />)}
    </div>
    <span className="widget-axis"><span>{points[0].x}</span>{points.length > 1 && <span>{points[points.length - 1].x}</span>}</span>
  </div>;
}

function Bars({ series }: { series: Series }) {
  const max = Math.max(...series.points.map(p => Math.abs(p.y))) || 1;
  return <ul className="widget-bars" data-mode="bar">
    {series.points.map(({ x, y }, index) => <li key={index}>
      <ChartPoint as="span" label={seriesLabel(x, y, series.unit)}>
        <span>{x}</span><i><b style={{ width: `${Math.abs(y) * 100 / max}%` }} /></i><strong>{formatValue(y)}</strong>
      </ChartPoint>
    </li>)}
  </ul>;
}

function Heatmap({ data }: { data: NonNullable<WidgetPayload["heatmap"]> }) {
  const max = data.rows.reduce((peak, row) => Math.max(peak, ...row.vals), 1);
  return <table className="widget-table widget-heatmap" data-mode="heatmap">
    <thead><tr><th scope="col">Module</th>{data.cols.map((col, i) => <th key={i} scope="col" title={col}>{col}</th>)}</tr></thead>
    <tbody>{data.rows.map(({ name, vals }, row) => <tr key={row}>
      <th scope="row" title={name}>{name}</th>{vals.map((value, col) => <ChartPoint as="td" key={col} label={`${name} · ${data.cols[col]} · ${value}`}>
        <span style={{ backgroundColor: `rgb(255 255 255 / ${0.05 + 0.54 * value / max})` }}>{value}</span>
      </ChartPoint>)}
    </tr>)}</tbody>
  </table>;
}

function renderWidgetChart(mode: WidgetMode, payload?: WidgetPayload) {
  if (mode === "progress" && payload?.progress?.items.length) return <Progress data={payload.progress} fallbackTone={payload.status} />;
  if (mode === "line" && payload?.series?.points.length) return <Line series={payload.series} />;
  if (mode === "bar" && payload?.series?.points.length) return <Bars series={payload.series} />;
  if (mode === "heatmap" && payload?.heatmap?.rows.length) return <Heatmap data={payload.heatmap} />;
  if (mode === "table" && payload?.table?.rows.length) return <table className="widget-table" data-mode="table">
    <thead><tr>{payload.table.columns.map((col, i) => <th scope="col" key={i}>{col}</th>)}</tr></thead>
    <tbody>{payload.table.rows.map((row, i) => <tr key={i}>
      {row.map((cell, j) => <td key={j} title={cell}>{cell}</td>)}
    </tr>)}</tbody>
  </table>;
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
