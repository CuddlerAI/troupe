import type { ImportLink, Snapshot } from "./generated/contract";

const linkTexts = {
  intact: (path: string) => `Original path ${path} is linked and intact`,
  broken: (path: string) => `Original path ${path} link is broken: it no longer points to Troupe's copy`,
  replaced: (path: string) => `Original path ${path} was replaced by a regular file and is no longer shared with Troupe`,
};

export function LinkState({ link, problem }: { link?: ImportLink | null; problem: string | null }) {
  if (link) return <p className={`import-link import-link-${link.status}`}>{linkTexts[link.status](link.originalPath)}</p>;
  if (problem) return <p className="import-link import-link-unknown">Import link status unknown: link index has a problem (see banner above)</p>;
  return null;
}

export function renderImportLinkNotice(snapshot: Snapshot, problem: string | null) {
  const links = [
    ...snapshot.roles.map(role => ({ subject: `Role "${role.config.name}"`, link: role.sourceLink })),
    ...snapshot.projects.map(project => ({ subject: `Project "${project.config.name}" rules`, link: project.rulesLink })),
  ].filter(row => row.link && row.link.status !== "intact");
  if (!problem && !links.length) return null;
  return <section className="import-link-notice" role="alert" aria-label="Import link attention required">
    <h2>Import link attention required</h2>
    <ul>
      {problem && <li>Import link index error: {problem}</li>}
      {links.map(({ subject, link }) => <li key={subject + link!.originalPath}>{subject}: {linkTexts[link!.status](link!.originalPath)}</li>)}
    </ul>
  </section>;
}
