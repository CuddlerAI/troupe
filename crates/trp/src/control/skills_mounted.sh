#!/bin/sh
set -eu
dir=$1
shift
[ -d "$dir" ] || exit 0
if [ "$#" -eq 0 ]; then
  for item in "$dir"/*; do
    [ -f "$item/SKILL.md" ] || continue
    set -- "$@" "${item##*/}"
  done
fi
for name do
  file="$dir/$name/SKILL.md"
  [ -f "$file" ] || continue
  encoded=$(awk '
    NR == 1 {
      trimmed = $0
      sub(/[ \t\r]+$/, "", trimmed)
      if (trimmed != "---") exit
      buf = $0 "\n"
      next
    }
    {
      trimmed = $0
      sub(/[ \t\r]+$/, "", trimmed)
      buf = buf $0 "\n"
      if (trimmed == "---") {
        printf "%s", buf
        exit
      }
      if (length(buf) >= 16384) {
        printf "%s---\n", buf
        exit
      }
    }
  ' "$file" | base64 | tr -d '\n')
  printf '%s\t%s\n' "$name" "$encoded"
done
