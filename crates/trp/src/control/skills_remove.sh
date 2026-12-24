#!/bin/sh
set -eu
base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
base=${base%/}
skills="$base/skills"
found=$(mktemp "${TMPDIR:-/tmp}/.troupe-codex-home.XXXXXX")
"${SHELL:-/bin/sh}" -lic "printf %s \"\${CODEX_HOME:-}\" > \"\$1\"" sh "$found" </dev/null >/dev/null 2>&1 || :
codex_home=$(cat "$found")
rm -f "$found"
codex_skills="${codex_home:-$HOME/.codex}/skills"
for cli_dir in "$HOME/.claude/skills" "$HOME/.agents/skills" "$codex_skills" "$HOME/.gemini/config/skills"; do
  [ -d "$cli_dir" ] || continue
  for link in "$cli_dir"/*; do
    [ -L "$link" ] || continue
    case "$(readlink "$link")" in "$skills"/*) rm -f "$link" ;; esac
  done
done
for dir in "$skills" "$base/.skill-backup" "$base"/.skill-stage.*; do
  if [ -d "$dir" ]; then
    chmod -R u+w "$dir"
    rm -rf "$dir"
  fi
done
rm -rf "$base/skill-revisions" "$base/uploads" "$base"/.skill-stage.* "$base/.skill-backup" "$base/.skill-backup-revs" "$base/.skill-backup-new"
