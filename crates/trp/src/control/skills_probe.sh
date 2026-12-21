#!/bin/sh
set -eu
base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
mkdir -p "$base"
printf '%s\n' "$base"
for name do
  rev=
  if [ -d "$base/skills/$name" ] && [ -f "$base/skill-revisions/$name" ]; then
    rev=$(cat "$base/skill-revisions/$name")
  fi
  printf '%s\t%s\n' "$name" "$rev"
done
