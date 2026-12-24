#!/bin/sh
set -eu
base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
base=${base%/}
skills="$base/skills"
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

b64() {
  printf '%s' "$1" | base64 | tr -d '\n'
}

mtime_of() {
  stat -c %Y "$1" 2>/dev/null || stat -f %m "$1" 2>/dev/null || printf ''
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" 2>/dev/null | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" 2>/dev/null | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$1" 2>/dev/null | awk '{print $NF}'
  else
    printf ''
  fi
}

is_managed_skill_link() {
  if [ -L "$1" ]; then
    case "$(readlink "$1" 2>/dev/null || printf '')" in
      "$2"|"$2"/) return 0 ;;
    esac
  fi
  return 1
}

emit_path() {
  ep_name=$1 ep_cli=$2 ep_path=$3
  [ -e "$ep_path" ] || [ -L "$ep_path" ] || return 0
  ep_target=''
  ep_managed=0
  if [ -L "$ep_path" ]; then
    ep_kind=symlink
    ep_target=$(readlink "$ep_path" 2>/dev/null || printf '')
    if is_managed_skill_link "$ep_path" "$skills/$ep_name"; then
      ep_managed=1
    fi
  elif [ -d "$ep_path" ]; then
    ep_kind='dir'
  else
    ep_kind='file'
  fi
  ep_mtime=''
  if [ -f "$ep_path/SKILL.md" ]; then
    ep_mtime=$(mtime_of "$ep_path/SKILL.md")
  elif [ -e "$ep_path" ]; then
    ep_mtime=$(mtime_of "$ep_path")
  fi
  printf 'PATH\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$ep_name" "$ep_cli" "$ep_kind" "$ep_managed" "$ep_mtime" \
    "$(b64 "$ep_path")" "$(b64 "$ep_target")"
}

printf 'BASE\t%s\t%s\t%s\n' "$(b64 "$base")" "$(b64 "$HOME")" "$(b64 "$codex_skills")"

for name do
  p_claude="$HOME/.claude/skills/$name"
  p_agents="$HOME/.agents/skills/$name"
  p_codex="$codex_skills/$name"
  p_agy="$HOME/.gemini/config/skills/$name"

  emit_path "$name" claude "$p_claude"
  emit_path "$name" codex "$p_agents"
  if [ "$codex_skills" != "$HOME/.agents/skills" ]; then
    emit_path "$name" codex "$p_codex"
  fi
  emit_path "$name" agy "$p_agy"

  md_dir=''
  for cand in "$p_agents" "$p_claude" "$p_codex" "$p_agy"; do
    if [ -d "$cand" ] && [ ! -L "$cand" ] && [ -e "$cand/SKILL.md" ]; then
      md_dir=$cand
      break
    fi
  done
  if [ -z "$md_dir" ]; then
    for cand in "$p_agents" "$p_claude" "$p_codex" "$p_agy"; do
      if [ -L "$cand" ] && ! is_managed_skill_link "$cand" "$skills/$name" && [ -e "$cand/SKILL.md" ]; then
        md_dir=$cand
        break
      fi
    done
  fi

  if [ -n "$md_dir" ]; then
    md_file="$md_dir/SKILL.md"
    if [ -r "$md_file" ] && [ -f "$md_file" ]; then
      md_mtime=$(mtime_of "$md_file")
      md_size=$(wc -c < "$md_file" 2>/dev/null | tr -d '[:space:]')
      md_sha=$(sha256_of "$md_file")
      md_b64=$(dd if="$md_file" bs=1024 count=64 2>/dev/null | base64 | tr -d '\n')
      printf 'LOCAL_MD\t%s\tok\t%s\t%s\t%s\t%s\t%s\n' \
        "$name" "$(b64 "$md_file")" "$md_mtime" "$md_b64" "$md_size" "$md_sha"
    else
      printf 'LOCAL_MD\t%s\tunreadable\t%s\t\t\t\t\n' "$name" "$(b64 "$md_file")"
    fi
  else
    printf 'LOCAL_MD\t%s\tmissing\t\t\t\t\t\n' "$name"
  fi
done
