# Reconcile managed configuration

- Check the base branch and changed paths of any existing configuration PR.
  Link a matching PR and stop. Ask before making overlapping changes.
- For init, if .troupe/ already exists on either side, stop. When only the
  remote has it, suggest syncing the primary checkout. When local files exist,
  suggest reviewing and attaching them with Use existing .troupe/ first.
- For update, compare the exported file map against the fetched integration
  branch by path and exact contents. Include untracked files in the export.
  A different checkout branch or untracked status alone is no change.
- If only the primary Machine has .troupe/, review it as a first publication.
  If only the remote has it, restore or sync locally. Never publish a wholesale
  deletion because a file or Machine could not be read.
- Use a known common base when available. Retain remote-only edits. Ask the
  user about conflicts, deletions and differences of uncertain origin before
  replacing remote content. Without a reliable base, show a path-level summary
  and confirm the intended changes. Do not infer intent from timestamps.
- Remove only explicitly confirmed managed paths. Leave unrelated files alone.
  If unexpected files block validation, ask the user how to resolve them.
  After reconciliation repeat the full scan before staging.
