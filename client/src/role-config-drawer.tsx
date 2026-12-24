import { useEffect, useRef, useState } from "react";
import { FlagChip } from "./model-spec";
import { Icon } from "./icons";
import type { ControlClient } from "./control-client";
import { useEscapeHandler } from "./escape-stack";
import type { Session, Snapshot, Worktree } from "./generated/contract";
import { LinkState } from "./import-links";
import { useControlMachineId } from "./machine-label";
import { useOverlayPresence } from "./overlay-guard";
import { resolveRoleConfigView, type RoleConfigView } from "./role-config-view";
import { RpcError } from "./rpc";
import {
  deliveryLabels,
  resolutionBadgeClass,
  resolutionLabel,
  sourceBadgeClass,
  sourceLabels,
  useEffectiveSkills,
} from "./skills-effective-drawer";
import type { Notify } from "./toast-stack";

function previewError(error: unknown) {
  if (error instanceof RpcError && error.code === 1001) {
    const rule = error.data && typeof error.data === "object" && "rule" in error.data ? error.data.rule : null;
    return `Rule conflict (1001 ruleLoosened). A prompt layer relaxes a restriction${typeof rule === "string" ? `: ${rule}` : "."}`;
  }
  return "Could not resolve the prompt. Check the role and project rules and try again.";
}

async function writePrompt(text: string, notify: Notify) {
  try {
    await navigator.clipboard.writeText(text);
    notify("Prompt copied.", "success");
  } catch {
    notify("Clipboard unavailable. Select the prompt to copy it manually.", "error", text);
  }
}

