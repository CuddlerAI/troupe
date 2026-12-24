import { useDeferredValue, useState } from "react";
import type { ControlClient } from "./control-client";
import type {
  BuiltInGuide,
  MachineProfile,
  PackSkill,
  RpcApplicationError,
  SkillConflictInspectResult,
  SkillConflictItem,
  SkillConflictResolution,
  SkillConflictResolveResult,
  SkillPack,
  SkillPackConfig,
  SkillPackImport,
  SkillPackUpdatePreview,
  SkillSelection,
  SkillSource,
  SkillSync,
  SkillUnavailableReason,
  Snapshot,
} from "./generated/contract";
import { Icon } from "./icons";
import { findMachine, useMachineLabel } from "./machine-label";
import { ModalDialog } from "./modal-dialog";
import { RpcError } from "./rpc";
import type { Notify } from "./toast-stack";

export type Retry = { config: SkillPackConfig; id: string; commit?: string; done?: () => void };
export type Conflict = Retry & { names: string[] };
export type Choices = Record<string, "here" | "there">;
export type Outcome = { origin: string; message: string; conflict?: Conflict };
export type SkillActions = {
  busy: boolean;
  outcome?: Outcome;
  packs: SkillPack[];
  run(origin: string, work: () => Promise<string>): Promise<void>;
  save(origin: string, retry: Retry): Promise<void>;
  resolve(origin: string, conflict: Conflict, choices: Choices): void;
  dismiss(): void;
};

type DuplicateSourceData = Extract<RpcApplicationError, { code: 1007 }>["data"];

function parseDuplicateSourceData(data: unknown): DuplicateSourceData | null {
  if (!data || typeof data !== "object") return null;
  const candidate = data as Record<string, unknown>;
  if (typeof candidate.canonicalSource !== "string") return null;
  return {
    canonicalSource: candidate.canonicalSource,
    ...(typeof candidate.existingPackId === "string" ? { existingPackId: candidate.existingPackId } : {}),
    ...(typeof candidate.existingImportId === "string" ? { existingImportId: candidate.existingImportId } : {}),
  };
}

const LOWERCASE_GIT_HOSTS = new Set(["github.com", "gitlab.com", "bitbucket.org"]);
const DEFAULT_GIT_PORTS: Record<string, string> = {
  "http:": "80",
  "https:": "443",
  "ssh:": "22",
  "git:": "9418",
};

function stripQueryFragment(raw: string): string {
  const q = raw.indexOf("?");
  const h = raw.indexOf("#");
  const cut = q >= 0 && h >= 0 ? Math.min(q, h) : Math.max(q, h);
  return cut >= 0 ? raw.slice(0, cut) : raw;
}

function stripGitSuffix(raw: string): string {
  const trimmed = raw.replace(/\/+$/, "");
  if (trimmed.toLowerCase().endsWith(".git")) {
    return trimmed.slice(0, -4).replace(/\/+$/, "");
  }
  return trimmed;
}

function cleanGitPath(raw: string, hostWithPort: string): string {
  const trimmed = raw.replace(/^\/+/, "");
  const withoutGit = stripGitSuffix(trimmed);
  const hostOnly = hostWithPort.split(":")[0];
  return LOWERCASE_GIT_HOSTS.has(hostOnly) ? withoutGit.toLowerCase() : withoutGit;
}

function parseScpSource(trimmed: string): { host: string; path: string } | null {
  if (trimmed.includes("://")) return null;
  let host: string;
  let after: string;
  const bracketColon = trimmed.indexOf("]:");
  if (bracketColon > 0) {
    const beforeBracket = trimmed.slice(0, bracketColon + 1);
    after = trimmed.slice(bracketColon + 2);
    if (!after) return null;
    const at = beforeBracket.lastIndexOf("@");
    if (at >= 0) {
      const user = beforeBracket.slice(0, at);
      host = beforeBracket.slice(at + 1);
      if (!user || !host.startsWith("[") || /[/\\\s:]/.test(user)) return null;
    } else if (beforeBracket.startsWith("[")) {
      host = beforeBracket;
    } else {
      return null;
    }
  } else {
    const colon = trimmed.indexOf(":");
    if (colon <= 0 || colon === trimmed.length - 1) return null;
    const before = trimmed.slice(0, colon);
    after = trimmed.slice(colon + 1);
    if (before.length === 1 && /^[a-zA-Z]$/.test(before)) return null;
    if (/[/\\\s]/.test(before)) return null;
    host = before;
    const at = before.lastIndexOf("@");
    if (at >= 0) {
      const user = before.slice(0, at);
      host = before.slice(at + 1);
      if (!user || !host) return null;
    }
  }
  const hostLower = host.toLowerCase();
  return { host: hostLower, path: cleanGitPath(stripQueryFragment(after), hostLower) };
}

export function canonicalSkillSource(source: SkillSource): string {
  if (source.kind === "directory") {
    const trimmed = source.path.trim();
    if (!trimmed) return "dir:";
    const collapsed = trimmed.replace(/\/+/g, "/");
    const clean = collapsed.replace(/\/+$/, "");
    return `dir:${!clean && collapsed.startsWith("/") ? "/" : clean}`;
  }
  const trimmed = source.url.trim();
  if (!trimmed) return "git:";
  const scp = parseScpSource(trimmed);
  if (scp) return `git:${scp.host}/${scp.path}`;
  try {
    const parsed = new URL(trimmed);
    if (
      (parsed.protocol === "http:" || parsed.protocol === "https:" || parsed.protocol === "ssh:" || parsed.protocol === "git:")
      && parsed.hostname
    ) {
      const hostLower = parsed.hostname.toLowerCase();
      const defaultPort = DEFAULT_GIT_PORTS[parsed.protocol];
      const hostWithPort = parsed.port && parsed.port !== defaultPort ? `${hostLower}:${parsed.port}` : hostLower;
      return `git:${hostWithPort}/${cleanGitPath(parsed.pathname, hostWithPort)}`;
    }
  } catch {
  }
  return `git:${stripGitSuffix(stripQueryFragment(trimmed))}`;
}

export function inferPackName(source: SkillSource): string {
  const raw = source.kind === "git" ? stripQueryFragment(source.url.trim()) : source.path.trim();
  const cleaned = stripGitSuffix(raw);
  const parts = cleaned.split(/[/:]/).filter(Boolean);
  return parts[parts.length - 1] || "skill-pack";
}

export const syncLabels: Record<SkillSync, string> = {
  synced: "Synced",
  syncedGlobal: "Synced (global)",
  usingLocal: "Using local",
  outdated: "Outdated",
  missing: "Missing",
  conflict: "Conflict",
};

export const shortCommit = (commit?: string | null) => commit?.slice(0, 7) ?? "unpinned";
export const sourceLabel = (source: SkillSource) => source.kind === "git" ? source.url : `Local folder ${source.path}`;
export const packName = (packs: SkillPack[], id: string) => packs.find(pack => pack.id === id)?.config.name ?? id;
export const holderOf = (packs: SkillPack[], name: string, except?: string) =>
  packs.find(pack => pack.id !== except && pack.config.enabledSkills.includes(name));

const unopenable: Record<string, string> = {
  reserved: "Conflicts with a reserved claude name and cannot be enabled",
  duplicate: "Duplicate skill name inside this pack",
  invalidName: "Invalid directory name and cannot be enabled",
};

export const blocked = (conflict?: string | null) => !!conflict && Object.hasOwn(unopenable, conflict);
export const conflictText = (conflict: string, packs: SkillPack[]) =>
  unopenable[conflict] ?? `Conflicts with enabled skill in pack "${packName(packs, conflict)}"`;

export const toggled = (names: string[], name: string, order: PackSkill[]) =>
  names.includes(name)
    ? names.filter(n => n !== name)
    : order.map(s => s.name).filter(n => n === name || names.includes(n));

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function SkillSecurityBadges({ skill }: { skill: PackSkill }) {
  const scripts = skill.scriptPaths ?? [];
  const execs = skill.executablePaths ?? [];
  const refs = skill.externalRefs ?? [];
  if (!scripts.length && !execs.length && !refs.length) return null;
  return <>
    {scripts.length > 0 && <span className="badge badge-amber" title={scripts.join(", ")}>
      <Icon name="code" size={14} /> {scripts.length} script{scripts.length === 1 ? "" : "s"}
    </span>}
    {execs.length > 0 && <span className="badge badge-red" title={execs.join(", ")}>
      <Icon name="shield" size={14} /> {execs.length} exec
    </span>}
    {refs.length > 0 && <span className="badge badge-amber" title={refs.join(", ")}>
      <Icon name="warning" size={14} /> {refs.length} external ref{refs.length === 1 ? "" : "s"}
    </span>}
  </>;
}

