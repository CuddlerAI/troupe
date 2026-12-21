#!/bin/sh
set -eu
frozen=$1 mode=$2
shift 2
skills="${XDG_DATA_HOME:-$HOME/.local/share}/troupe/skills"
if [ -d "$frozen" ]; then
  if [ "$mode" = repair ]; then
    for name do
      if [ ! -d "$frozen/$name" ] && [ -d "$skills/$name" ]; then
        cp -RP "$skills/$name" "$frozen/$name"
        chmod -R u+w "$frozen/$name"
      fi
    done
  fi
  exit 0
fi
if [ "$mode" = all ]; then
  set --
  for dir in "$skills"/*; do
    if [ -d "$dir" ]; then set -- "$@" "${dir##*/}"; fi
  done
fi
mkdir -p "${frozen%/*}"
stage=$(mktemp -d "$frozen.XXXXXX")
cleanup() {
  if [ -n "$stage" ]; then
    chmod -R u+w "$stage"
    rm -rf "$stage"
  fi
}
trap cleanup EXIT
for name do
  if [ ! -d "$skills/$name" ]; then
    if [ "$mode" = chosen ]; then continue; fi
    printf '%s\n' "$name"
    exit 0
  fi
  cp -RP "$skills/$name" "$stage/$name"
done
chmod -R u+w "$stage"
mv "$stage" "$frozen"
stage=
