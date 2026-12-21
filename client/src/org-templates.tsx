import { useState } from "react";
import type { ControlClient } from "./control-client";
import type { OrgDoc, OrgRegistry, PortableTeamTemplate, Snapshot, Team } from "./generated/contract";
import { OrgImportModal } from "./org-import-modal";
import { OrganizationRepositories, orgRegistryLabel } from "./org-repositories";
import { formatRoleStartup } from "./role-startup";
import { TemplateIcon } from "./template-icon";
import type { Notify } from "./toast-stack";

function TemplateCard({ registry, template, showSource, onImport }: {
  registry: OrgRegistry; template: PortableTeamTemplate; showSource: boolean; onImport(): void;
}) {
  const [inspect, setInspect] = useState(false);
  const members = template.roles.map(member => ({
    member, role: template.roleDefinitions.find(role => role.slug === member.roleSlug),
  }));
  return <article className="org-team-card">
    <header><TemplateIcon name="team" size={21} /><div>
      {showSource && <small>{orgRegistryLabel(registry)}</small>}
      <h3>{template.name}</h3>
    </div></header>
    {template.description ? <p>{template.description}</p> : !inspect &&
      <p>{members.map(({ role, member }) => role?.name ?? member.roleSlug).join(" · ") || "Manager only"}</p>}
    <div className="host-actions">
      <button className="btn btn-sm" aria-expanded={inspect} onClick={() => setInspect(!inspect)}>{inspect ? "Close details" : "Inspect"}</button>
      <button className="btn btn-primary btn-sm" aria-label="Import to local..." onClick={onImport}>Import</button>
    </div>
    {inspect && <div className="org-list">
      {!members.length && <p>Manager only</p>}
      {members.map(({ member, role }) => <div className="org-details" key={member.roleSlug}>
        <div className="cli-head-left"><strong>{role?.name ?? member.roleSlug}</strong>
          <span className="badge">{role?.writesCode ? "Code" : "Read-only"}</span><span>{formatRoleStartup(member.count)}</span></div>
        <h4>Role instructions</h4><p className="org-text">{role?.instructions || "None"}</p>
        <h4>Team overrides</h4><p className="org-text">{member.overrides || "None"}</p>
        <h4>Model preferences</h4><ol>{member.modelPreferences.map((pref, index) => <li key={index}>
          {pref.cli} · {pref.model}{pref.reasoning && ` · ${pref.reasoning}`}</li>)}</ol>
        <h4>Git Skills</h4>{member.skills.length ? member.skills.map(skill =>
          <p key={skill.sourceUrl + "/" + skill.skill}>{skill.skill} · {skill.sourceUrl}{skill.lockedCommit && ` @ ${skill.lockedCommit.slice(0, 8)}`}</p>) : "None"}
      </div>)}
      {template.docs.length > 0 && <div><h4>Related docs</h4>{template.docs.map(slug =>
        <p key={slug}>{registry.docs.find(doc => doc.slug === slug)?.title ?? slug}</p>)}</div>}
    </div>}
  </article>;
}

function DocumentCard({ doc, organization }: { doc: OrgDoc; organization?: string }) {
  const [feedback, setFeedback] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(doc.content);
      setFeedback("Copied.");
    } catch {
      setFeedback("Clipboard unavailable. Select and copy the text below.");
    }
  }
  return <details className="org-document" onToggle={() => setFeedback("")}>
    <summary><TemplateIcon name="doc" size={18} /><strong>{doc.title}</strong>
      {organization && <small>{organization}</small>}<TemplateIcon name="right" size={14} /></summary>
    <div className="org-details"><div className="host-actions"><button className="btn btn-sm" onClick={() => void copy()}>Copy</button>
      {feedback && <span role="status">{feedback}</span>}</div>
      <pre className="org-text">{doc.content}</pre></div>
  </details>;
}

