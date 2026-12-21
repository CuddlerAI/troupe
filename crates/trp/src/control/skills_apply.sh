#!/bin/sh
set -eu
base=$1 upload=$2 parts=$3
shift 3
skills="$base/skills"
revs="$base/skill-revisions"
mkdir -p "$skills" "$revs"
found=$(mktemp "$base/.codex-home.XXXXXX")
"${SHELL:-/bin/sh}" -lic "printf %s \"\${CODEX_HOME:-}\" > \"\$1\"" sh "$found" </dev/null >/dev/null 2>&1 || :
codex_home=$(cat "$found")
rm -f "$found"
codex_skills="${codex_home:-$HOME/.codex}/skills"
held() { [ -e "$1" ] || [ -L "$1" ]; }
unlink_ours() {
  if [ -L "$1" ]; then
    case "$(readlink "$1")" in "$skills"/*) rm -f "$1" ;; esac
  fi
}
stage=
cleanup() {
  if [ -n "$stage" ]; then
    rm -rf "$stage" "$stage.tgz"
  fi
  rm -f "$upload".*
}
trap cleanup EXIT
if [ "$parts" -gt 0 ]; then
  stage=$(mktemp -d "$base/.skill-stage.XXXXXX")
  i=0
  while [ "$i" -lt "$parts" ]; do
    cat "$upload.$i" >> "$stage.tgz"
    rm -f "$upload.$i"
    i=$((i + 1))
  done
  tar -xpzf "$stage.tgz" -C "$stage"
  rm -f "$stage.tgz"
fi
keep=/
while [ "$#" -ge 3 ]; do
  name=$1 rev=$2 send=$3
  shift 3
  keep="$keep$name/"
  if [ "$send" = 1 ]; then
    if held "$skills/$name"; then
      chmod -R u+w "$skills/$name"
      rm -rf "${skills:?}/$name"
    fi
    mv "$stage/$name" "$skills/$name"
    chmod -R a-w "$skills/$name"
    printf '%s' "$rev" > "$revs/$name"
  fi
  claude=0 codex=0 agy=0
  if held "$HOME/.claude/skills/$name"; then claude=1; fi
  if held "$HOME/.gemini/config/skills/$name"; then agy=1; fi
  link="$HOME/.agents/skills/troupe-$name"
  unlink_ours "$link"
  if held "$HOME/.agents/skills/$name" || held "$codex_skills/$name" || held "$link"; then
    codex=1
  else
    mkdir -p "$HOME/.agents/skills"
    ln -s "$skills/$name" "$link"
  fi
  printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$(cat "$revs/$name")" "$claude" "$codex" "$agy"
done
for dir in "$skills"/*; do
  held "$dir" || continue
  name=${dir##*/}
  case "$keep" in *"/$name/"*) continue ;; esac
  chmod -R u+w "$dir"
  rm -rf "$dir"
  rm -f "$revs/$name"
  unlink_ours "$HOME/.agents/skills/troupe-$name"
done