export function ConflictDialog({ origin, conflict, actions }: { origin: string; conflict: Conflict; actions: SkillActions }) {
  const [choices, setChoices] = useState<Choices>({});
  const incomplete = conflict.names.some(name => holderOf(actions.packs, name, conflict.id) && !choices[name]);
  return <ModalDialog aria-label="Conflicting skills" className="skill-choice-dialog" dismissOnBackdrop busy={actions.busy} onDismiss={actions.dismiss}>
    <div className="modal-head">
      <strong>Conflicting skills</strong>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={actions.busy} onClick={actions.dismiss}>
        <Icon name="close" size={14} />
      </button>
    </div>
    <div className="modal-body skill-choice">
      <p className="dim-copy">Choose which pack keeps each conflicting skill name:</p>
      {conflict.names.map(name => {
        const holder = holderOf(actions.packs, name, conflict.id);
        if (!holder) return <p key={name} className="skill-conflict">{name}: invalid or duplicate name; skipped on retry</p>;
        return <fieldset key={name} className="skill-choice-group"><legend>{name}</legend>
          <label><input type="radio" name={`keep-${name}`} checked={choices[name] === "here"}
            onChange={() => setChoices({ ...choices, [name]: "here" })} />Keep here and disable {name} in "{holder.config.name}"</label>
          <label><input type="radio" name={`keep-${name}`} checked={choices[name] === "there"}
            onChange={() => setChoices({ ...choices, [name]: "there" })} />Keep in "{holder.config.name}" and leave {name} off here</label>
        </fieldset>;
      })}
    </div>
    <div className="modal-foot">
      <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={actions.dismiss}>Cancel</button>
      <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy || incomplete}
        onClick={() => actions.resolve(origin, conflict, choices)}>Retry with selection</button>
    </div>
  </ModalDialog>;
}

export function ImportSkillPackModal({
  client,
  packs,
  imports,
  initialSource,
  initialUrl,
  initialName,
  onStarted,
  onOpenExistingPack,
  onOpenExistingImport,
  onCheckUpdates,
  onClose,
}: {
  client: ControlClient;
  packs: SkillPack[];
  imports: SkillPackImport[];
  initialSource?: "git" | "directory";
  initialUrl?: string;
  initialName?: string;
  onStarted(job: SkillPackImport): void;
  onOpenExistingPack(packId: string): void;
  onOpenExistingImport(importId: string): void;
  onCheckUpdates(packId: string): void;
  onClose(): void;
}) {
  const [kind, setKind] = useState<"git" | "directory">(initialSource ?? "git");
  const [address, setAddress] = useState(initialUrl ?? "");
  const [customName, setCustomName] = useState(initialName ?? "");
  const [showCustomName, setShowCustomName] = useState(Boolean(initialName));
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [serverDup, setServerDup] = useState<DuplicateSourceData | null>(null);

  const trimmed = address.trim();
  const draftSource: SkillSource = kind === "git"
    ? { kind: "git", url: trimmed }
    : { kind: "directory", path: trimmed };
  const inferred = trimmed ? inferPackName(draftSource) : "repo-name";
  const canonical = trimmed ? canonicalSkillSource(draftSource) : "";

  const liveDupPack = trimmed
    ? packs.find(pack => canonicalSkillSource(pack.config.source) === canonical)
    : undefined;
  const liveDupImport = !liveDupPack && trimmed
    ? imports.find(job => job.stage !== "failed" && canonicalSkillSource(job.source) === canonical)
    : undefined;

  const dupPack = liveDupPack ?? (serverDup?.existingPackId ? packs.find(p => p.id === serverDup.existingPackId) : undefined);
  const dupImport = !dupPack
    ? (liveDupImport ?? (serverDup?.existingImportId ? imports.find(j => j.id === serverDup.existingImportId) : undefined))
    : undefined;
  const fallbackPackId = !dupPack && !dupImport ? serverDup?.existingPackId : undefined;
  const fallbackImportId = !dupPack && !dupImport && !fallbackPackId ? serverDup?.existingImportId : undefined;
  const hasDuplicate = Boolean(dupPack || dupImport || serverDup);
  const dupCanonical = serverDup?.canonicalSource ?? canonical;
  const isImportDuplicate = Boolean(dupImport || serverDup?.existingImportId);
  const dupSourceNoun = kind === "directory" ? "directory" : "repository";
  const dupTitle = isImportDuplicate
    ? `This ${dupSourceNoun} is already being imported`
    : kind === "directory"
      ? "Directory already imported"
      : "Repository already imported";

  async function submit() {
    if (submitting || !trimmed || hasDuplicate) return;
    setSubmitting(true);
    setSubmitError(null);
    setServerDup(null);
    try {
      const trimmedName = customName.trim();
      const job = await client.call("skillPack.startImport", {
        source: draftSource,
        ...(trimmedName ? { name: trimmedName } : {}),
      });
      onStarted(job);
    } catch (error) {
      const parsedDup = error instanceof RpcError && error.code === 1007
        ? parseDuplicateSourceData(error.data)
        : null;
      if (parsedDup) {
        setServerDup(parsedDup);
      } else {
        setSubmitError(error instanceof Error ? error.message : String(error));
      }
    } finally {
      setSubmitting(false);
    }
  }

  return <ModalDialog
    aria-label="Import Skill Pack"
    className="skill-import-dialog sm"
    dismissOnBackdrop
    busy={submitting}
    onDismiss={onClose}
    initialFocus='input[name="address"]'
  >
    <div className="modal-head">
      <strong>Import Skill Pack</strong>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={submitting} onClick={onClose}>
        <Icon name="close" size={14} />
      </button>
    </div>
    <form onSubmit={event => {
      event.preventDefault();
      void submit();
    }}>
      <div className="modal-body skill-import-minimal">
        <label className="field">
          <span className="field-label">Source</span>
          <select
            name="kind"
            className="input"
            value={kind}
            disabled={submitting}
            onChange={event => {
              setKind(event.currentTarget.value === "directory" ? "directory" : "git");
              setServerDup(null);
              setSubmitError(null);
            }}
          >
            <option value="git">Git repository</option>
            <option value="directory">Local directory</option>
          </select>
        </label>

        <label className="field">
          <span className="field-label">{kind === "git" ? "Repository URL" : "Directory path"}</span>
          <input
            name="address"
            className="input"
            required
            disabled={submitting}
            value={address}
            placeholder={kind === "git" ? "https://github.com/org/skills" : "/path/to/local-skills"}
            onChange={event => {
              setAddress(event.currentTarget.value);
              setServerDup(null);
              setSubmitError(null);
            }}
          />
        </label>

        {submitError && <div className="settings-banner settings-banner-red" role="alert">
          <div className="settings-banner-left">
            <Icon name="alert-circle" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">Could not start import</div>
              <div className="dim-copy">{submitError}</div>
            </div>
          </div>
        </div>}

        {hasDuplicate ? <div className="settings-banner settings-banner-amber skill-dup-banner" role="alert">
          <div className="settings-banner-left">
            <Icon name="warning" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">{dupTitle}</div>
              <div className="dim-copy">
                {dupPack ? (
                  <>Matched existing pack <code className="mono">{dupPack.config.name}</code> ({dupPack.config.enabledSkills.length}/{dupPack.skills.length} enabled · @{shortCommit(dupPack.config.lockedCommit)}) via canonical source <code className="mono">{dupCanonical}</code>.</>
                ) : dupImport ? (
                  <>Matched active import <code className="mono">{dupImport.name}</code> ({dupImport.stage === "scanning" ? "Scanning skills..." : "Importing now..."}) via canonical source <code className="mono">{dupCanonical}</code>.</>
                ) : (
                  <>Matched canonical source <code className="mono">{dupCanonical}</code>.</>
                )}
              </div>
            </div>
          </div>
          <div className="skill-dup-actions">
            {dupPack && <>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => onOpenExistingPack(dupPack.id)}
              >
                Open existing pack
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => onCheckUpdates(dupPack.id)}
              >
                Check for updates
              </button>
            </>}
            {!dupPack && dupImport && <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => onOpenExistingImport(dupImport.id)}
            >
              View active import
            </button>}
            {fallbackPackId && <>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => onOpenExistingPack(fallbackPackId)}
              >
                Open existing pack
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => onCheckUpdates(fallbackPackId)}
              >
                Check for updates
              </button>
            </>}
            {fallbackImportId && <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => onOpenExistingImport(fallbackImportId)}
            >
              View active import
            </button>}
          </div>
        </div> : <>
          <div className="skill-import-name-toggle">
            <button
              type="button"
              className="btn btn-ghost btn-xs skill-import-custom-btn"
              aria-expanded={showCustomName}
              onClick={() => setShowCustomName(prev => !prev)}
            >
              <Icon name={showCustomName ? "chevron-down" : "chevron-right"} size={14} />
              <span>Custom pack name (optional · defaults to <code className="mono">{inferred}</code>)</span>
            </button>
            {showCustomName && <input
              name="name"
              aria-label="Custom pack name"
              className="input"
              disabled={submitting}
              placeholder={inferred}
              value={customName}
              onChange={event => setCustomName(event.currentTarget.value)}
            />}
          </div>
          <p className="settings-xs-copy skill-import-hint">
            This dialog closes right away. Fetching runs in the Skills list, and all imported skills start disabled so you can review and enable them directly on the Skills page.
          </p>
        </>}
      </div>
      <div className="modal-foot skill-import-foot">
        <span className="settings-xs-copy">No waiting here · select skills on Skills page</span>
        <div className="form-actions">
          <button type="button" className="btn btn-sm" disabled={submitting} onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-primary btn-sm" disabled={submitting || !trimmed || hasDuplicate}>
            {submitting ? "Starting..." : "Import Pack"}
          </button>
        </div>
      </div>
    </form>
  </ModalDialog>;
}

