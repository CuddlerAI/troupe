#!/bin/sh
set -eu
base=$1 upload=$2 parts=$3
base=${base%/}
shift 3
skills="$base/skills"
revs="$base/skill-revisions"
backup="$base/.skill-backup"
rev_backup="$base/.skill-backup-revs"
new_markers="$base/.skill-backup-new"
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
path_state() {
  if [ -L "$1" ]; then
    case "$(readlink "$1")" in
      "$2"|"$2"/) printf '2' ;;
      *) printf '1' ;;
    esac
  elif [ -e "$1" ]; then
    printf '1'
  else
    printf '0'
  fi
}
remove_dir() {
  if held "$1"; then
    if [ -d "$1" ] && [ ! -L "$1" ]; then
      chmod -R u+w "$1" 2>/dev/null || :
    fi
    rm -rf "$1"
  fi
}
if [ -d "$HOME/.agents/skills" ]; then
  for link in "$HOME/.agents/skills"/troupe-*; do
    unlink_ours "$link"
  done
fi
stage=
backup_active=0
ok=0
cleanup() {
  rc=$?
  trap - EXIT HUP INT PIPE TERM
  set +e
  if [ "$ok" != 1 ] && [ "$backup_active" = 1 ]; then
    if [ -d "$new_markers" ]; then
      for marker in "$new_markers"/*; do
        held "$marker" || continue
        n=${marker##*/}
        remove_dir "${skills:?}/$n"
        rm -f "$revs/$n" "$revs/$n.tmp"
      done
    fi
    if [ -d "$backup" ]; then
      for saved in "$backup"/*; do
        held "$saved" || continue
        n=${saved##*/}
        remove_dir "${skills:?}/$n"
        mv "$saved" "$skills/$n"
        if [ -d "$skills/$n" ] && [ ! -L "$skills/$n" ]; then
          chmod -R a-w "$skills/$n"
        fi
        rm -f "$revs/$n.tmp"
        if [ -f "$rev_backup/$n" ]; then
          mv "$rev_backup/$n" "$revs/$n"
        else
          rm -f "$revs/$n"
        fi
      done
    fi
    if [ -d "$rev_backup" ]; then
      for rev_saved in "$rev_backup"/*; do
        [ -f "$rev_saved" ] || continue
        n=${rev_saved##*/}
        rm -f "$revs/$n.tmp"
        mv "$rev_saved" "$revs/$n"
      done
    fi
  fi
  if [ "$backup_active" = 1 ]; then
    remove_dir "$backup"
    remove_dir "$rev_backup"
    remove_dir "$new_markers"
  fi
  if [ -n "$stage" ]; then
    remove_dir "$stage"
    rm -f "$stage.tgz"
  fi
  rm -f "$upload".*
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 141' PIPE
trap 'exit 143' TERM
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
remove_dir "$backup"
remove_dir "$rev_backup"
remove_dir "$new_markers"
mkdir -p "$backup" "$rev_backup" "$new_markers"
backup_active=1
keep=/
while [ "$#" -ge 3 ]; do
  name=$1 rev=$2 send=$3
  shift 3
  keep="$keep$name/"
  if [ "$send" = 1 ]; then
    if held "$skills/$name"; then
      if [ -f "$revs/$name" ]; then
        mv "$revs/$name" "$rev_backup/$name"
      fi
      if [ -d "$skills/$name" ] && [ ! -L "$skills/$name" ]; then
        chmod u+w "$skills/$name"
      fi
      mv "$skills/$name" "$backup/$name"
    else
      : > "$new_markers/$name"
    fi
    mv "$stage/$name" "$skills/$name"
    chmod -R a-w "$skills/$name"
    printf '%s' "$rev" > "$revs/$name.tmp"
    mv "$revs/$name.tmp" "$revs/$name"
  fi
  claude=$(path_state "$HOME/.claude/skills/$name" "$skills/$name")
  agy=$(path_state "$HOME/.gemini/config/skills/$name" "$skills/$name")
  codex_a=$(path_state "$HOME/.agents/skills/$name" "$skills/$name")
  codex_b=$(path_state "$codex_skills/$name" "$skills/$name")
  if [ "$codex_a" = 1 ] || [ "$codex_b" = 1 ]; then
    codex=1
  elif [ "$codex_a" = 2 ] || [ "$codex_b" = 2 ]; then
    codex=2
  else
    codex=0
  fi
  printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$(cat "$revs/$name")" "$claude" "$codex" "$agy"
done
for dir in "$skills"/*; do
  held "$dir" || continue
  name=${dir##*/}
  case "$keep" in *"/$name/"*) continue ;; esac
  if [ -f "$revs/$name" ]; then
    mv "$revs/$name" "$rev_backup/$name"
  fi
  if [ -d "$dir" ] && [ ! -L "$dir" ]; then
    chmod u+w "$dir"
  fi
  mv "$dir" "$backup/$name"
  unlink_ours "$HOME/.agents/skills/troupe-$name"
  unlink_ours "$HOME/.claude/skills/$name"
  unlink_ours "$HOME/.agents/skills/$name"
  unlink_ours "$codex_skills/$name"
  unlink_ours "$HOME/.gemini/config/skills/$name"
done
for cli_dir in "$HOME/.claude/skills" "$HOME/.agents/skills" "$codex_skills" "$HOME/.gemini/config/skills"; do
  [ -d "$cli_dir" ] || continue
  for link in "$cli_dir"/*; do
    [ -L "$link" ] || continue
    target=$(readlink "$link")
    case "$target" in
      "$skills"/*)
        rel=${target#"$skills"/}
        tname=${rel%%/*}
        case "$keep" in
          *"/$tname/"*) ;;
          *) rm -f "$link" ;;
        esac
        ;;
    esac
  done
done
ok=1
