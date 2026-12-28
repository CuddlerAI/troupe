import { useCallback, useState } from "react";
import type { HistoryProgress } from "./domain-state";
import { Icon } from "./icons";
import { historyPageSize } from "./resume";

function bar(width: number) {
  return <i className="history-bar" key={width} style={{ width: width + "%" }} />;
}

function skeletonTurn(width: number, lines: number[]) {
  return <div className="history-turn">
    <div className="history-bubble" style={{ width: width + "%" }}>{bar(92)}{width > 50 && bar(62)}</div>
    <div className="history-meta"><i className="history-bar" />{bar(24)}{bar(6)}</div>
    <div className="history-meta"><i className="history-bar" />{bar(12)}{bar(8)}</div>
    <div className="history-copy">{lines.map(bar)}</div>
  </div>;
}

export function HistorySkeleton() {
  return <div className="history-skeleton" aria-hidden="true">
    {skeletonTurn(48, [78, 62])}
    {skeletonTurn(61, [94, 84, 43])}
  </div>;
}

export function HistoryRail({ progress }: { progress: HistoryProgress }) {
  const { status, loaded, totalEntries } = progress;
  if (status === "failed" || status === "timeout") return null;
  const complete = status === "synced";
  const total = totalEntries || undefined;
  const value = complete ? 100 : total ? Math.min(100, 100 * loaded / total) : undefined;
  const mode = complete ? " complete" : value === undefined ? " pending" : "";
  return <div className={"history-rail" + mode} role="progressbar" aria-label="History download"
    aria-hidden={complete} aria-valuemin={0} aria-valuemax={total} aria-valuenow={total ? loaded : undefined}>
    <i style={{ width: value === undefined ? undefined : value + "%" }} />
  </div>;
}

export function HistoryStatus({ progress, archived, retry }: { progress: HistoryProgress; archived: boolean; retry(): void }) {
  const { status } = progress;
  const [previous, setPrevious] = useState(status);
  const [notice, setNotice] = useState<"seen" | "shown" | "closing">();
  const synced = status === "synced";
  if (previous !== status) {
    setPrevious(status);
    setNotice(notice === "seen" && synced && !document.hidden ? "shown" : undefined);
  }
  const observeLoading = useCallback((line: HTMLDivElement | null) => {
    if (!line) return;
    const frame = window.requestAnimationFrame(() => setNotice("seen"));
    return () => window.cancelAnimationFrame(frame);
  }, []);
  const startCountdown = useCallback((line: HTMLDivElement | null) => {
    if (!line) return;
    const collapse = setTimeout(() => setNotice("closing"), 1200);
    return () => clearTimeout(collapse);
  }, []);
  if (synced && !notice) return null;
  if (status === "timeout" || status === "failed") {
    return <div className="history-line history-error" role="status">
      <Icon name="warning" />
      <span>{status === "timeout" ? "History download timed out." : "History download failed."}</span>
      <button type="button" className="btn btn-secondary btn-sm" onClick={retry}><Icon name="refresh" />Retry</button>
    </div>;
  }
  const earlier = !synced && progress.pages > 0;
  const total = progress.totalEntries;
  const pages = synced ? progress.pages : total ? Math.max(progress.pages + 1, Math.ceil(total / historyPageSize)) : undefined;
  const firstPage = progress.promoted ? "Priority" : "Latest first";
  const counter = !progress.pages ? firstPage : pages ? `${progress.pages} / ${pages} pages` : undefined;
  return <div className={notice === "closing" ? "history-line history-closing" : "history-line"}
    aria-hidden={notice === "closing"}
    onAnimationEnd={event => { if (event.animationName === "history-collapse") setNotice(undefined); }}
    ref={synced ? startCountdown : status === "loading" ? observeLoading : undefined} role="status" aria-atomic="true">
    {synced ? <Icon name="check-circle" className="history-check" /> : <Icon name="spinner" className="history-spinner" />}
    <span>{synced ? "History synced" : earlier ? "Loading earlier messages…"
      : archived ? "Loading archived history…" : "Downloading latest messages…"}</span>
    {earlier && <span className="history-compact" aria-hidden="true">{bar(100)}{bar(66)}</span>}
    {counter && (!synced || progress.loaded > 0) && <span className="history-count">{counter}</span>}
  </div>;
}