export function ReviewUpdateModal({
  pack,
  preview,
  loading,
  error,
  pinError,
  packs,
  busy,
  onRetry,
  onConfirmPin,
  onClose,
}: {
  pack: SkillPack;
  preview: SkillPackUpdatePreview | null;
  loading: boolean;
  error: string | null;
  pinError?: string | null;
  packs: SkillPack[];
  busy: boolean;
  onRetry(): void;
  onConfirmPin(commit: string): void;
  onClose(): void;
}) {
  const hasSecurityDelta = !!preview && (
    preview.newScripts.length > 0
    || preview.newExecutables.length > 0
    || preview.modified.some(m => m.addedExternalRefs.length > 0)
    || preview.added.some(a => (a.externalRefs ?? []).length > 0)
  );
  const hasImpact = !!preview && (preview.impactedProfiles.length > 0 || preview.impactedTeams.length > 0);
  const targetCommit = preview?.targetCommit ?? pack.availableCommit ?? "";

  return <ModalDialog
    aria-label={`Review update for ${pack.config.name}`}
    className="skill-review-dialog"
    dismissOnBackdrop
    busy={busy}
    onDismiss={onClose}
  >
    <div className="modal-head">
      <div className="skill-review-head-copy">
        <strong>Review update · {pack.config.name}</strong>
        <span className="badge badge-mono">@{shortCommit(pack.config.lockedCommit)} to @{shortCommit(targetCommit)}</span>
      </div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={busy} onClick={onClose}>
        <Icon name="close" size={14} />
      </button>
    </div>

    <div className="modal-body skill-review-body">
      {loading && <p className="dim-copy" role="status">Analyzing update diff and security metadata...</p>}

      {error && <div className="settings-banner settings-banner-amber" role="alert">
        <div className="settings-banner-left">
          <Icon name="warning" size={16} className="settings-banner-icon" />
          <div className="settings-banner-copy">
            <div className="settings-banner-title">Could not load update preview</div>
            <div className="dim-copy">{error}</div>
          </div>
        </div>
        <div className="settings-banner-actions">
          <button type="button" className="btn btn-sm" onClick={onRetry}>Retry</button>
        </div>
      </div>}

      {pinError && <div className="settings-banner settings-banner-amber" role="alert">
        <div className="settings-banner-left">
          <Icon name="alert-circle" size={16} className="settings-banner-icon" />
          <div className="settings-banner-copy">
            <div className="settings-banner-title">Could not pin update</div>
            <div className="dim-copy">{pinError}</div>
          </div>
        </div>
      </div>}

      {preview && <>
        <div className="skill-review-summary">
          <span className="badge badge-green">+{preview.added.length} added</span>
          <span className="badge badge-blue">~{preview.modified.length} modified</span>
          <span className={preview.removed.length > 0 ? "badge badge-red" : "badge"}>-{preview.removed.length} removed</span>
          <span className="badge">{preview.unchangedCount} unchanged</span>
        </div>

        {hasSecurityDelta && <div className="settings-banner settings-banner-amber skill-review-alert" role="status">
          <div className="settings-banner-left">
            <Icon name="shield" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">Scripts, executables, or external references changed</div>
              <ul className="skill-review-list">
                {preview.newScripts.map(item => <li key={`script:${item.skill}`}>
                  <strong className="mono">{item.skill}</strong> scripts: <code className="mono">{item.paths.join(", ")}</code>
                </li>)}
                {preview.newExecutables.map(item => <li key={`exec:${item.skill}`}>
                  <strong className="mono">{item.skill}</strong> executables: <code className="mono">{item.paths.join(", ")}</code>
                </li>)}
                {preview.modified.filter(m => m.addedExternalRefs.length > 0).map(item => <li key={`ext:${item.skill.name}`}>
                  <strong className="mono">{item.skill.name}</strong> external refs: <code className="mono">{item.addedExternalRefs.join(", ")}</code>
                </li>)}
                {preview.added.filter(a => (a.externalRefs ?? []).length > 0).map(item => <li key={`add-ext:${item.path}`}>
                  <strong className="mono">{item.name}</strong> external refs: <code className="mono">{(item.externalRefs ?? []).join(", ")}</code>
                </li>)}
              </ul>
            </div>
          </div>
        </div>}

        {hasImpact && <div className="settings-banner settings-banner-amber skill-review-impact" role="status">
          <div className="settings-banner-left">
            <Icon name="warning" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">Removed skills affect existing configurations</div>
              <ul className="skill-review-list">
                {preview.impactedProfiles.map(mp => <li key={mp.id}>
                  Machine Profile <strong>{mp.name}</strong>: removes <code className="mono">{mp.removedSkills.join(", ")}</code>
                </li>)}
                {preview.impactedTeams.map(tr => <li key={`${tr.teamId}:${tr.roleId}`}>
                  {tr.projectName ? `${tr.projectName} · ` : ""}Team <strong>{tr.teamName}</strong> ({tr.roleName}): removes <code className="mono">{tr.removedSkills.join(", ")}</code>
                </li>)}
              </ul>
              <p className="settings-xs-copy">Running Worktrees keep their frozen copies unaffected; updates apply to new Worktrees and future Machine syncs.</p>
            </div>
          </div>
        </div>}

        {preview.conflicts.length > 0 && <div className="settings-banner settings-banner-amber" role="status">
          <div className="settings-banner-left">
            <Icon name="alert-circle" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">New conflicts in target commit</div>
              <ul className="skill-review-list">
                {preview.conflicts.map(c => <li key={`${c.path}:${c.skill}`}>
                  <strong className="mono">{c.skill}</strong>: {conflictText(c.conflict, packs)}
                </li>)}
              </ul>
            </div>
          </div>
        </div>}

        {preview.added.length > 0 && <section className="skill-review-section">
          <h4>Added ({preview.added.length})</h4>
          <p className="settings-xs-copy">New skills stay disabled by default until you enable them after pinning.</p>
          <ul className="skill-review-diff-list">
            {preview.added.map(skill => <li key={skill.path} className="skill-review-diff-item">
              <div className="skill-review-diff-head">
                <strong className="mono">{skill.name}</strong>
                <code className="settings-xs-copy">{skill.path}</code>
                {skill.manualOnly && <span className="badge">Manual only</span>}
                <SkillSecurityBadges skill={skill} />
              </div>
              {skill.description && <p className="settings-xs-copy">{skill.description}</p>}
            </li>)}
          </ul>
        </section>}

        {preview.modified.length > 0 && <section className="skill-review-section">
          <h4>Modified ({preview.modified.length})</h4>
          <ul className="skill-review-diff-list">
            {preview.modified.map(mod => <li key={mod.skill.path} className="skill-review-diff-item">
              <div className="skill-review-diff-head">
                <strong className="mono">{mod.skill.name}</strong>
                <code className="settings-xs-copy">{mod.skill.path}</code>
                {mod.skill.manualOnly && <span className="badge">Manual only</span>}
                <SkillSecurityBadges skill={mod.skill} />
              </div>
              {mod.previousDescription !== mod.skill.description && <div className="skill-review-desc-diff">
                {mod.previousDescription && <div className="settings-xs-copy">Before: {mod.previousDescription}</div>}
                {mod.skill.description && <div className="settings-xs-copy">After: {mod.skill.description}</div>}
              </div>}
              {(mod.addedScripts.length > 0 || mod.modifiedScripts.length > 0 || mod.removedScripts.length > 0 || mod.addedExecutables.length > 0) && (
                <div className="skill-review-file-changes">
                  {mod.addedScripts.map(p => <span key={`add:${p}`} className="badge badge-amber">+ script {p}</span>)}
                  {mod.modifiedScripts.map(p => <span key={`mod:${p}`} className="badge badge-amber">~ script {p}</span>)}
                  {mod.removedScripts.map(p => <span key={`rem:${p}`} className="badge">- script {p}</span>)}
                  {mod.addedExecutables.map(p => <span key={`exe:${p}`} className="badge badge-red">+ exec {p}</span>)}
                </div>
              )}
            </li>)}
          </ul>
        </section>}

        {preview.removed.length > 0 && <section className="skill-review-section">
          <h4>Removed ({preview.removed.length})</h4>
          <ul className="skill-review-diff-list">
            {preview.removed.map(skill => <li key={skill.path} className="skill-review-diff-item">
              <div className="skill-review-diff-head">
                <strong className="mono">{skill.name}</strong>
                <code className="settings-xs-copy">{skill.path}</code>
              </div>
              {skill.description && <p className="settings-xs-copy">{skill.description}</p>}
            </li>)}
          </ul>
        </section>}

        {preview.added.length === 0 && preview.modified.length === 0 && preview.removed.length === 0 && (
          <p className="dim-copy">No skill changes between @{shortCommit(preview.currentCommit)} and @{shortCommit(preview.targetCommit)}.</p>
        )}
      </>}
    </div>

    <div className="modal-foot">
      <button type="button" className="btn btn-sm" disabled={busy} onClick={onClose}>Cancel</button>
      <button
        type="button"
        className="btn btn-primary btn-sm"
        disabled={busy || loading || !!error || !preview || !targetCommit}
        onClick={() => onConfirmPin(targetCommit)}
      >
        {busy ? "Pinning..." : "Pin & Sync"}
      </button>
    </div>
  </ModalDialog>;
}