export function OrganizationTemplates({ client, snapshot, globalTeams, onShare, onNotify }: {
  client: ControlClient; snapshot: Snapshot; globalTeams: Team[]; onShare(team: Team): void; onNotify: Notify;
}) {
  const [filter, setFilter] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [docQuery, setDocQuery] = useState("");
  const [teamId, setTeamId] = useState("");
  const [importing, setImporting] = useState<{ id: string; slug: string; commit?: string | null } | null>(null);
  const selectedTeam = globalTeams.find(team => team.id === teamId) ?? globalTeams[0];
  const registries = snapshot.orgRegistries;
  const selectedRegistry = filter === null && registries.length === 1 ? registries[0] : registries.find(registry => registry.id === filter);
  const visible = selectedRegistry ? [selectedRegistry] : registries;
  const term = query.trim().toLowerCase();
  const docTerm = docQuery.trim().toLowerCase();
  const templates = visible.flatMap(registry => registry.teams.filter(template =>
    [template.name, template.description, ...template.roleDefinitions.map(role => role.name)]
      .some(value => value?.toLowerCase().includes(term))).map(template => ({ registry, template })));
  const documents = visible.flatMap(registry => registry.docs.filter(doc =>
    [doc.title, doc.content, doc.slug].some(text => text.toLowerCase().includes(docTerm))).map(doc => ({ registry, doc })));
  const origin = registries.find(registry => registry.id === importing?.id);
  const template = origin?.teams.find(item => item.slug === importing?.slug && importing?.commit === origin.config.lockedCommit);
  if (importing && !template) setImporting(null);
  return <div className="org-templates">
    <select className="input org-source" aria-label="Organization" value={selectedRegistry?.id ?? ""} onChange={event => setFilter(event.target.value)}>
      <option value="">All organizations</option>
      {registries.map(registry => <option key={registry.id} value={registry.id}>{orgRegistryLabel(registry)}</option>)}
    </select>
    <div className="org-columns">
      <section aria-label="Shared team templates">
        <h2>Team templates <small>{templates.length}</small></h2>
        <input type="search" className="input" aria-label="Search templates" placeholder="Search templates"
          value={query} onChange={event => setQuery(event.target.value)} />
        <div className="org-team-grid">
          {templates.map(({ registry, template }) => <TemplateCard key={registry.id + "/" + template.slug} template={template}
            registry={registry} showSource={visible.length > 1}
            onImport={() => setImporting({ id: registry.id, slug: template.slug, commit: registry.config.lockedCommit })} />)}
        </div>
        {!templates.length && <p className="dim-copy">No shared templates found.</p>}
        {selectedTeam && <div className="org-share-bar">
          <label>Local Team<select className="input" aria-label="Local Team to share" value={selectedTeam.id} onChange={event => setTeamId(event.target.value)}>
            {globalTeams.map(team => <option key={team.id} value={team.id}>{team.config.name}</option>)}
          </select></label>
          <button className="btn btn-sm" aria-label="Share to organization" onClick={() => onShare(selectedTeam)}>Share</button>
        </div>}
      </section>
      <section aria-label="Shared docs">
        <h2>Documents <small>{documents.length}</small></h2>
        <input type="search" className="input" aria-label="Search docs" placeholder="Search docs"
          value={docQuery} onChange={event => setDocQuery(event.target.value)} />
        {documents.map(({ registry, doc }) => <DocumentCard key={registry.id + "/" + doc.slug} doc={doc}
          organization={visible.length > 1 ? orgRegistryLabel(registry) : undefined} />)}
        {!documents.length && <p className="dim-copy">No shared docs found.</p>}
      </section>
    </div>
    <details className="org-manage">
      <summary><TemplateIcon name="org" /><strong>Manage repositories</strong><small>{registries.length} connected</small><TemplateIcon name="right" size={14} /></summary>
      <OrganizationRepositories client={client} registries={registries} />
    </details>
    {origin && template && <OrgImportModal client={client} snapshot={snapshot} registryId={origin.id} template={template}
      onClose={() => setImporting(null)} onNotify={onNotify} />}
  </div>;
}
