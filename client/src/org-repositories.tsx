import { useState } from "react";
import type { ControlClient } from "./control-client";
import type { OrgRegistry } from "./generated/contract";
import { useRequest } from "./use-request";

export function orgRegistryLabel({ orgName, config }: OrgRegistry) {
  return orgName && orgName !== config.name ? `${orgName} (${config.name})` : config.name;
}

function urlProblem(url: string) {
  if (!url) return "";
  if (/^-|[\s\x00-\x1f\x7f]/.test(url)) return "Enter a valid Git repository URL.";
  const uri = /^([a-z][a-z0-9+.-]*):\/\/([^/?#]*)/i.exec(url);
  const authority = uri ? uri[2] : url.split("/")[0];
  const at = authority.lastIndexOf("@");
  if (at >= 0 && (/^https?$/i.test(uri?.[1] ?? "") || authority.slice(0, at).includes(":"))) {
    return "Remove embedded credentials from the repository URL.";
  }
  return "";
}

function ConnectRepository({ client }: { client: ControlClient }) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [branch, setBranch] = useState("");
  const { run, error, busy } = useRequest();
  const address = url.trim();
  const problem = urlProblem(address);
  const ready = name.trim() && address && !problem && !busy;
  return <form className="settings-group form-card" onSubmit={event => {
    event.preventDefault();
    if (ready) void run(async () => {
      await client.call("orgRegistry.create", { name: name.trim(), source: { kind: "git", url: address, branch: branch.trim() || null } });
      setName(""); setUrl(""); setBranch("");
    });
  }}>
    <label className="field">Display name<input className="input" name="name" value={name} disabled={busy} required
      onChange={event => setName(event.target.value)} /></label>
    <label className="field">Private Git repository URL<input className="input" name="url" value={url} disabled={busy} required
      aria-invalid={Boolean(problem)} onChange={event => setUrl(event.target.value)} /></label>
    <p className="dim-copy">Git credentials stay on the control machine. Use its SSH key or Git credential helper.</p>
    <label className="field">Optional branch<input className="input" name="branch" placeholder="Repository default"
      value={branch} disabled={busy} onChange={event => setBranch(event.target.value)} /></label>
    {problem && <p role="alert">{problem}</p>}
    {error && <p role="alert">Could not connect. Check the repository URL, branch, and local Git access.</p>}
    <div className="host-actions"><button className="btn btn-primary btn-sm" disabled={!ready}>{busy ? "Connecting..." : "Connect"}</button></div>
  </form>;
}

function RepositoryCard({ client, registry }: { client: ControlClient; registry: OrgRegistry }) {
  const { id, config, availableCommit, lastSyncedAt, syncError } = registry;
  const [confirm, setConfirm] = useState(false);
  const [action, setAction] = useState<"sync" | "pin" | "delete">("sync");
  const { busy, run, error } = useRequest();
  const newer = availableCommit && availableCommit !== config.lockedCommit;
  function runAction(action: "sync" | "pin" | "delete", request: () => Promise<unknown>) {
    void run(() => {
      setAction(action);
      return request();
    });
  }
  return <article className="settings-group form-card">
    <div className="cli-head-left"><strong>{orgRegistryLabel(registry)}</strong>
      {newer && <span className="badge">Update available</span>}</div>
    {config.source.kind === "git" && <div>{config.source.url}{config.source.branch && <span> · {config.source.branch}</span>}</div>}
    <div className="muted-copy">Locked commit: <code>{config.lockedCommit?.slice(0, 8) || "None"}</code>
      {" · "}Last synced: {lastSyncedAt ? <time dateTime={lastSyncedAt}>{lastSyncedAt}</time> : "Never"}</div>
    {(syncError || (error && action === "sync")) && <p role="alert">Sync failed. Check your connection and local Git access, then try again.</p>}
    {error && action === "pin" && <p role="alert">Could not update the locked commit. Sync the repository and try again.</p>}
    {error && action === "delete" && <p role="alert">Could not remove the repository. Try again.</p>}
    {confirm ? <div>
      <p>Remove this repository and its local cache? Your imported Teams and Roles will be kept.</p>
      <div className="host-actions">
        <button className="btn btn-sm" disabled={busy} onClick={() => runAction("delete", () => client.call("orgRegistry.delete", { id }))}>Confirm removal</button>
        <button className="btn btn-ghost btn-sm" disabled={busy} onClick={() => setConfirm(false)}>Cancel</button>
      </div>
    </div> : <div className="host-actions">
      <button className="btn btn-sm" disabled={busy} onClick={() => runAction("sync", () => client.call("orgRegistry.sync", { id }))}>Sync now</button>
      <button className="btn btn-sm" disabled={!newer || busy} onClick={() => {
        if (availableCommit) runAction("pin", () => client.call("orgRegistry.pin", { id, commit: availableCommit }));
      }}>Update to latest</button>
      <button className="btn btn-ghost btn-sm" disabled={busy} onClick={() => setConfirm(true)}>Remove</button>
    </div>}
  </article>;
}

export function OrganizationRepositories({ client, registries }: { client: ControlClient; registries: OrgRegistry[] }) {
  return <section aria-label="Organization repositories">
    <h2 className="section-label">Organization repositories</h2>
    <div className="org-list"><ConnectRepository client={client} />
      {registries.map(registry => <RepositoryCard key={registry.id} client={client} registry={registry} />)}
    </div>
  </section>;
}