export function SkillDetailModal({
  client,
  pack,
  skill,
  snapshot,
  onClose,
}: {
  client: ControlClient;
  pack: SkillPack;
  skill: PackSkill;
  snapshot: Snapshot;
  onClose(): void;
}) {
  const machineName = useMachineLabel(client, snapshot.machines);
  const referencingTeams = snapshot.teams.filter(team =>
    team.projectId && team.config.roles.some(role => role.skills.some(sel => sel.packId === pack.id && sel.skill === skill.name)),
  );
  const referencingProfiles = snapshot.machineProfiles.filter(profile =>
    profile.config.skills.some(sel => sel.packId === pack.id && sel.skill === skill.name),
  );
  const installs = pack.installations.filter(row => row.skill === skill.name);

  return <ModalDialog aria-label={`Skill details for ${skill.name}`} className="skill-detail-dialog" dismissOnBackdrop onDismiss={onClose}>
    <div className="modal-head">
      <div className="skill-review-head-copy">
        <strong className="mono">{skill.name}</strong>
        <span className="badge">{pack.config.name}</span>
        <span className="badge badge-mono">@{shortCommit(pack.config.lockedCommit)}</span>
        {skill.manualOnly && <span className="badge">Manual only</span>}
      </div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onClose}>
        <Icon name="close" size={14} />
      </button>
    </div>
    <div className="modal-body skill-detail-body">
      <p>{skill.description || "No description declared in SKILL.md front matter."}</p>

      <div className="skill-detail-kv">
        <div><span className="settings-xs-copy">Relative path</span><code className="mono">{skill.path}</code></div>
        <div><span className="settings-xs-copy">Bundle size</span><span>{skill.fileCount ?? 1} file{(skill.fileCount ?? 1) === 1 ? "" : "s"} · {formatBytes(skill.totalBytes ?? 0)}</span></div>
        <div><span className="settings-xs-copy">Invocation</span><span>{skill.manualOnly ? "Manual only (disable-model-invocation: true)" : "Automatic & manual"}</span></div>
        <div><span className="settings-xs-copy">Status</span><span>{skill.conflict ? conflictText(skill.conflict, snapshot.skillPacks) : skill.enabled ? "Enabled" : "Disabled"}</span></div>
      </div>

      <section className="skill-review-section">
        <h4>Security audit</h4>
        {!(skill.scriptPaths?.length || skill.executablePaths?.length || skill.externalRefs?.length)
          ? <p className="settings-xs-copy">Markdown only — no scripts, executables, or parent-directory references detected.</p>
          : <ul className="skill-review-list">
            {(skill.scriptPaths ?? []).length > 0 && <li>Scripts: <code className="mono">{(skill.scriptPaths ?? []).join(", ")}</code></li>}
            {(skill.executablePaths ?? []).length > 0 && <li>Executables: <code className="mono">{(skill.executablePaths ?? []).join(", ")}</code></li>}
            {(skill.externalRefs ?? []).length > 0 && <li>External refs: <code className="mono">{(skill.externalRefs ?? []).join(", ")}</code></li>}
          </ul>}
      </section>

      <section className="skill-review-section">
        <h4>Used by</h4>
        <div className="skill-detail-tags">
          {referencingProfiles.map(profile => <span key={profile.id} className="badge badge-blue">Profile: {profile.config.name}</span>)}
          {referencingTeams.map(team => <span key={team.id} className="badge">Team: {team.config.name}</span>)}
          {referencingProfiles.length === 0 && referencingTeams.length === 0 && <span className="dim-copy">Not explicitly pinned to a Machine Profile or Team Role yet.</span>}
        </div>
      </section>

      {installs.length > 0 && <section className="skill-review-section">
        <h4>Machine sync status</h4>
        <div className="skill-detail-tags">
          {installs.map(row => <span key={`${row.machineId}:${row.cli}`} className={row.status === "synced" || row.status === "syncedGlobal" ? "badge badge-green" : row.status === "usingLocal" ? "badge badge-cyan" : row.status === "missing" ? "badge badge-red" : "badge badge-amber"}>
            {machineName(row.machineId)} · {row.cli}: {syncLabels[row.status]}
          </span>)}
        </div>
      </section>}
    </div>
    <div className="modal-foot">
      <button type="button" className="btn btn-sm" onClick={onClose}>Close</button>
    </div>
  </ModalDialog>;
}

export function BuiltInGuideModal({ guide, onClose }: { guide: BuiltInGuide; onClose(): void }) {
  const [selectedRef, setSelectedRef] = useState<string>("");
  const currentRef = guide.references.find(ref => ref.name === selectedRef);
  return <ModalDialog aria-label={`Built-in Guide: ${guide.title}`} className="skill-detail-dialog" dismissOnBackdrop onDismiss={onClose}>
    <div className="modal-head">
      <div className="skill-review-head-copy">
        <Icon name="book" size={16} />
        <strong>{guide.title}</strong>
        <span className="badge badge-mono">{guide.topic}</span>
        <span className="badge">Read-only</span>
      </div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onClose}>
        <Icon name="close" size={14} />
      </button>
    </div>
    <div className="modal-body skill-detail-body">
      <p className="dim-copy">{guide.summary}</p>
      <div className="skills-guide-cmd">
        <span className="settings-xs-copy">CLI command</span>
        <code className="mono">
          {currentRef ? `trp guide get ${guide.topic} --reference ${currentRef.name}` : `trp guide get ${guide.topic}`}
        </code>
      </div>
      {guide.references.length > 0 && <div className="skills-filter-pills" role="tablist" aria-label="Guide sections">
        <button
          type="button"
          role="tab"
          aria-selected={selectedRef === ""}
          className={selectedRef === "" ? "skills-filter-pill active" : "skills-filter-pill"}
          onClick={() => setSelectedRef("")}
        >
          Overview stub
        </button>
        {guide.references.map(ref => <button
          key={ref.name}
          type="button"
          role="tab"
          aria-selected={selectedRef === ref.name}
          className={selectedRef === ref.name ? "skills-filter-pill active" : "skills-filter-pill"}
          onClick={() => setSelectedRef(ref.name)}
        >
          {ref.title}
        </button>)}
      </div>}
      <pre className="skills-codex-preview">{currentRef ? currentRef.content : guide.stubContent}</pre>
    </div>
    <div className="modal-foot">
      <button type="button" className="btn btn-sm" onClick={onClose}>Close</button>
    </div>
  </ModalDialog>;
}

export const unavailableLabels: Record<SkillUnavailableReason, string> = {
  packDeleted: "Pack deleted",
  notInPack: "Not in pack",
  disabled: "Disabled or conflicted",
  notOnMachine: "Not synced on machine",
};

export function pickable(skill: PackSkill): boolean {
  return skill.enabled && !skill.conflict;
}

export function selectionKey(selection: SkillSelection): string {
  return `${selection.packId}\n${selection.skill}`;
}

export function sameSelection(a: SkillSelection): (b: SkillSelection) => boolean {
  const key = selectionKey(a);
  return b => selectionKey(b) === key;
}

export function skillHasScripts(skill: PackSkill): boolean {
  return (skill.scriptPaths ?? []).length > 0
    || (skill.executablePaths ?? []).length > 0
    || (skill.externalRefs ?? []).length > 0;
}

export function packNameSuffix(packs: SkillPack[], id: string): string {
  const pack = packs.find(item => item.id === id);
  return pack ? ` (${pack.config.name})` : "";
}

export function selectionProblem(packs: SkillPack[], selection: SkillSelection): SkillUnavailableReason | undefined {
  const pack = packs.find(item => item.id === selection.packId);
  if (!pack) return "packDeleted";
  const skill = pack.skills.find(item => item.name === selection.skill);
  if (!skill) return "notInPack";
  if (!pickable(skill)) return "disabled";
}

type ProfileCatalogFilter = "all" | "safe" | "unselected";

