import { useState, type ReactNode } from "react";
import type { Role } from "./generated/contract";
import { LinkState } from "./import-links";
import { RoleAccess, roleAccessLabel } from "./template-access";
import { TemplateDialog } from "./template-dialog";
import { TemplateIcon } from "./template-icon";

const accessFilters = ["All", "Code", "Read-only"] as const;

export function RoleGallery({ roles, onView, onCreate, modelPicker }: {
  roles: Role[]; onView(id: string): void; onCreate(): void; modelPicker(role: Role): ReactNode;
}) {
  const [query, setQuery] = useState("");
  const [access, setAccess] = useState<typeof accessFilters[number]>("All");
  const term = query.trim().toLowerCase();
  const visible = roles.filter(role =>
    (access === "All" || access === roleAccessLabel(role)) &&
    (role.config.name.toLowerCase().includes(term) || role.config.instructions.toLowerCase().includes(term)));
  return <section aria-label="Role templates">
    <div className="template-section-head">
      <h2>Roles <small aria-live="polite">{visible.length}</small></h2>
      <div className="template-role-filters">
        <label className="template-search"><TemplateIcon name="search" size={14} />
          <input type="search" aria-label="Search roles" placeholder="Search roles" value={query} onChange={event => setQuery(event.currentTarget.value)} />
        </label>
        <div className="template-filter-options" role="group" aria-label="Role access">
          {accessFilters.map(value => <button type="button" className="template-button" key={value}
            aria-pressed={access === value} onClick={() => setAccess(value)}>
            {value !== "All" && <span className="template-access" data-code={value === "Code"} />}{value}
          </button>)}
        </div>
      </div>
      <button type="button" className="template-button template-create" onClick={onCreate}><TemplateIcon name="plus" size={13} />New role</button>
    </div>
    <div className="template-role-grid">{visible.map(role => <article key={role.id} className="template-role-card">
      <button type="button" className="template-role-open" aria-label={`View role ${role.config.name}`}
        aria-description={roleAccessLabel(role)} aria-haspopup="dialog" onClick={() => onView(role.id)}>
        <strong>{role.config.name}</strong><RoleAccess role={role} dotOnly />
      </button>
      <div className="template-role-foot">{modelPicker(role)}</div>
    </article>)}</div>
    {visible.length === 0 && <p className="template-empty">{roles.length ? "No matching roles." :
      "No roles yet. Create a role or import Markdown role definitions from Skills & Import."}</p>}
  </section>;
}

export function RoleDetails({ role, importLinksProblem, modelPicker, onClose, onEdit, onDelete }: {
  role: Role; importLinksProblem: string | null; modelPicker: ReactNode; onClose(): void; onEdit(): void; onDelete(): void;
}) {
  return <TemplateDialog title={role.config.name} className="template-role-details" onClose={onClose}>
    <header className="template-drawer-bar"><span>Role details</span>
      <button type="button" className="template-button" aria-label="Close role details" onClick={onClose}><TemplateIcon name="close" /></button>
    </header>
    <div className="template-drawer-body">
      <div className="template-drawer-name"><h2>{role.config.name}</h2><RoleAccess role={role} /></div>
      <LinkState problem={importLinksProblem} link={role.sourceLink} />
      <div className="template-drawer-model"><span>Default model</span>{modelPicker}</div>
      <h3>Role instructions</h3><p className="template-instructions" dir="auto">{role.config.instructions || "No instructions yet."}</p>
    </div>
    <footer className="template-detail-actions">
      <button type="button" className="template-button template-edit" onClick={onEdit}>Edit role</button>
      <button type="button" className="template-button template-delete" onClick={onDelete}>Delete role</button>
    </footer>
  </TemplateDialog>;
}