function ConfigContents({ client, view, onEdit, onNotify }: {
  client: ControlClient;
  view: RoleConfigView;
  onEdit(): void;
  onNotify: Notify;
}) {
  const [preview, setPreview] = useState(false);
  const [draft, setDraft] = useState<{ text: string } | { error: string } | null>(null);
  const copyWhenReady = useRef(false);
  const { teamId, roleId, projectId } = view.draftRequest ?? {};
  const [globalRole, projectRules, projectRoleRules] = view.layers;
  const isDraft = !!view.draftRequest;
  useEffect(() => {
    if (!preview || !teamId || !roleId || !projectId) return;
    let current = true;
    setDraft(null);
    void client.call("team.resolveRole", { teamId, roleId, projectId }).then(text => {
      if (!current) return;
      setDraft({ text });
      if (copyWhenReady.current) void writePrompt(text, onNotify);
      copyWhenReady.current = false;
    }, err => {
      if (!current) return;
      setDraft({ error: previewError(err) });
      copyWhenReady.current = false;
    });
    return () => { current = false; };
  }, [client, preview, teamId, roleId, projectId, globalRole.text, projectRules.text, projectRoleRules.text, onNotify]);

  const effective = useEffectiveSkills(client, view.effectiveRequest);
  const effectiveItems = (effective.result?.items ?? []).filter(item => item.source !== "builtInGuide");
  const effectiveGuidesCount = (effective.result?.items ?? []).filter(item => item.source === "builtInGuide").length;
  const effectiveCodex = effective.result?.codexIndex ?? null;

  const error = preview && isDraft && draft && "error" in draft ? draft.error : null;
  const prompt = isDraft ? (draft && "text" in draft ? draft.text : null) : view.composed;
  function copyPrompt() {
    if (isDraft && !preview) {
      copyWhenReady.current = true;
      setPreview(true);
    } else if (prompt !== null) {
      void writePrompt(prompt, onNotify);
    }
  }

  return <>
    <section>
      <h3>Overview</h3>
      {view.access && <span className="badge">{view.access}</span>}
      {view.description && <p>{view.description}</p>}
      {view.templateStatus === "deleted" && view.sourceLink
        ? <p>Import link at task start: {view.sourceLink.originalPath} ({view.sourceLink.status})</p>
        : <LinkState link={view.sourceLink} problem={null} />}
      {view.templateStatus === "updated" && <p className="role-config-notice">Global role updated since task start</p>}
      {view.templateStatus === "deleted" && <p className="role-config-notice">Original global role was deleted</p>}
    </section>
    <section>
      <h3>Models &amp; active instances</h3>
      {view.tierSource && <p className="dim-copy">{view.tierSource}</p>}
      <ol className="role-config-list" aria-label="Configured tier order">
        {view.tiers.map((tier, index) => <li key={index}>
          <span className="dim-copy">Tier {index + 1}</span> {tier.label} <FlagChip text={tier.flagsText} />
        </li>)}
      </ol>
      {view.instances.length ? <ul className="role-config-list" aria-label="Active instances">
        {view.instances.map(instance => <li key={instance.id}>
          <strong>{instance.name}</strong>{instance.agent !== instance.name && ` · ${instance.agent}`}
          <div>{instance.machine} · {instance.model} <FlagChip text={instance.flagsText} /> <span className="badge">{instance.mode}</span></div>
        </li>)}
      </ul> : <p className="dim-copy">No active instances.</p>}
    </section>
    <section>
      <h3>Prompt layers</h3>
      <div className="seg-tabs" role="group" aria-label="Prompt view">
        <button type="button" className={preview ? "seg-tab" : "seg-tab active"} aria-pressed={!preview}
          onClick={() => { copyWhenReady.current = false; setDraft(null); setPreview(false); }}>Layers</button>
        <button type="button" className={preview ? "seg-tab active" : "seg-tab"} aria-pressed={preview}
          onClick={() => setPreview(true)}>Composed preview</button>
      </div>
      {error && <p role="alert">{error}</p>}
      {preview && !error
        ? prompt === null ? <p role="status">Resolving prompt…</p> : <pre>{prompt}</pre>
        : view.layers.map(layer => <div className="role-config-layer" key={layer.name}>
            <strong>{layer.name}</strong> <span className="badge">{layer.source}</span>
            {layer.text.trim() ? <pre>{layer.text}</pre> : <p className="dim-copy">None</p>}
          </div>)}
      {!isDraft && <p className="dim-copy">Applies to newly spawned panes; running panes keep the rules injected at launch.</p>}
    </section>
    <section>
      <div className="role-config-skills-head">
        <h3>Skills &amp; actions</h3>
        {effective.result && <span className={effective.result.frozen ? "badge badge-cyan" : "badge"}>
          {effective.result.frozen ? "Frozen snapshot" : "Live preview"}
        </span>}
        {view.effectiveRequest && <button
          type="button"
          className="btn btn-ghost btn-xs"
          aria-label="Refresh effective skills"
          disabled={effective.loading}
          onClick={effective.refresh}
        >
          <Icon name="refresh" size={14} />
        </button>}
      </div>

      {effective.result ? <>
        {effective.error && <p className="role-config-notice" role="alert">{effective.error}</p>}
        {effective.result.scanWarning && <p className="role-config-notice">{effective.result.scanWarning}</p>}
        {effectiveCodex && <p className="dim-copy">
          Codex isolated index: {effectiveCodex.usedChars.toLocaleString()} / {effectiveCodex.budgetChars.toLocaleString()} chars ({effectiveCodex.autoCount} auto, {effectiveCodex.manualCount} manual{effectiveCodex.truncatedCount > 0 ? `, ${effectiveCodex.truncatedCount} truncated` : ""}).
        </p>}
        {effectiveItems.length ? <ul className="role-config-list role-config-skills" aria-label="Effective Role skills">
          {effectiveItems.map(item => <li key={`${item.source}:${item.packId ?? ""}:${item.name}:${item.sourceDetail}`} className="role-config-skill-row">
            <div className="role-config-skill-head">
              <strong className="mono">{item.name}</strong>
              <span className={sourceBadgeClass(item.source)}>{sourceLabels[item.source]}</span>
              <span className="badge badge-mono">{deliveryLabels[item.deliveryMode]}</span>
              <span className={resolutionBadgeClass(item.resolution)}>{resolutionLabel(item)}</span>
            </div>
            {(item.note || item.conflictsWith) && <div className="dim-copy">
              {item.note}{item.conflictsWith ? ` (${item.conflictsWith})` : ""}
            </div>}
          </li>)}
        </ul> : <p className="dim-copy">No Pack, user, or Project skills active for this Role.</p>}
        {effectiveGuidesCount > 0 && <p className="dim-copy">{effectiveGuidesCount} built-in Troupe guide{effectiveGuidesCount === 1 ? "" : "s"} available on demand via <code>trp guide</code>.</p>}
      </> : <>
        {effective.loading && view.effectiveRequest && <p className="dim-copy" role="status">Loading effective skills…</p>}
        {view.skills.length ? <ul>{view.skills.map(skill => <li key={`${skill.packId}/${skill.skill}`}>{skill.skill}</li>)}</ul>
          : <p className="dim-copy">No skills assigned.</p>}
      </>}
      <div className="form-actions">
        <button type="button" className="btn btn-sm" disabled={preview && prompt === null} onClick={copyPrompt}>Copy prompt</button>
        {view.templateStatus !== "deleted" && <button type="button" className="btn btn-sm" onClick={onEdit}>Edit role in Settings <Icon name="arrow-right" size={14} /></button>}
      </div>
      {view.templateStatus !== "deleted" && <p className="dim-copy">Changes apply to new tasks</p>}
    </section>
  </>;
}

export function RoleConfigDrawer({ client, snapshot, session, worktree, roleId, onClose, onEditRole, onNotify }: {
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  worktree?: Worktree;
  roleId: string;
  onClose(): void;
  onEditRole(roleId: string): void;
  onNotify: Notify;
}) {
  const controlMachineId = useControlMachineId(client);
  const view = resolveRoleConfigView(snapshot, session, worktree, roleId, controlMachineId);
  useOverlayPresence(true);
  useEscapeHandler(true, onClose);
  return <aside className="role-config-drawer" aria-label="Role configuration">
    <header>
      <strong>{view?.name ?? roleId}</strong>
      <button type="button" className="btn btn-ghost btn-xs" aria-label="Close role config" autoFocus onClick={onClose}><Icon name="close" size={14} /></button>
    </header>
    <div className="role-config-scroll">
      {view ? <ConfigContents client={client} view={view} onEdit={() => onEditRole(roleId)} onNotify={onNotify} />
        : <p>Role configuration is unavailable.</p>}
    </div>
  </aside>;
}
