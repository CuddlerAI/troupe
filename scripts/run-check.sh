#!/usr/bin/env bash
set -euo pipefail

make_command=${2:-}
log_dir=${CHECK_LOG_DIR:-}
skip_backend=${CI_SKIP_BACKEND:-0}
skip_hc=${CI_SKIP_HC:-0}
backend_slots_set=${CI_BACKEND_SLOTS+1}
backend_slots=${CI_BACKEND_SLOTS:-}
lock_dir=${CI_LOCK_DIR:-}
unset CHECK_LOG_DIR CI_SKIP_BACKEND CI_SKIP_HC CI_BACKEND_SLOTS CI_LOCK_DIR
script_dir=$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")

run() {
  local name=$1
  shift
  if [[ -z $log_dir ]]; then
    "$@"
  else
    local log="$log_dir/$name.log"
    "$@" 2>&1 | tee "$log" || {
      mv "$log" "$log_dir/$name.failed.log"
      return 1
    }
  fi
}

target() {
  run "$1" "$make_command" "$@"
}

backend_target() {
  if [[ -n $backend_slots_set ]]; then
    local slot_args=(--slots "$backend_slots")
    if [[ -n $lock_dir ]]; then
      slot_args+=(--lock-dir "$lock_dir")
    fi
    run "$1" python3.11 "$script_dir/ci_backend_slot.py" "${slot_args[@]}" -- "$make_command" "$@"
  else
    target "$@"
  fi
}

frontend() {
  local status=0
  target check-repo-static CACHE_FLAG= || status=1
  target check-client-build || return 1
  target check-client-test || status=1
  if [[ ${SKIP_LAYOUT:-0} != 1 ]]; then
    target layout-check-built || status=1
  fi
  return "$status"
}

lane() {
  trap 'exit 130' INT
  trap 'exit 143' TERM
  "$@"
}

cancel() {
  if [[ $1 == INT ]]; then
    trap '' INT
  else
    trap '' INT TERM
  fi
  local pid
  for pid in "$backend_pid" "$frontend_pid"; do
    [[ -n $pid ]] || continue
    kill -s "$1" -- "-$pid" 2>/dev/null || true
  done
  for pid in "$backend_pid" "$frontend_pid"; do
    [[ -n $pid ]] || continue
    while kill -0 "$pid" 2>/dev/null; do
      wait "$pid" || true
    done
  done
  exit "$2"
}

finish() {
  local result=$1
  trap '' INT TERM
  run leaks python3.11 scripts/check-hc-leaks.py || result=1
  if [[ -n $owned_root ]]; then
    rm -rf -- "$owned_root" || result=1
  fi
  rm -rf -- "$manifest" || result=1
  exit "$result"
}

if [[ $1 == cleanup-ci ]]; then
  [[ -n $log_dir && -f $log_dir/owned-fixture-root && -f $log_dir/owned-fixture-state ]] || exit 0
  owned_root=$(<"$log_dir/owned-fixture-root")
  [[ $owned_root =~ ^/dev/shm/tp\.[a-zA-Z0-9]{8}$ && -d $owned_root && ! -L $owned_root ]] || exit 0
  mapfile -t state < "$log_dir/owned-fixture-state"
  [[ ${state[0]:-} == "$(stat -c '%d:%i' "$owned_root")" ]] || exit 0
  manifest=${state[1]:-}
  [[ ${manifest%/*} == "${TMPDIR:-/tmp}" && ${manifest##*/} =~ ^troupe-check\.[a-zA-Z0-9]{8}$ ]] || exit 0
  [[ ! -L $manifest ]] || exit 0
  export TP_HC_FIXTURE_MANIFEST="$manifest"
  if [[ ${state[2]:-} == active ]]; then
    export TP_HC_FIXTURE_ROOT="$owned_root"
  fi
  finish 0
fi

run count python3.11 scripts/check-hc-leaks.py --count-only
manifest=$(mktemp -d "${TMPDIR:-/tmp}/troupe-check.XXXXXXXX")
owned_root=
export TP_HC_FIXTURE_MANIFEST="$manifest"
trap 'finish "$?"' EXIT
backend_pid=
frontend_pid=
trap 'cancel INT 130' INT
trap 'cancel TERM 143' TERM

status=0
if [[ $1 == check-ci ]]; then
  if [[ -z ${TP_HC_FIXTURE_ROOT:-} ]] && owned_root=$(mktemp -d /dev/shm/tp.XXXXXXXX 2>/dev/null); then
    if [[ -n $log_dir ]]; then
      printf '%s\n' "$owned_root" > "$log_dir/owned-fixture-root"
      stat -c '%d:%i' "$owned_root" > "$log_dir/owned-fixture-state"
      printf '%s\n' "$manifest" >> "$log_dir/owned-fixture-state"
    fi
    if python3.11 "$script_dir/ci_fixture.py" "$owned_root"; then
      if [[ -n $log_dir ]]; then
        echo active >> "$log_dir/owned-fixture-state"
      fi
      export TP_HC_FIXTURE_ROOT="$owned_root"
    fi
  fi
  echo "hc fixture root: ${TP_HC_FIXTURE_ROOT:-/tmp}"
  set -m
  if [[ $skip_backend != 1 ]]; then
    lane backend_target check-backend &
    backend_pid=$!
  else
    echo "[ci] skipping check-backend (CI_SKIP_BACKEND=1)"
  fi
  lane frontend &
  frontend_pid=$!
  set +m
  if [[ -n $backend_pid ]]; then
    wait "$backend_pid" || status=1
    backend_pid=
  fi
  wait "$frontend_pid" || status=1
  frontend_pid=
  if (( status == 0 )); then
    if [[ $skip_hc != 1 ]]; then
      set -m
      lane backend_target check-hc &
      backend_pid=$!
      set +m
      wait "$backend_pid" || status=1
      backend_pid=
    else
      echo "[ci] skipping check-hc (CI_SKIP_HC=1)"
    fi
  fi
else
  "$make_command" check-suite || status=$?
fi
if (( status != 0 )); then exit "$status"; fi
