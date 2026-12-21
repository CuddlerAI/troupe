import { useState } from "react";
import { formatFullArchiveTime, recordArchiveTime } from "./archive-time";
import { useConfirmDialog } from "./confirm-dialog";
import { sessionActions } from "./session-actions";
import type { ControlClient } from "./control-client";
import type { ArchiveFile, ArchiveRecord, FileChunk, Machine, Pane, Session } from "./generated/contract";
import { Icon } from "./icons";
import { useMachineLabel } from "./machine-label";
import { useRequest } from "./use-request";

function sessionRelativePath(path: string) {
  return path.match(/\/runs\/(?:[^/]+\/)*[0-9a-f]{16,}\/(.+)$/i)?.[1];
}

function commonArchiveDirectory(files: readonly ArchiveFile[]) {
  const directories = files.map(file => file.path.split("/").slice(0, -1));
  const common = [...(directories[0] ?? [])];
  for (const directory of directories.slice(1)) {
    let shared = 0;
    while (shared < common.length && common[shared] === directory[shared]) shared++;
    common.length = shared;
  }
  return files.length > 1 && common.filter(Boolean).length >= 2 ? common.join("/") + "/" : "";
}

function shortenExternalPath(path: string) {
  if (path.length <= 64) return path;
  const tail = path.split("/").slice(-2);
  const shortPath = tail.join("/");
  return shortPath.length <= 64 ? shortPath : tail[tail.length - 1];
}

export function formatArchiveFilePaths(files: readonly ArchiveFile[], prefix = commonArchiveDirectory(files)) {
  const labels = new Map<string, string>();
  for (const { id, path } of files) {
    labels.set(id, sessionRelativePath(path) ?? shortenExternalPath(path.slice(prefix.length)));
  }
  return labels;
}