export function MachineProfileModal({
  client,
  snapshot,
  editing,
  onSaved,
  onClose,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  editing: MachineProfile | "new";
  onSaved(profileId: string, name: string, syncWarning?: string): void;
  onClose(): void;
}) {
  const machineName = useMachineLabel(client, snapshot.machines);
  const existing = editing === "new" ? null : editing;
  const [name, setName] = useState(existing?.config.name ?? "");
  const [skills, setSkills] = useState<SkillSelection[]>(existing?.config.skills ?? []);
  const [assignedMachineIds, setAssignedMachineIds] = useState<string[]>(() =>
    existing ? snapshot.machines.filter(m => m.config.profileId === existing.id).map(m => m.id) : [],
  );
  const [query, setQuery] = useState("");
  const deferredQuery = useDeferredValue(query);
  const [filter, setFilter] = useState<ProfileCatalogFilter>("all");
  const [activePackId, setActivePackId] = useState<string>("all");
  const [collapsedPacks, setCollapsedPacks] = useState<Record<string, boolean>>({});
  const [searchCollapsed, setSearchCollapsed] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const selectedKeys = new Set(skills.map(selectionKey));
  const invalidSelections = skills.flatMap(selection => {
    const reason = selectionProblem(snapshot.skillPacks, selection);
    return reason ? [{ selection, reason }] : [];
  });
  const invalidKeySet = new Set(invalidSelections.map(item => selectionKey(item.selection)));
  const hasDeletedPackSelection = invalidSelections.some(item => item.reason === "packDeleted");
  const validSelected = skills.filter(selection => !invalidKeySet.has(selectionKey(selection)));

  const availablePacks = snapshot.skillPacks
    .map(pack => {
      const packSkills = pack.skills.filter(pickable);
      const selectedCount = packSkills.filter(skill => selectedKeys.has(selectionKey({ packId: pack.id, skill: skill.name }))).length;
      return { pack, skills: packSkills, selectedCount };
    })
    .filter(group => group.skills.length > 0);
  const totalPickableCount = availablePacks.reduce((sum, group) => sum + group.skills.length, 0);
  const effectivePackId = activePackId === "all" || availablePacks.some(group => group.pack.id === activePackId)
    ? activePackId
    : "all";

  const groupedSelected = availablePacks
    .map(group => ({
      pack: group.pack,
      items: group.skills.filter(skill => selectedKeys.has(selectionKey({ packId: group.pack.id, skill: skill.name }))),
    }))
    .filter(group => group.items.length > 0);

  const clashMachinesBySkill = new Map<string, string[]>();
  if (assignedMachineIds.length > 0) {
    const assignedSet = new Set(assignedMachineIds);
    for (const pack of snapshot.skillPacks) {
      for (const row of pack.installations) {
        if (row.status !== "conflict") continue;
        const resolvedId = findMachine(snapshot.machines, row.machineId)?.id ?? row.machineId;
        if (!assignedSet.has(resolvedId)) continue;
        const key = selectionKey({ packId: pack.id, skill: row.skill });
        const list = clashMachinesBySkill.get(key) ?? [];
        const label = machineName(resolvedId);
        if (!list.includes(label)) list.push(label);
        clashMachinesBySkill.set(key, list);
      }
    }
  }

  const trimmedQuery = deferredQuery.trim().toLowerCase();
  const hasQuery = trimmedQuery.length > 0;
  const visiblePacks = effectivePackId === "all"
    ? availablePacks
    : availablePacks.filter(group => group.pack.id === effectivePackId);

  const filteredPackGroups = visiblePacks
    .map(group => {
      const matched = group.skills.filter(skill => {
        if (hasQuery) {
          const hit = skill.name.toLowerCase().includes(trimmedQuery)
            || skill.description.toLowerCase().includes(trimmedQuery)
            || skill.path.toLowerCase().includes(trimmedQuery)
            || group.pack.config.name.toLowerCase().includes(trimmedQuery);
          if (!hit) return false;
        }
        if (filter === "safe" && skillHasScripts(skill)) return false;
        if (filter === "unselected" && selectedKeys.has(selectionKey({ packId: group.pack.id, skill: skill.name }))) return false;
        return true;
      });
      return { ...group, matched };
    })
    .filter(group => group.matched.length > 0);

  const initialValidKeys = existing
    ? new Set(existing.config.skills.filter(sel => !selectionProblem(snapshot.skillPacks, sel)).map(selectionKey))
    : null;
  let addedCount = 0;
  let removedCount = 0;
  if (initialValidKeys) {
    const currentValidKeys = new Set(validSelected.map(selectionKey));
    for (const key of currentValidKeys) if (!initialValidKeys.has(key)) addedCount += 1;
    for (const key of initialValidKeys) if (!currentValidKeys.has(key)) removedCount += 1;
  }

  function isPackCollapsed(packId: string): boolean {
    if (hasQuery) return !!searchCollapsed[`${trimmedQuery}\n${packId}`];
    return !!collapsedPacks[packId];
  }

  function togglePackCollapse(packId: string) {
    if (hasQuery) {
      const key = `${trimmedQuery}\n${packId}`;
      setSearchCollapsed(prev => ({ ...prev, [key]: !prev[key] }));
    } else {
      setCollapsedPacks(prev => ({ ...prev, [packId]: !prev[packId] }));
    }
  }

  function toggleSkill(packId: string, skillName: string) {
    const target: SkillSelection = { packId, skill: skillName };
    setSkills(prev => (
      prev.some(sameSelection(target))
        ? prev.filter(item => !sameSelection(target)(item))
        : [...prev, target]
    ));
  }

  function selectSkillsInPack(packId: string, list: PackSkill[]) {
    setSkills(prev => {
      const seen = new Set(prev.map(selectionKey));
      const additions = list
        .filter(skill => !seen.has(selectionKey({ packId, skill: skill.name })))
        .map(skill => ({ packId, skill: skill.name }));
      return additions.length > 0 ? [...prev, ...additions] : prev;
    });
  }

  function clearSkillsInPack(packId: string, list: PackSkill[]) {
    const dropKeys = new Set(list.map(skill => selectionKey({ packId, skill: skill.name })));
    setSkills(prev => prev.filter(item => !dropKeys.has(selectionKey(item))));
  }

  function removeSelection(selection: SkillSelection) {
    setSkills(prev => prev.filter(item => !sameSelection(selection)(item)));
    if (error) setError("");
  }

  function clearAllValid() {
    setSkills(prev => prev.filter(item => invalidKeySet.has(selectionKey(item))));
  }

  function removeAllInvalid() {
    setSkills(prev => prev.filter(item => !invalidKeySet.has(selectionKey(item))));
    if (error) setError("");
  }

  function clearSearch() {
    setQuery("");
    setSearchCollapsed({});
  }

  function resetFilters() {
    setQuery("");
    setFilter("all");
    setActivePackId("all");
    setSearchCollapsed({});
  }

  function toggleMachine(id: string) {
    setAssignedMachineIds(prev => prev.includes(id) ? prev.filter(item => item !== id) : [...prev, id]);
  }

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    if (busy) return;
    const trimmed = name.trim();
    if (!trimmed) return setError("Enter a Machine Profile name.");
    if (hasDeletedPackSelection) return setError("Remove selections from deleted packs before saving.");
    setBusy(true);
    setError("");
    try {
      const config = { name: trimmed, skills };
      const saved = existing
        ? await client.call("machineProfile.update", { id: existing.id, config })
        : await client.call("machineProfile.create", config);
      const syncErrors: string[] = [];
      for (const machine of snapshot.machines) {
        const shouldAssign = assignedMachineIds.includes(machine.id);
        const currentlyAssigned = machine.config.profileId === saved.id;
        if (shouldAssign && !currentlyAssigned) {
          try {
            await client.call("machine.syncSkills", { machineId: machine.id, profileId: saved.id });
          } catch (err) {
            syncErrors.push(`${machineName(machine.id)}: ${err instanceof Error ? err.message : String(err)}`);
          }
        } else if (!shouldAssign && currentlyAssigned) {
          try {
            await client.call("machine.update", { id: machine.id, config: { ...machine.config, profileId: null } });
          } catch (err) {
            syncErrors.push(`${machineName(machine.id)}: ${err instanceof Error ? err.message : String(err)}`);
          }
        }
      }
      onSaved(saved.id, trimmed, syncErrors.length ? syncErrors.join("; ") : undefined);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return <ModalDialog
    aria-label={existing ? `Edit Machine Profile ${existing.config.name}` : "New Machine Profile"}
    className="mp-modal-dialog"
    dismissOnBackdrop
    busy={busy}
    onDismiss={() => { if (!busy) onClose(); }}
    initialFocus="#mp-name"
  >
    <div className="modal-head">
      <div className="mp-head-title-group">
        <strong>{existing ? "Edit Machine Profile" : "New Machine Profile"}</strong>
        {existing && <span className="badge badge-mono mp-head-name" title={name.trim() || existing.config.name}>{name.trim() || existing.config.name}</span>}
      </div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={busy} onClick={() => { if (!busy) onClose(); }}>
        <Icon name="close" size={14} />
      </button>
    </div>

    <form id="mp-form" className="mp-workbench-form" onSubmit={event => void submit(event)}>
      <div className="mp-top-bar">
        <div className="mp-name-field">
          <label htmlFor="mp-name">Profile name</label>
          <input
            id="mp-name"
            className="input input-sm"
            required
            disabled={busy}
            value={name}
            placeholder="e.g. Dev Linux"
            onChange={event => {
              setName(event.currentTarget.value);
              if (error) setError("");
            }}
          />
        </div>
        <span className="mp-top-guide">Pick skills on the left; review synced set and target machines on the right.</span>
      </div>

      {error && <div role="alert" className="inline-alert mp-submit-error">{error}</div>}

      <div className="mp-split">
        <section className="mp-left" aria-label="Available skills catalog">
          <div className="mp-toolbar">
            <div className="mp-toolbar-row">
              <div className="mp-search-wrap">
                <Icon name="search" size={14} className="mp-search-icon" />
                <input
                  type="search"
                  aria-label="Search skills"
                  className="input input-sm mp-search-input"
                  value={query}
                  placeholder={`Search ${totalPickableCount} skills by name, description, or pack...`}
                  onKeyDown={event => {
                    if (event.key === "Enter" && !event.nativeEvent.isComposing) event.preventDefault();
                  }}
                  onChange={event => {
                    const next = event.currentTarget.value;
                    setQuery(next);
                    if (!next.trim()) setSearchCollapsed({});
                  }}
                />
                {query && <button
                  type="button"
                  className="mp-search-clear"
                  aria-label="Clear search"
                  onClick={clearSearch}
                >
                  <Icon name="close" size={14} />
                </button>}
              </div>
              <div className="mp-segmented" role="group" aria-label="Filter skills">
                {([
                  { value: "all", label: "All" },
                  { value: "safe", label: "Safe only" },
                  { value: "unselected", label: "Unselected" },
                ] as const).map(option => <button
                  key={option.value}
                  type="button"
                  aria-pressed={filter === option.value}
                  className={`mp-seg-btn${filter === option.value ? " active" : ""}`}
                  onClick={() => setFilter(option.value)}
                >
                  {option.label}
                </button>)}
              </div>
            </div>

            {availablePacks.length > 1 && <div className="mp-pack-pills" role="tablist" aria-label="Filter by Skill Pack">
              <button
                type="button"
                role="tab"
                aria-selected={effectivePackId === "all"}
                className={`mp-pack-pill${effectivePackId === "all" ? " active" : ""}`}
                onClick={() => setActivePackId("all")}
              >
                <span>All packs</span>
                <span className="mp-pack-pill-count">{totalPickableCount}</span>
              </button>
              {availablePacks.map(group => <button
                key={group.pack.id}
                type="button"
                role="tab"
                aria-selected={effectivePackId === group.pack.id}
                className={`mp-pack-pill${effectivePackId === group.pack.id ? " active" : ""}`}
                onClick={() => setActivePackId(group.pack.id)}
              >
                <span className="mp-pack-pill-name" title={group.pack.config.name}>{group.pack.config.name}</span>
                <span className={`mp-pack-pill-count${group.selectedCount > 0 ? " has-selected" : ""}`}>
                  {group.selectedCount}/{group.skills.length}
                </span>
              </button>)}
            </div>}
          </div>

          <div className="mp-catalog-scroll">
            {availablePacks.length === 0 ? <div className="mp-empty-state">
              <p>No enabled skills available yet.</p>
              <p className="settings-xs-copy">Enable skills in 1. Skill Packs first, then assign them to this Machine Profile.</p>
            </div> : filteredPackGroups.length === 0 ? <div className="mp-empty-state">
              <p>No skills match the current filters.</p>
              <button type="button" className="btn btn-xs" onClick={resetFilters}>Reset filters</button>
            </div> : filteredPackGroups.map(group => {
              const collapsed = isPackCollapsed(group.pack.id);
              const selectedVisibleCount = group.matched.filter(skill => selectedKeys.has(selectionKey({ packId: group.pack.id, skill: skill.name }))).length;
              const allVisibleSelected = selectedVisibleCount === group.matched.length;
              const isSubset = hasQuery || filter !== "all";
              return <section key={group.pack.id} className="mp-pack-group" aria-label={`Pack ${group.pack.config.name}`}>
                <div className="mp-pack-head">
                  <button
                    type="button"
                    className="mp-pack-toggle"
                    aria-expanded={!collapsed}
                    onClick={() => togglePackCollapse(group.pack.id)}
                  >
                    <Icon name={collapsed ? "chevron-right" : "chevron-down"} size={14} />
                    <span className="mp-pack-name">{group.pack.config.name}</span>
                    <span className={group.selectedCount > 0 ? "badge badge-blue" : "badge"}>
                      {group.selectedCount} / {group.skills.length}
                    </span>
                  </button>
                  <div className="mp-pack-actions">
                    {!allVisibleSelected && <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      disabled={busy}
                      onClick={() => selectSkillsInPack(group.pack.id, group.matched)}
                    >
                      {isSubset ? "Select matching" : "Select all"}
                    </button>}
                    {selectedVisibleCount > 0 && <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      disabled={busy}
                      onClick={() => clearSkillsInPack(group.pack.id, group.matched)}
                    >
                      Clear
                    </button>}
                  </div>
                </div>

                {!collapsed && <div className="mp-skill-list">
                  {group.matched.map(skill => {
                    const key = selectionKey({ packId: group.pack.id, skill: skill.name });
                    const checked = selectedKeys.has(key);
                    const desc = skill.description || skill.path;
                    const clashMachines = clashMachinesBySkill.get(key);
                    const hasScripts = skillHasScripts(skill);
                    return <label key={skill.name} className={`mp-skill-row${checked ? " selected" : ""}`}>
                      <input
                        type="checkbox"
                        checked={checked}
                        disabled={busy}
                        onChange={() => toggleSkill(group.pack.id, skill.name)}
                      />
                      <div className="mp-skill-row-main">
                        <span className="mp-skill-slug mono" title={skill.name}>{skill.name}</span>
                        <span className="mp-skill-desc" title={desc}>{desc}</span>
                      </div>
                      <div className="mp-skill-badges">
                        {clashMachines && clashMachines.length > 0 && (
                          <span className="badge badge-amber" title={`Local copy conflicts on ${clashMachines.join(", ")}`}>Clash</span>
                        )}
                        {hasScripts && (
                          <span className="badge badge-amber" title="Contains scripts, executables, or external path references">Scripts</span>
                        )}
                        {skill.manualOnly && (
                          <span className="badge badge-violet" title="Manual invocation only (disable-model-invocation: true)">Manual</span>
                        )}
                      </div>
                    </label>;
                  })}
                </div>}
              </section>;
            })}
          </div>
        </section>

        <aside className="mp-right" aria-label="Selected skills and machine assignment">
          <div className="mp-right-section mp-right-selected">
            <div className="mp-section-head">
              <span className="mp-section-title">
                <span>Selected</span>
                <span className={validSelected.length > 0 ? "badge badge-blue" : "badge"}>{validSelected.length}</span>
              </span>
              {validSelected.length > 0 && <button
                type="button"
                className="btn btn-ghost btn-xs"
                disabled={busy}
                onClick={clearAllValid}
              >
                Clear all
              </button>}
            </div>

            <div className="mp-manifest-scroll">
              {invalidSelections.length > 0 && <div className="mp-invalid-banner" role="alert" aria-label="Invalid skill selections">
                <div className="mp-invalid-head">
                  <span className="mp-invalid-title">
                    <Icon name="warning" size={14} />
                    <span>{invalidSelections.length} unavailable selection{invalidSelections.length === 1 ? "" : "s"}</span>
                  </span>
                  <button type="button" className="btn btn-xs" disabled={busy} onClick={removeAllInvalid}>Remove all</button>
                </div>
                <div className="mp-invalid-list">
                  {invalidSelections.map(({ selection, reason }) => <div key={selectionKey(selection)} className="mp-invalid-item">
                    <span className="mp-invalid-copy">
                      <span className="mono">{selection.skill}</span>
                      <span>{packNameSuffix(snapshot.skillPacks, selection.packId)}: {unavailableLabels[reason]}</span>
                    </span>
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      disabled={busy}
                      onClick={() => removeSelection(selection)}
                    >
                      Remove
                    </button>
                  </div>)}
                </div>
                {hasDeletedPackSelection && <p className="mp-invalid-hint">Remove selections from deleted packs before saving.</p>}
              </div>}

              {groupedSelected.length === 0 ? <p className="mp-manifest-empty">
                None selected — machines using this profile do not sync skills.
              </p> : groupedSelected.map(group => <div key={group.pack.id} className="mp-manifest-group">
                <div className="mp-manifest-pack-head">
                  <span className="mp-manifest-pack-name" title={group.pack.config.name}>{group.pack.config.name}</span>
                  <span>{group.items.length}</span>
                </div>
                <div className="mp-manifest-list">
                  {group.items.map(skill => <div key={skill.name} className="mp-manifest-item">
                    <span className="mp-manifest-name mono" title={`${skill.name} — ${skill.description || skill.path}`}>
                      {skill.name}
                    </span>
                    <button
                      type="button"
                      className="mp-manifest-remove"
                      aria-label={`Remove ${skill.name}`}
                      disabled={busy}
                      onClick={() => removeSelection({ packId: group.pack.id, skill: skill.name })}
                    >
                      <Icon name="close" size={14} />
                    </button>
                  </div>)}
                </div>
              </div>)}
            </div>
          </div>

          <div className="mp-right-section mp-right-machines">
            <div className="mp-section-head">
              <span className="mp-section-title">Assign to Machines</span>
              <span className="badge">{assignedMachineIds.length}/{snapshot.machines.length}</span>
            </div>
            {snapshot.machines.length === 0 ? <p className="mp-manifest-empty">No Machines registered yet.</p>
              : <div className="mp-machines-list">
                {snapshot.machines.map(machine => {
                  const checked = assignedMachineIds.includes(machine.id);
                  const online = machine.connection === "online";
                  const wasAssignedToThis = !!existing && machine.config.profileId === existing.id;
                  const hasOtherProfileId = !!machine.config.profileId && machine.config.profileId !== existing?.id;
                  const otherProfileRecord = hasOtherProfileId
                    ? snapshot.machineProfiles.find(p => p.id === machine.config.profileId)
                    : undefined;
                  const otherProfile = otherProfileRecord?.config.name;
                  const hasDeletedProfile = hasOtherProfileId && !otherProfileRecord;
                  return <label key={machine.id} className={`mp-machine-check mp-machine-card${checked ? " checked" : ""}`}>
                    <input type="checkbox" checked={checked} disabled={busy} onChange={() => toggleMachine(machine.id)} />
                    <div className="mp-machine-info">
                      <div className="mp-machine-top">
                        <span className={`mp-status-dot ${online ? "online" : "offline"}`} aria-hidden="true" />
                        <span className="mp-machine-label" title={machineName(machine.id)}>{machineName(machine.id)}</span>
                        {!online && <span className="badge">offline</span>}
                      </div>
                      {checked && otherProfile ? (
                        <span className="mp-machine-sub mp-machine-replace">
                          Replaces &quot;{otherProfile}&quot;{!online ? " · queues until reconnect" : ""}
                        </span>
                      ) : checked && hasDeletedProfile ? (
                        <span className="mp-machine-sub mp-machine-replace">
                          Replaces deleted profile ({machine.config.profileId}){!online ? " · queues until reconnect" : ""}
                        </span>
                      ) : !checked && otherProfile ? (
                        <span className="mp-machine-sub">
                          (currently {otherProfile}){!online ? " · queues on reconnect" : ""}
                        </span>
                      ) : !checked && hasDeletedProfile ? (
                        <span className="mp-machine-sub mp-machine-replace">
                          Deleted profile ({machine.config.profileId}){!online ? " · offline" : ""}
                        </span>
                      ) : !checked && wasAssignedToThis ? (
                        <span className="mp-machine-sub">
                          Unassigns on save{!online ? " · queues until reconnect" : ""}
                        </span>
                      ) : !online ? (
                        <span className="mp-machine-sub">
                          {checked ? "Sync queues until reconnect" : "Offline · sync queues on reconnect"}
                        </span>
                      ) : checked ? (
                        <span className="mp-machine-sub">Syncs immediately on save</span>
                      ) : (
                        <span className="mp-machine-sub">Not assigned to a profile</span>
                      )}
                    </div>
                  </label>;
                })}
              </div>}
          </div>
        </aside>
      </div>
    </form>

    <div className="modal-foot mp-modal-foot">
      <div className="mp-foot-meta" role="status" aria-atomic="true">
        <span>
          <strong>{validSelected.length}</strong> {validSelected.length === 1 ? "skill" : "skills"} · Syncs to <strong>{assignedMachineIds.length}</strong> {assignedMachineIds.length === 1 ? "machine" : "machines"}
        </span>
        {existing && (addedCount > 0 || removedCount > 0) && (
          <span className="badge badge-blue">
            {addedCount > 0 ? `+${addedCount}` : ""}
            {addedCount > 0 && removedCount > 0 ? " / " : ""}
            {removedCount > 0 ? `-${removedCount}` : ""}
          </span>
        )}
      </div>
      <div className="mp-foot-actions">
        <button type="button" className="btn btn-sm" disabled={busy} onClick={() => { if (!busy) onClose(); }}>Cancel</button>
        <button type="submit" form="mp-form" className="btn btn-primary btn-sm" disabled={busy}>{busy ? "Saving..." : "Save profile"}</button>
      </div>
    </div>
  </ModalDialog>;
}

const CONFLICT_OPTIONS: { value: SkillConflictResolution; label: string; title: string }[] = [
  {
    value: "syncGlobal",
    label: "Sync global",
    title: "Backup local & link global CLI to Troupe (works in Troupe & standalone CLI)",
  },
  {
    value: "troupeOnly",
    label: "Troupe only",
    title: "Backup & remove from global CLI (Role-isolated inside Troupe only)",
  },
  {
    value: "keepLocal",
    label: "Keep local",
    title: "Leave local copy untouched on this Machine only",
  },
  {
    value: "removeFromProfile",
    label: "Remove",
    title: "Exclude from Machine Profile without touching local files",
  },
];

function defaultResolutionFor(item: SkillConflictItem): SkillConflictResolution {
  if (item.currentStatus === "usingLocal") return "keepLocal";
  if (item.currentStatus === "syncedGlobal") return "syncGlobal";
  if (item.currentStatus === "synced") return "troupeOnly";
  return item.recommended;
}

function canKeepLocal(item: SkillConflictItem): boolean {
  return item.paths.some(path => !path.managedByTroupe);
}

const KEEP_LOCAL_DISABLED_HINT = "No local non-Troupe copy on disk; restore backup first to use Keep local.";

function diffKindBadge(item: SkillConflictItem): { className: string; label: string } {
  switch (item.diffKind) {
    case "identical": return { className: "badge badge-green", label: "Identical" };
    case "changed": return { className: "badge badge-blue", label: "Changed" };
    case "missingLocal": return { className: "badge", label: "No local SKILL.md" };
    case "unreadable": return { className: "badge badge-amber", label: "Unreadable" };
  }
}

export function ResolveSkillConflictsModal({
  client,
  machineId,
  machineLabel,
  focusSkill,
  loading,
  inspect,
  error,
  onRetry,
  onApplied,
  onNotify,
  onClose,
}: {
  client: ControlClient;
  machineId: string;
  machineLabel: string;
  focusSkill?: string;
  loading: boolean;
  inspect: SkillConflictInspectResult | null;
  error: string | null;
  onRetry(): void;
  onApplied(result: SkillConflictResolveResult): void;
  onNotify?: Notify;
  onClose(): void;
}) {
  const [overrides, setOverrides] = useState<Record<string, SkillConflictResolution>>({});
  const [detailOpen, setDetailOpen] = useState<Record<string, boolean>>(() => (
    focusSkill ? { [focusSkill]: true } : {}
  ));
  const [applying, setApplying] = useState(false);
  const [applyError, setApplyError] = useState<string | null>(null);

  const items = inspect?.items ?? [];
  const canRemoveFromProfile = !!inspect?.profileId;
  const anyCanKeepLocal = items.some(canKeepLocal);

  function selectedFor(item: SkillConflictItem): SkillConflictResolution {
    const picked = overrides[item.skill] ?? defaultResolutionFor(item);
    if (picked === "removeFromProfile" && !canRemoveFromProfile) return item.recommended;
    if (picked === "keepLocal" && !canKeepLocal(item)) return item.recommended === "keepLocal" ? "syncGlobal" : item.recommended;
    return picked;
  }

  function setAll(resolution: SkillConflictResolution) {
    if (resolution === "removeFromProfile" && !canRemoveFromProfile) return;
    if (resolution === "keepLocal" && !anyCanKeepLocal) return;
    setOverrides(prev => {
      const next: Record<string, SkillConflictResolution> = { ...prev };
      for (const item of items) {
        if (resolution === "keepLocal" && !canKeepLocal(item)) continue;
        next[item.skill] = resolution;
      }
      return next;
    });
  }

  let countGlobal = 0;
  let countTroupe = 0;
  let countLocal = 0;
  let countRemove = 0;
  for (const item of items) {
    const choice = selectedFor(item);
    if (choice === "syncGlobal") countGlobal += 1;
    else if (choice === "troupeOnly") countTroupe += 1;
    else if (choice === "keepLocal") countLocal += 1;
    else countRemove += 1;
  }

  async function applyResolutions() {
    if (applying || loading || items.length === 0) return;
    setApplying(true);
    setApplyError(null);
    try {
      const decisions = items.map(item => ({
        skill: item.skill,
        resolution: selectedFor(item),
      }));
      const result = await client.call("skillConflict.resolve", { machineId, decisions });
      onApplied(result);
    } catch (err) {
      setApplyError(err instanceof Error ? err.message : String(err));
    } finally {
      setApplying(false);
    }
  }

  async function copyManualCommand() {
    if (!inspect?.manualCommand) return;
    if (!navigator.clipboard?.writeText) {
      onNotify?.("Clipboard is unavailable. Copy the shell command manually.", "error");
      return;
    }
    try {
      await navigator.clipboard.writeText(inspect.manualCommand);
      onNotify?.("Copied safe backup-and-move shell command to clipboard.", "info");
    } catch (err) {
      const detail = err instanceof Error && err.message ? `: ${err.message}` : "";
      onNotify?.(`Could not copy shell command to clipboard${detail}`, "error");
    }
  }

  const removeScopeText = inspect?.profileName
    ? `profile "${inspect.profileName}"${inspect.profileSharedMachines > 1 ? ` (shared by ${inspect.profileSharedMachines} Machines)` : ""}`
    : "the assigned Machine Profile";

  return <ModalDialog
    aria-label="Resolve Skill Conflicts"
    className="skill-resolve-dialog"
    dismissOnBackdrop
    busy={applying}
    onDismiss={() => { if (!applying) onClose(); }}
  >
    <div className="modal-head">
      <div className="skill-resolve-head-copy">
        <div className="skill-review-head-copy">
          <strong>Resolve Skill Conflicts</strong>
          <span className="badge badge-mono">{machineLabel}</span>
          {!loading && !error && <span className={items.length > 0 ? "badge badge-amber" : "badge badge-green"}>{items.length}</span>}
        </div>
        <span className="settings-xs-copy">
          Local skills in personal CLI directories collide with Troupe&apos;s pinned Pack copies. Pick how each skill should work across Troupe and standalone CLI.
        </span>
      </div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={applying} onClick={() => { if (!applying) onClose(); }}>
        <Icon name="close" size={14} />
      </button>
    </div>

    <div className="skill-resolve-legend">
      <div className="skill-resolve-legend-grid">
        <span className="skill-resolve-legend-item">
          <span className="skill-resolve-dot dot-green" aria-hidden="true" />
          <span><strong>Sync global</strong> — Backup local &amp; link global CLI to Troupe (works in Troupe &amp; standalone CLI; visible to all Roles)</span>
        </span>
        <span className="skill-resolve-legend-item">
          <span className="skill-resolve-dot dot-blue" aria-hidden="true" />
          <span><strong>Troupe only</strong> — Backup &amp; remove from global CLI (strictly Role-isolated in Troupe; not in standalone CLI)</span>
        </span>
        <span className="skill-resolve-legend-item">
          <span className="skill-resolve-dot dot-cyan" aria-hidden="true" />
          <span><strong>Keep local</strong> — Keep local copy on this Machine only (other Machines still use Troupe)</span>
        </span>
        <span className="skill-resolve-legend-item">
          <span className="skill-resolve-dot dot-amber" aria-hidden="true" />
          <span><strong>Remove</strong> — Exclude from {removeScopeText} (local files untouched)</span>
        </span>
      </div>
    </div>

    <div className="modal-body skill-resolve-body">
      {applyError && <div role="alert" className="inline-alert">{applyError}</div>}
      {error && <div role="alert" className="inline-alert skill-resolve-error-row">
        <span>{error}</span>
        <button type="button" className="btn btn-xs" disabled={loading || applying} onClick={onRetry}>Retry</button>
      </div>}
      {loading && <div className="skill-resolve-loading" role="status">
        <Icon name="spinner" size={14} className="skill-import-spin" />
        <span>Inspecting local CLI skill directories on {machineLabel}...</span>
      </div>}
      {applying && <div className="skill-resolve-loading" role="status">
        <Icon name="spinner" size={14} className="skill-import-spin" />
        <span>Backing up local paths, applying resolutions, and re-syncing {machineLabel}...</span>
      </div>}

      {!loading && !error && inspect && items.length === 0 && (
        <p className="dim-copy">No unresolved Skill conflicts remain on {machineLabel}.</p>
      )}

      {!loading && !error && items.length > 0 && <div className="skill-resolve-list">
        <div className="skill-resolve-list-head">
          <span>{items.length} skill{items.length === 1 ? "" : "s"} · click Details to inspect paths &amp; diff</span>
          <div className="skill-resolve-batch-actions">
            <span>Set all:</span>
            {CONFLICT_OPTIONS.map(option => {
              const batchDisabled = applying
                || (option.value === "removeFromProfile" && !canRemoveFromProfile)
                || (option.value === "keepLocal" && !anyCanKeepLocal);
              return <button
                key={option.value}
                type="button"
                className={option.value === "syncGlobal" ? "btn btn-xs btn-secondary" : option.value === "removeFromProfile" ? "btn btn-xs btn-ghost" : "btn btn-xs"}
                disabled={batchDisabled}
                title={option.value === "keepLocal" && !anyCanKeepLocal ? KEEP_LOCAL_DISABLED_HINT : option.title}
                onClick={() => setAll(option.value)}
              >
                {option.label}
              </button>;
            })}
          </div>
        </div>

        {items.map(item => {
          const chosen = selectedFor(item);
          const expanded = !!detailOpen[item.skill];
          const badge = diffKindBadge(item);
          return <div key={item.skill} className="skill-resolve-row" data-skill={item.skill}>
            <div className="skill-resolve-row-main">
              <div className="skill-resolve-row-left">
                <div className="skill-resolve-row-top">
                  <strong className="mono">{item.skill}</strong>
                  <span className={badge.className}>{badge.label}</span>
                  <span className="settings-xs-copy">{item.packName} @{shortCommit(item.packCommit)}</span>
                </div>
                <div className="skill-resolve-row-meta">
                  {item.clis.length > 0 && <>
                    <span className="mono">{item.clis.join(" · ")}</span>
                    <span aria-hidden="true">·</span>
                  </>}
                  <span>{item.paths.length} path{item.paths.length === 1 ? "" : "s"}</span>
                  <span aria-hidden="true">·</span>
                  <span>{item.diffSummary}</span>
                </div>
              </div>
              <div className="skill-resolve-row-right">
                <button
                  type="button"
                  className="btn btn-xs btn-ghost"
                  aria-expanded={expanded}
                  onClick={() => setDetailOpen(prev => ({ ...prev, [item.skill]: !prev[item.skill] }))}
                >
                  <span>{expanded ? "Hide" : "Details & diff"}</span>
                  <Icon name={expanded ? "chevron-up" : "chevron-down"} size={14} />
                </button>
                <div className="skill-resolve-seg" role="radiogroup" aria-label={`Resolution for ${item.skill}`}>
                  {CONFLICT_OPTIONS.map(option => {
                    const active = chosen === option.value;
                    const keepLocalUnavailable = option.value === "keepLocal" && !canKeepLocal(item);
                    const disabled = applying
                      || (option.value === "removeFromProfile" && !canRemoveFromProfile)
                      || keepLocalUnavailable;
                    return <button
                      key={option.value}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      disabled={disabled}
                      title={keepLocalUnavailable ? KEEP_LOCAL_DISABLED_HINT : option.title}
                      className={`skill-resolve-seg-btn${active ? ` active-${option.value}` : ""}`}
                      onClick={() => setOverrides(prev => ({ ...prev, [item.skill]: option.value }))}
                    >
                      {option.label}
                    </button>;
                  })}
                </div>
              </div>
            </div>

            {expanded && <div className="skill-resolve-row-detail">
              <div className="skill-resolve-paths">
                {item.paths.length === 0 ? (
                  <span className="dim-copy">No colliding paths currently found on disk.</span>
                ) : item.paths.map((entry, idx) => <div key={`${entry.cli}:${entry.path}:${idx}`} className="skill-resolve-path-row">
                  <span className="skill-resolve-path-cli mono">{entry.cli}</span>
                  <code className="skill-resolve-path-val mono">{entry.path}</code>
                  {entry.kind === "symlink" ? <>
                    <Icon name="arrow-right" size={14} className="skill-resolve-path-arrow" />
                    <code className="skill-resolve-path-target mono">{entry.symlinkTarget ?? ""}</code>
                    <span className="badge">symlink</span>
                    {entry.managedByTroupe && <span className="badge badge-green">Troupe link</span>}
                  </> : <span className="badge">{entry.kind}</span>}
                  {entry.modifiedAt && <span className="settings-xs-copy">· {entry.modifiedAt}</span>}
                </div>)}
              </div>

              {item.diffLines.length > 0 && <div className="skill-diff-box">
                <div className="skill-diff-head">
                  <span><strong>SKILL.md diff</strong> · Local on {machineLabel} vs Pack <code className="mono">{item.packName} @{shortCommit(item.packCommit)}</code></span>
                  <span className={badge.className}>{item.diffSummary}</span>
                </div>
                <div className="skill-diff-lines">
                  {item.diffLines.map((line, index) => (
                    <div key={index} className={`skill-diff-line skill-diff-${line.kind}`}>{line.text}</div>
                  ))}
                </div>
              </div>}
            </div>}
          </div>;
        })}
      </div>}
    </div>

    <div className="modal-foot skill-resolve-foot">
      <div className="skill-resolve-foot-left">
        <span className="settings-xs-copy">
          {countGlobal} Sync global · {countTroupe} Troupe only · {countLocal} Keep local · {countRemove} Remove
        </span>
        {inspect?.manualCommand && (
          <button type="button" className="btn btn-xs btn-ghost" disabled={applying} onClick={() => void copyManualCommand()}>
            <Icon name="copy" size={14} /> Copy command
          </button>
        )}
      </div>
      <div className="skill-resolve-foot-right">
        <button type="button" className="btn btn-sm" disabled={applying} onClick={() => { if (!applying) onClose(); }}>Cancel</button>
        <button
          type="button"
          className="btn btn-primary btn-sm"
          disabled={loading || applying || !!error || items.length === 0}
          onClick={() => void applyResolutions()}
        >
          {applying ? "Applying..." : "Apply"}
        </button>
      </div>
    </div>
  </ModalDialog>;
}
