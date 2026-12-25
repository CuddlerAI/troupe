#!/bin/sh
set -eu

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

strip_trailing_slashes() {
  path=$1
  while [ "${path%/}" != "$path" ]; do
    path=${path%/}
  done
  printf '%s' "$path"
}

[ "$(uname -s)" = Darwin ] || fail "Troupe desktop requires macOS."
case "$(uname -m)" in
  arm64) arch=arm64 ;;
  x86_64) arch=x64 ;;
  *) fail "Unsupported macOS architecture. Use Apple Silicon or Intel." ;;
esac

app_dir="${TROUPE_APP_DIR:-/Applications}"
if [ ! -d "$app_dir" ] || [ ! -w "$app_dir" ]; then
  fail "Choose an existing, writable application directory with TROUPE_APP_DIR: $app_dir"
fi

base="https://github.com/CuddlerAI/troupe/releases/latest/download"
app_prefix=$(strip_trailing_slashes "$app_dir")
tmp_prefix=$(strip_trailing_slashes "${TMPDIR:-/tmp}")
app="$app_prefix/Troupe.app"
dir=""
stage_dir=""

exists() {
  [ -e "$1" ] || [ -L "$1" ]
}

cleanup() {
  if [ -n "$dir" ] && [ -d "$dir/mnt" ]; then
    hdiutil detach "$dir/mnt" >/dev/null 2>&1 || hdiutil detach -force "$dir/mnt" >/dev/null 2>&1 || true
  fi
  if [ -n "$stage_dir" ]; then
    if ! exists "$app" && exists "$stage_dir/Troupe.app.old"; then
      if mv -- "$stage_dir/Troupe.app.old" "$app"; then
        rm -rf -- "$stage_dir" || true
      else
        printf 'Failed to restore %s; previous app remains at %s\n' "$app" "$stage_dir/Troupe.app.old" >&2
      fi
    else
      rm -rf -- "$stage_dir" || true
    fi
  fi
  if [ -n "$dir" ]; then
    rm -rf -- "$dir" || true
  fi
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
dir=$(mktemp -d "$tmp_prefix/troupe-install.XXXXXXXX")
curl -fsSL --proto '=https' --tlsv1.2 "$base/SHA256SUMS" -o "$dir/SHA256SUMS"

export LC_ALL=C
awk -v arch="$arch" '
  $2 ~ ("-darwin-" arch "[.]dmg$") {
    if (NF != 2 || $0 != $1 "  " $2 || length($1) != 64 || $1 !~ /^[0-9a-fA-F]+$/) bad = 1
    count++
    print
  }
  END { exit (bad || count != 1) }
' "$dir/SHA256SUMS" > "$dir/checksum" || fail "Expected exactly one valid $arch disk image entry in SHA256SUMS."
read -r _ dmg < "$dir/checksum"
case "$dmg" in
  ""|*/*|*..*|*[!A-Za-z0-9._-]*) fail "Missing or invalid $arch disk image name in SHA256SUMS." ;;
  Troupe-*-darwin-"$arch".dmg) ;;
  *) fail "Unexpected $arch disk image name in SHA256SUMS." ;;
esac

printf 'Downloading %s...\n' "$dmg"
curl -fL --proto '=https' --tlsv1.2 --progress-bar "$base/$dmg" -o "$dir/$dmg"
(cd -- "$dir" && shasum -a 256 -c checksum)

mkdir "$dir/mnt"
hdiutil attach "$dir/$dmg" -nobrowse -readonly -mountpoint "$dir/mnt" >/dev/null
[ -d "$dir/mnt/Troupe.app" ] || fail "The disk image does not contain Troupe.app."

stage_dir=$(mktemp -d "$app_prefix/.Troupe-install.XXXXXXXX")
ditto "$dir/mnt/Troupe.app" "$stage_dir/Troupe.app"
if exists "$app"; then
  mv -- "$app" "$stage_dir/Troupe.app.old"
fi
mv -- "$stage_dir/Troupe.app" "$app"
rm -rf -- "$stage_dir" || true
stage_dir=""
printf 'Installed %s\n' "$app"