export function sortArchiveFiles(files: readonly ArchiveFile[], prefix = commonArchiveDirectory(files)) {
  const top: ArchiveFile[] = [];
  const artifacts: ArchiveFile[] = [];
  const roles: ArchiveFile[] = [];
  for (const file of files) {
    const path = sessionRelativePath(file.path) ?? file.path.slice(prefix.length);
    if (/(?:^|\/)role\.md$/.test(path)) roles.push(file);
    else if (/(?:^|\/)(?:panes|manager)\//.test(path)) artifacts.push(file);
    else top.push(file);
  }
  return [...top, ...artifacts, ...roles];
}

function archiveOutcomeLabel(record: ArchiveRecord, session: Session) {
  if (record.outcome === "merged") return "Merged";
  if (record.outcome === "abandoned") return "Abandoned";
  if (!session.worktreeId && !record.files.length && !record.prs.length) return "Archived draft";
  return "Conclusions only";
}

function countLabel(count: number, noun: string) {
  return count + " " + noun + (count === 1 ? "" : "s");
}

export function ArchiveSummaryBar({ session, record, archiveSplitOpen, onToggle }: {
  session: Session;
  record: ArchiveRecord;
  archiveSplitOpen: boolean;
  onToggle(): void;
}) {
  const archivedAt = recordArchiveTime(record);
  return <section className="archive-summary-bar" aria-label="Archive summary">
    <strong>Archive · {archiveOutcomeLabel(record, session)}</strong>
    {archivedAt && <span className="archive-summary-time"><Icon name="clock" size={14} />
      <time dateTime={archivedAt}>{formatFullArchiveTime(archivedAt)}</time>
    </span>}
    {record.files.length > 0 && <span>{countLabel(record.files.length, "file")}</span>}
    {record.prs.length > 0 && <span>{countLabel(record.prs.length, "PR")}</span>}
    {record.pending.length > 0 && <span className="badge badge-amber">{record.pending.length} pending</span>}
    {record.leftovers.length > 0 && <span className="badge badge-amber">{countLabel(record.leftovers.length, "leftover")}</span>}
    <button type="button" className="btn btn-secondary btn-xs" aria-expanded={archiveSplitOpen} onClick={onToggle}>
      {archiveSplitOpen ? "Hide details" : "Details"}
    </button>
  </section>;
}

export function ArchiveSplitPane({ client, session, record, panes, machines, onViewBoardReplay }: {
  client: ControlClient;
  session: Session;
  record: ArchiveRecord;
  panes: Pane[];
  machines: Machine[];
  onViewBoardReplay?(): void;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const [opened, setOpened] = useState<{ id: string; text: string }>();
  const { busy, error, run } = useRequest();
  const machineName = useMachineLabel(client, machines);
  const outcome = archiveOutcomeLabel(record, session);
  const prefix = commonArchiveDirectory(record.files);
  const paths = formatArchiveFilePaths(record.files, prefix);
  const pending = new Map<string, ArchiveRecord["pending"]>();
  for (const item of record.pending) {
    const items = pending.get(item.machineId);
    if (items) items.push(item);
    else pending.set(item.machineId, [item]);
  }

  function toggleFile(id: string) {
    if (opened?.id === id) {
      setOpened(undefined);
      return;
    }
    void run(async () => {
      const decoder = new TextDecoder();
      let text = "";
      let offset: number | null = 0;
      while (offset !== null) {
        const chunk: FileChunk = await client.call("archive.readFile", { sessionId: record.sessionId, fileId: id, offset, limit: 262144 });
        offset = chunk.nextOffset ?? null;
        const bytes = Uint8Array.from(atob(chunk.base64), char => char.charCodeAt(0));
        text += decoder.decode(bytes, { stream: offset !== null });
      }
      setOpened({ id, text });
    });
  }

  return <section className="stage-pane right-split archive-split" aria-label="Archive record">
    {dialog}
    <header className="view-subbar">
      <strong>Archive record · {outcome}</strong>
    </header>
    <div className="archive-split-body">
      {Array.from(pending, ([id, items]) => {
        const label = machineName(id);
        return <div key={id}>
          <p>{`${countLabel(items.length, "pending cleanup item")} waiting for ${label === id ? "the machine" : label} to come online`}</p>
          {items.filter(item => item.reason).map((item, index) =>
            <p className="dim-copy" key={index}>{item.description}: {item.reason}</p>)}
        </div>;
      })}
      {record.leftovers.length > 0 && <div>
        <h3>Remaining folders and branches</h3>
        <ul aria-label="Remaining folders and branches">{record.leftovers.map(item => <li key={item.id}>
          {item.canDelete ? `Remaining: ${item.path}` : item.branch ? `Branch ${item.branch}` : `Folder ${item.path}`}
          {item.reason && <span className="dim-copy">{item.reason}</span>}
          {item.canDelete && <button type="button" className="btn btn-xs" disabled={busy} onClick={() => confirm({
            title: "Delete leftover folder?", confirmLabel: "Delete folder", danger: true,
            message: `This will permanently delete ${item.path}, including any uncommitted changes.${item.branch ? ` The branch ${item.branch} will also be deleted.` : ""} This cannot be undone.`,
          }, () => client.call("archive.deleteLeftover", { sessionId: record.sessionId, leftoverId: item.id }))}>Delete</button>}
        </li>)}</ul>
      </div>}
      {outcome === "Archived draft" && <p className="dim-copy">Archived before starting a Worktree. No conclusion files were recorded.</p>}
      {outcome === "Conclusions only" && !record.files.length && <p className="dim-copy">No conclusion files were recorded.</p>}
      {record.prs.length > 0 && <div>
        <h3>Delivery PRs</h3>
        <ul aria-label="Delivery PRs">{record.prs.map(pr => <li key={pr.prUrl}>
          <a href={pr.prUrl}>{pr.branch}</a> · {pr.state === "merged" ? "Merged" : pr.state === "closed" ? "Closed" : "Open"}
        </li>)}</ul>
      </div>}
      {record.files.length > 0 && <div>
        <h3>Result files</h3>
        <ul aria-label="Result files">{sortArchiveFiles(record.files, prefix).map(item => <li key={item.id}>
          <span className="archive-file-path" title={item.path}>{paths.get(item.id)}</span>
          <small className="dim-copy">{item.byteSize} {item.byteSize === "1" ? "byte" : "bytes"}</small>
          {item.copied ? <button type="button" className="btn btn-secondary btn-xs" disabled={busy}
            aria-expanded={opened?.id === item.id} onClick={() => toggleFile(item.id)}>{opened?.id === item.id ? "Close" : "Open"}</button>
            : <small className="dim-copy">Path and size only</small>}
          {opened?.id === item.id && <pre className="archive-file">{opened.text}</pre>}
        </li>)}</ul>
      </div>}
      {record.summary.length > 0 && <div>
        <h3>Key events</h3>
        <ul aria-label="Key events">{record.summary.map((line, index) => <li key={index}>{line}</li>)}</ul>
      </div>}
      {record.managerScreen && <details><summary>Manager final terminal screen</summary><pre>{record.managerScreen}</pre></details>}
      {record.screens.map(screen => <details key={screen.paneId}>
        <summary>{panes.find(pane => pane.id === screen.paneId)?.name ?? screen.paneId} final terminal screen</summary>
        <pre>{screen.screen}</pre>
      </details>)}
      <div className="form-actions">
        {onViewBoardReplay && <button type="button" className="btn btn-sm" onClick={onViewBoardReplay}>View board replay</button>}
        <button type="button" className="btn btn-sm" disabled={busy} onClick={sessionActions(client, confirm, session).deleteArchived}>Delete archived session</button>
      </div>
      {error && <p role="alert">{error}</p>}
    </div>
  </section>;
}
