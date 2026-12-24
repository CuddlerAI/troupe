#!/bin/sh
set -eu
backup_id=$1
shift
case "$backup_id" in
  ''|*[!A-Za-z0-9_-]*)
    printf 'Invalid backup ID\n' >&2
    exit 1
    ;;
esac

base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe"
base=${base%/}
skills="$base/skills"
backups_root="$base/conflict-backups"
backup_dir="$backups_root/$backup_id"
manifest="$backup_dir/manifest.tsv"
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

backup_created=0
seq=0

has_entry() {
  [ -e "$1" ] || [ -L "$1" ]
}

ensure_backup_dir() {
  if [ "$backup_created" = 0 ]; then
    umask 077
    mkdir -p "$backups_root" "$backup_dir"
    chmod 700 "$backups_root" "$backup_dir"
    printf 'kind\torig_path\tbackup_rel\tsymlink_target\tskill\tcli\n' > "$manifest"
    backup_created=1
  fi
}

check_no_ctl() {
  tab_char=$(printf '\t')
  nl_char='
'
  case "$1" in
    *"$tab_char"*|*"$nl_char"*)
      printf 'Unsupported control character in path or symlink target\n' >&2
      exit 1
      ;;
  esac
}

preflight() {
  while [ "$#" -ge 2 ]; do
    pf_action=$1 pf_name=$2
    shift 2
    case "$pf_action" in
      sync_global|troupe_only|keep_local) ;;
      *)
        printf 'Invalid resolution action: %s\n' "$pf_action" >&2
        exit 1
        ;;
    esac
    case "$pf_name" in
      ''|*/*|.|..)
        printf 'Invalid skill name: %s\n' "$pf_name" >&2
        exit 1
        ;;
    esac
    if [ "$pf_action" = "sync_global" ] && [ ! -d "$skills/$pf_name" ]; then
      printf 'Skill %s is not synced in %s\n' "$pf_name" "$skills" >&2
      exit 1
    fi
    pf_has_local=0
    for pf_path in \
      "$HOME/.claude/skills/$pf_name" \
      "$HOME/.agents/skills/$pf_name" \
      "$codex_skills/$pf_name" \
      "$HOME/.gemini/config/skills/$pf_name"; do
      if [ -L "$pf_path" ]; then
        pf_target=$(readlink "$pf_path")
        case "$pf_target" in
          "$skills/$pf_name"|"$skills/$pf_name"/)
            continue
            ;;
        esac
        pf_has_local=1
        if [ "$pf_action" != "keep_local" ]; then
          check_no_ctl "$pf_path"
          check_no_ctl "$pf_target"
        fi
      elif [ -e "$pf_path" ]; then
        pf_has_local=1
        if [ "$pf_action" != "keep_local" ]; then
          check_no_ctl "$pf_path"
        fi
      fi
    done
    if [ "$pf_action" = "keep_local" ] && [ "$pf_has_local" = 0 ]; then
      printf 'Skill %s has no local non-Troupe copy on disk; restore backup before selecting Keep local\n' "$pf_name" >&2
      exit 1
    fi
  done
  if [ "$#" -ne 0 ]; then
    printf 'Incomplete resolution action pair\n' >&2
    exit 1
  fi
}

preflight "$@"

handle_symlink() {
  hs_cli=$1 hs_path=$2 hs_name=$3 hs_action=$4
  [ -L "$hs_path" ] || return 0
  hs_target=$(readlink "$hs_path")
  case "$hs_target" in
    "$skills/$hs_name"|"$skills/$hs_name"/)
      if [ "$hs_action" != "sync_global" ]; then
        rm -f "$hs_path"
      fi
      return 0
      ;;
  esac
  if [ "$hs_action" = "keep_local" ]; then
    return 0
  fi
  check_no_ctl "$hs_path"
  check_no_ctl "$hs_target"
  ensure_backup_dir
  rm -f "$hs_path"
  printf 'symlink\t%s\t-\t%s\t%s\t%s\n' "$hs_path" "$hs_target" "$hs_name" "$hs_cli" >> "$manifest"
}

handle_real() {
  hr_cli=$1 hr_path=$2 hr_name=$3
  [ ! -L "$hr_path" ] && [ -e "$hr_path" ] || return 0
  if [ -d "$hr_path" ]; then
    hr_kind='dir'
  else
    hr_kind='file'
  fi
  check_no_ctl "$hr_path"
  seq=$((seq + 1))
  hr_rel="${seq}-${hr_cli}-${hr_name}"
  ensure_backup_dir
  mv "$hr_path" "$backup_dir/$hr_rel"
  printf '%s\t%s\t%s\t-\t%s\t%s\n' "$hr_kind" "$hr_path" "$hr_rel" "$hr_name" "$hr_cli" >> "$manifest"
}

link_one() {
  lo_dest=$1 lo_name=$2
  mkdir -p "$(dirname "$lo_dest")"
  if [ ! -e "$lo_dest" ] && [ ! -L "$lo_dest" ]; then
    ln -s "$skills/$lo_name" "$lo_dest"
  fi
  linked_any=1
}

while [ "$#" -ge 2 ]; do
  action=$1 name=$2
  shift 2

  had_claude=0
  had_agents=0
  had_codex_home=0
  had_agy=0
  if has_entry "$HOME/.claude/skills/$name"; then had_claude=1; fi
  if has_entry "$HOME/.agents/skills/$name"; then had_agents=1; fi
  if [ "$codex_skills" != "$HOME/.agents/skills" ] && has_entry "$codex_skills/$name"; then
    had_codex_home=1
  fi
  if has_entry "$HOME/.gemini/config/skills/$name"; then had_agy=1; fi

  handle_symlink claude "$HOME/.claude/skills/$name" "$name" "$action"
  handle_symlink codex "$HOME/.agents/skills/$name" "$name" "$action"
  if [ "$codex_skills" != "$HOME/.agents/skills" ]; then
    handle_symlink codex "$codex_skills/$name" "$name" "$action"
  fi
  handle_symlink agy "$HOME/.gemini/config/skills/$name" "$name" "$action"

  if [ "$action" = "sync_global" ] || [ "$action" = "troupe_only" ]; then
    handle_real claude "$HOME/.claude/skills/$name" "$name"
    handle_real codex "$HOME/.agents/skills/$name" "$name"
    if [ "$codex_skills" != "$HOME/.agents/skills" ]; then
      handle_real codex "$codex_skills/$name" "$name"
    fi
    handle_real agy "$HOME/.gemini/config/skills/$name" "$name"
  fi

  if [ "$action" = "sync_global" ]; then
    linked_any=0
    if [ "$had_claude" = 1 ] || [ -d "$HOME/.claude" ]; then
      link_one "$HOME/.claude/skills/$name" "$name"
    fi
    if [ "$codex_skills" != "$HOME/.agents/skills" ]; then
      if [ "$had_codex_home" = 1 ] && [ "$had_agents" = 0 ]; then
        link_one "$codex_skills/$name" "$name"
      elif [ "$had_agents" = 1 ] && [ "$had_codex_home" = 0 ]; then
        link_one "$HOME/.agents/skills/$name" "$name"
      elif [ "$had_codex_home" = 1 ] && [ "$had_agents" = 1 ]; then
        if [ -n "$codex_home" ]; then
          link_one "$codex_skills/$name" "$name"
        else
          link_one "$HOME/.agents/skills/$name" "$name"
        fi
      elif [ -d "$HOME/.agents" ]; then
        link_one "$HOME/.agents/skills/$name" "$name"
      elif [ -d "${codex_home:-$HOME/.codex}" ]; then
        link_one "$codex_skills/$name" "$name"
      fi
    elif [ "$had_agents" = 1 ] || [ -d "$HOME/.agents" ]; then
      link_one "$HOME/.agents/skills/$name" "$name"
    fi
    if [ "$had_agy" = 1 ] || [ -d "$HOME/.gemini/config" ] || [ -d "$HOME/.gemini" ]; then
      link_one "$HOME/.gemini/config/skills/$name" "$name"
    fi
    if [ "$linked_any" = 0 ]; then
      link_one "$HOME/.agents/skills/$name" "$name"
    fi
  fi
done

if [ "$backup_created" = 1 ]; then
  printf 'BACKUP\t%s\n' "$backup_dir"
else
  printf 'BACKUP\t\n'
fi
