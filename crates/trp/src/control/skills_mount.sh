#!/bin/sh
set -eu
mount=$1 cli=$2 source=$3 scope=$4
shift 4
cd "$mount"
mount=.
skills=${source:-${XDG_DATA_HOME:-$HOME/.local/share}/troupe/skills}
for dir in "$mount/.claude/skills" "$mount/.agents/skills"; do
  if [ -d "$dir" ]; then
    chmod -R u+w "$dir"
    rm -rf "$dir"
  fi
done
case "$cli" in
  claude) target="$mount/.claude/skills" ;;
  agy) target="$mount/.agents/skills" ;;
  codex)
    if [ "$scope" = chosen ]; then
      for name do
        [ -d "$skills/$name" ] || printf '%s\n' "$name"
      done
    fi
    exit 0 ;;
  *) exit 0 ;;
esac
if [ "$scope" = all ]; then
  set --
  for dir in "$skills"/*; do
    if [ -d "$dir" ]; then set -- "$@" "${dir##*/}"; fi
  done
fi
mkdir -p "$target"
for name do
  if [ -d "$skills/$name" ]; then
    cp -RP "$skills/$name" "$target/$name"
    chmod -R u+w "$target/$name"
  else
    printf '%s\n' "$name"
  fi
done
