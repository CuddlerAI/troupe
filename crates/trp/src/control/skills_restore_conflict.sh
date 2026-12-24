#!/bin/sh
set -eu
backup_id=$1
case "$backup_id" in
  ''|*[!A-Za-z0-9_-]*)
    printf 'Invalid backup ID\n' >&2
    exit 1
    ;;
esac

base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
base=${base%/}
skills="$base/skills"
backup_dir="$base/conflict-backups/$backup_id"
manifest="$backup_dir/manifest.tsv"

if [ ! -d "$backup_dir" ] || [ -L "$backup_dir" ] || [ ! -f "$manifest" ] || [ -L "$manifest" ]; then
  printf 'Backup %s not found\n' "$backup_id" >&2
  exit 1
fi

found=''
trap 'if [ -n "$found" ]; then rm -f "$found"; fi' EXIT
if [ -n "${CODEX_HOME:-}" ]; then
  codex_home=$CODEX_HOME
else
  found=$(mktemp "${TMPDIR:-/tmp}/trp-codex-home.XXXXXX")
  "${SHELL:-/bin/sh}" -lic "printf %s \"\${CODEX_HOME:-}\" > \"\$1\"" sh "$found" </dev/null >/dev/null 2>&1 || :
  codex_home=$(cat "$found")
  rm -f "$found"
  found=''
fi
codex_skills="${codex_home:-$HOME/.codex}/skills"

is_ours_link() {
  if [ -L "$1" ]; then
    case "$(readlink "$1" 2>/dev/null || printf '')" in
      "$skills"/*) return 0 ;;
    esac
  fi
  return 1
}

tab=$(printf '\t')

while IFS=$tab read -r kind orig_path backup_rel symlink_target skill cli; do
  [ "$kind" = "kind" ] && continue
  [ -n "$kind" ] || continue
  case "$kind" in
    dir|file|symlink) ;;
    *)
      printf 'Invalid manifest entry kind: %s\n' "$kind" >&2
      exit 1
      ;;
  esac
  case "$orig_path" in
    /*) ;;
    *)
      printf 'Invalid manifest path: %s\n' "$orig_path" >&2
      exit 1
      ;;
  esac
  if [ -z "$skill" ] || [ -z "$cli" ]; then
    printf 'Invalid manifest metadata for %s\n' "$orig_path" >&2
    exit 1
  fi
  if [ "$kind" = "dir" ] || [ "$kind" = "file" ]; then
    case "$backup_rel" in
      ''|.|..|*/*)
        printf 'Invalid manifest backup_rel: %s\n' "$backup_rel" >&2
        exit 1
        ;;
    esac
    if [ ! -e "$backup_dir/$backup_rel" ]; then
      printf 'Backup payload missing: %s\n' "$backup_rel" >&2
      exit 1
    fi
  elif [ -z "$symlink_target" ]; then
    printf 'Missing symlink target for %s\n' "$orig_path" >&2
    exit 1
  fi
  if [ -e "$orig_path" ] || [ -L "$orig_path" ]; then
    if ! is_ours_link "$orig_path"; then
      printf 'Cannot restore backup %s: destination is occupied by a non-Troupe file: %s\n' "$backup_id" "$orig_path" >&2
      exit 1
    fi
  fi
done < "$manifest"

while IFS=$tab read -r kind orig_path _rel _target skill _cli; do
  [ "$kind" = "kind" ] && continue
  [ -n "$kind" ] || continue
  if is_ours_link "$orig_path"; then
    rm -f "$orig_path"
  fi
  for p in "$HOME/.claude/skills/$skill" "$HOME/.agents/skills/$skill" "$codex_skills/$skill" "$HOME/.gemini/config/skills/$skill"; do
    if is_ours_link "$p"; then
      rm -f "$p"
    fi
  done
done < "$manifest"

while IFS=$tab read -r kind orig_path backup_rel _target skill _cli; do
  [ "$kind" = "kind" ] && continue
  if [ "$kind" = "dir" ] || [ "$kind" = "file" ]; then
    mkdir -p "$(dirname "$orig_path")"
    mv "$backup_dir/$backup_rel" "$orig_path"
    printf 'RESTORED\t%s\t%s\n' "$skill" "$orig_path"
  fi
done < "$manifest"

while IFS=$tab read -r kind orig_path _rel symlink_target skill _cli; do
  [ "$kind" = "kind" ] && continue
  if [ "$kind" = "symlink" ]; then
    mkdir -p "$(dirname "$orig_path")"
    ln -s "$symlink_target" "$orig_path"
    printf 'RESTORED\t%s\t%s\n' "$skill" "$orig_path"
  fi
done < "$manifest"

rm -f "$manifest"
rmdir "$backup_dir" 2>/dev/null || :
