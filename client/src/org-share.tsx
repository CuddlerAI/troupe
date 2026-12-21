import { useEffect, useMemo, useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import { ModalDialog } from "./modal-dialog";
import type { OrgPreviewPublish, OrgPublishPreview, OrgPublishResult, PublishBlocked, PublishFinding, Snapshot, Team } from "./generated/contract";
import { orgRegistryLabel } from "./org-repositories";
import { RpcError } from "./rpc";

type Scan = { source: readonly unknown[]; input: OrgPreviewPublish; report?: OrgPublishPreview; error?: string; reasons?: string[] };
const ruleError = "Rule conflict (1001). A Team override relaxes a Role restriction. Review the local Team and scan again.";
const statusLabels = { new: "New", modified: "Modified", unchanged: "Unchanged" };

function ruleConflict(err: RpcError) {
  const rule = err.data && typeof err.data === "object" && "rule" in err.data ? err.data.rule : null;
  return typeof rule === "string" && rule.trim() ? `Rule conflict (1001). ${rule.trim()}` : ruleError;
}

function location(finding: PublishFinding) {
  return [finding.object, finding.field, finding.line != null ? `line ${finding.line}` : null].filter(Boolean).join(" · ");
}

function Published({ result }: { result: OrgPublishResult }) {
  const [copyStatus, setCopyStatus] = useState("");
  const url = result.prUrl;
  return <section className="form-stack">
    {url ? <>
      <strong>Pull request created</strong>
      <a href={/^https?:\/\//i.test(url) ? url : undefined} target="_blank" rel="noreferrer">{url}</a>
      <div><button type="button" className="btn btn-sm" onClick={async () => {
        try { await navigator.clipboard.writeText(url); setCopyStatus("Link copied."); }
        catch { setCopyStatus("Select the link to copy it manually."); }
      }}>Copy link</button></div>
      {copyStatus && <span role="status">{copyStatus}</span>}
    </> : <>
      <strong>Branch pushed</strong><code>{result.branch}</code>
      <p>{result.fallbackHint || "Open this branch in the repository and create a pull request."}</p>
    </>}
  </section>;
}

export function ShareOrganizationModal({ client, snapshot, team, onClose }: {
  client: ControlClient; snapshot: Snapshot; team: Team; onClose(): void;
}) {
  const registries = snapshot.orgRegistries;
  const submitting = useRef(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<OrgPublishResult>();
  const [selectedId, setSelectedId] = useState(registries[0]?.id ?? "");
  const registry = registries.find(item => item.id === selectedId);
  const registryId = registry?.id ?? "";
  const [teamSlug, setTeamSlug] = useState(() => team.config.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 64));
  const [description, setDescription] = useState("");
  const [prTitle, setPrTitle] = useState("");
  const [draftPaths, setDraftPaths] = useState<Record<string, string>>({});
  const [scannedPaths, setScannedPaths] = useState(draftPaths);
  const [scan, setScan] = useState<Scan>();
  const [allowFor, setAllowFor] = useState<OrgPublishPreview>();
  const slug = teamSlug.trim();
  const validSlug = /^[a-z0-9][a-z0-9-]{0,63}$/.test(slug);
  const source = useMemo(() => [team, registry?.config.lockedCommit, registry?.availableCommit, snapshot.roles, snapshot.cliProfiles, snapshot.skillPacks],
    [team, registry?.config.lockedCommit, registry?.availableCommit, snapshot.roles, snapshot.cliProfiles, snapshot.skillPacks]);
  const input = useMemo<OrgPreviewPublish>(() => ({
    registryId, teamId: team.id, teamSlug: slug, description: description.trim() || null, pathReplacements: scannedPaths,
  }), [registryId, team.id, slug, description, scannedPaths]);
  const currentScan = scan?.input === input && scan.source === source ? scan : undefined;
  const report = currentScan?.report;
  const pathLocations = new Map<string, string[]>();
  for (const finding of report?.absolutePathFindings ?? []) {
    const locations = pathLocations.get(finding.summary) ?? [];
    locations.push(location(finding));
    pathLocations.set(finding.summary, locations);
  }
  const paths = [...new Set([...pathLocations.keys(), ...Object.keys(draftPaths), ...Object.keys(scannedPaths)])];
  const allowRemainingPaths = !!report && allowFor === report && report.absolutePathFindings.length > 0;
  const canPublish = report && report.rulesValid && !currentScan.error && report.credentialFindings.length === 0 &&
    (report.absolutePathFindings.length === 0 || allowRemainingPaths) && paths.every(path => scannedPaths[path] === draftPaths[path]);

  function dismiss() {
    if (!submitting.current) onClose();
  }

  useEffect(() => {
    if (!registryId || !validSlug || result) return;
    let current = true;
    const timer = setTimeout(() => {
      void client.call("orgRegistry.previewPublish", input).then(report => {
        if (current) setScan({ source, input, report });
      }, err => {
        if (current) setScan({ source, input, error: err instanceof RpcError && err.code === 1001 ? ruleConflict(err)
          : "Preview failed. Check the Team configuration and repository, then re-scan." });
      });
    }, 180);
    return () => { current = false; clearTimeout(timer); };
  }, [client, input, source, registryId, validSlug, result]);

  function rescan() {
    setScannedPaths({ ...draftPaths });
  }

  async function publish() {
    if (!canPublish || submitting.current || result) return;
    submitting.current = true;
    setBusy(true);
    try {
      setResult(await client.call("orgRegistry.publishTeam", { ...input, teamSlug: slug, prTitle: prTitle.trim() || null, allowRemainingPaths }));
    } catch (err) {
      if (err instanceof RpcError && err.code === 1007) {
        const blocked = err.data as PublishBlocked | undefined;
        const reasons = blocked?.reasons?.filter(reason => reason.trim());
        setScan({ source, input, report: { ...report, credentialFindings: blocked?.credentials ?? [], absolutePathFindings: blocked?.absolutePaths ?? [] },
          error: "Publication blocked (1007). Review the preview and re-scan.", reasons });
      } else {
        setScan({ source, input, report, error: err instanceof RpcError && err.code === 1001 ? ruleConflict(err)
          : "Could not publish. Check your push access and repository, then re-scan." });
      }
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  }

  return <ModalDialog className="org-modal" aria-label="Share to organization" onDismiss={dismiss}>
    <div className="modal-head"><strong>Share to organization</strong></div>
    <div className="modal-body">
      {result ? <Published result={result} /> : registries.length === 0 ? <p>Connect a repository in the Organization tab first.</p> :
        <fieldset className="form-stack" disabled={busy}>
          <label className="field">Organization repository
            <select className="input" value={registryId} onChange={event => setSelectedId(event.target.value)}>
              {!registryId && <option value="">Choose an organization repository</option>}
              {registries.map(item => <option key={item.id} value={item.id}>{orgRegistryLabel(item)}</option>)}
            </select>
          </label>
          <label className="field">Team slug<input className="input" value={teamSlug} onChange={event => setTeamSlug(event.target.value)} /></label>
          {!validSlug && <p role="alert">Use 1–64 lowercase letters, digits or hyphens. Start with a letter or digit.</p>}
          <label className="field">Description<textarea className="input" value={description} onChange={event => setDescription(event.target.value)} /></label>
          <label className="field">PR title<input className="input" value={prTitle} onChange={event => setPrTitle(event.target.value)} /></label>
          {registryId && validSlug && !currentScan && <p role="status">Scanning preview…</p>}
          {currentScan?.error && <div role="alert">{currentScan.error}
            {!!currentScan.reasons?.length && <ul>{currentScan.reasons.map((reason, index) => <li key={index}>{reason}</li>)}</ul>}
          </div>}
          {report && <>
            <p className="dim-copy">Local IDs, CLI flags and Plugin credentials are excluded from the portable template.</p>
            <section><strong>Files to publish</strong><ul>{report.files.map(file => <li key={file.path}>
              <span className="badge">{statusLabels[file.status]}</span> {file.path}
            </li>)}</ul></section>
            {report.droppedLocalSkills.length > 0 && <p>Local Skills omitted: {report.droppedLocalSkills.join(", ")}</p>}
            {report.credentialFindings.length > 0 && <section role="alert" className="skill-invalid"><strong>Remove credentials before publishing.</strong>
              <ul>{report.credentialFindings.map((item, index) => <li key={index}>
                {location(item)} · {item.summary}
              </li>)}</ul>
            </section>}
            {!report.rulesValid && <p role="alert">{ruleError}</p>}
            {report.hostingToolStatus !== "ready" && <p className="dim-copy">Automatic pull requests are unavailable. After pushing, open a pull request from the published branch.</p>}
          </>}
          {paths.length > 0 && <fieldset className="form-stack"><legend>Absolute paths</legend>
            {paths.map(path => <div className="field" key={path}>
              <label className="checkbox-inline">
                <input type="checkbox" aria-label={`Replace ${path}`} checked={Object.hasOwn(draftPaths, path)} onChange={event => {
                  const next = { ...draftPaths };
                  if (event.target.checked) next[path] = path;
                  else delete next[path];
                  setDraftPaths(next);
                }} />Replace <code>{path}</code>
              </label>
              {pathLocations.has(path) && <span className="dim-copy">{pathLocations.get(path)?.join("; ")}</span>}
              <input className="input" aria-label={`Replacement for ${path}`} disabled={!Object.hasOwn(draftPaths, path)} value={draftPaths[path] ?? ""}
                onChange={event => setDraftPaths({ ...draftPaths, [path]: event.target.value })} />
            </div>)}
          </fieldset>}
          {!!report?.absolutePathFindings.length && <label className="checkbox-inline">
            <input type="checkbox" checked={allowRemainingPaths} onChange={event => setAllowFor(event.target.checked ? report : undefined)} />Allow remaining paths
          </label>}
          <div><button className="btn btn-sm" disabled={!registryId || !validSlug} type="button" onClick={rescan}>Re-scan preview</button></div>
        </fieldset>}
    </div>
    <div className="modal-foot">
      <button type="button" className="btn" disabled={busy} onClick={dismiss}>Close</button>
      {!result && <button type="button" className="btn btn-primary" disabled={!canPublish || busy} onClick={publish}>
        {busy ? "Publishing…" : "Publish via Pull Request"}
      </button>}
    </div>
  </ModalDialog>;
}
