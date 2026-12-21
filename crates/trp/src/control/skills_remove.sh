#!/bin/sh
set -eu
base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
skills="$base/skills"
if [ -d "$HOME/.agents/skills" ]; then
  for link in "$HOME/.agents/skills"/troupe-*; do
    [ -L "$link" ] || continue
    case "$(readlink "$link")" in "$skills"/*) rm -f "$link" ;; esac
  done
fi
if [ -d "$skills" ]; then
  chmod -R u+w "$skills"
  rm -rf "$skills"
fi
rm -rf "$base/skill-revisions" "$base/uploads" "$base"/.skill-stage.*
