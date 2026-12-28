#!/bin/sh
set -eu
export LC_ALL=C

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

validate_tag() {
  case "$1" in
    ""|[!A-Za-z0-9]*|*[!A-Za-z0-9._-]*|*..*|*.|*.lock) fail "Invalid release tag." ;;
  esac
}

validate_url() {
  case "$1" in
    *[!A-Za-z0-9._~:/%+-]*) fail "Invalid --base-url. Omit credentials, queries and fragments." ;;
  esac
  authority=${1#*://}
  authority=${authority%%/*}
  host=${authority%%:*}
  case "$host" in
    ""|.*|*..*|*[!A-Za-z0-9._-]*) fail "Invalid --base-url host." ;;
  esac
  if [ "$authority" != "$host" ]; then
    port=${authority#*:}
    case "$port" in
      ""|*[!0-9]*|??????*) fail "Invalid --base-url port." ;;
    esac
    [ "$port" -ge 1 ] && [ "$port" -le 65535 ] || fail "Invalid --base-url port."
  fi
  case "$1" in
    https://*) ;;
    http://*) [ "$host" = localhost ] || [ "$host" = 127.0.0.1 ] || fail "HTTP requires localhost or 127.0.0.1." ;;
    *) fail "Use an HTTPS or local HTTP --base-url." ;;
  esac
}

repo=""
tag=""
mirror=""
preview=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    -h|--help)
      echo "Usage: install-mac.sh [--repo owner/repo | --base-url URL] [--tag TAG | --preview]"
      echo "The default is the latest stable Troupe release. Use --preview with GitHub CLI for the latest prerelease."
      exit 0 ;;
    --preview) preview=1 ;;
    --repo|--tag|--base-url)
      [ -n "${2:-}" ] || fail "Missing value for $1."
      case "$1" in
        --repo)
          [ -z "$repo" ] || fail "Specify --repo only once."
          case "$2" in
            /*|*/|*/*/*|./*|*/.|*..*|*[!A-Za-z0-9._/-]*) fail "Invalid --repo. Use owner/repo." ;;
            */*) repo=$2 ;;
            *) fail "Use --repo owner/repo." ;;
          esac ;;
        --tag)
          [ -z "$tag" ] || fail "Specify --tag only once."
          validate_tag "$2"
          tag=$2 ;;
        --base-url)
          [ -z "$mirror" ] || fail "Specify --base-url only once."
          validate_url "$2"
          mirror=$(strip_trailing_slashes "$2") ;;
      esac
      shift ;;
    *) fail "Unknown argument. Run with --help for usage." ;;
  esac
  shift
done
if [ -n "$mirror" ] && { [ -n "$repo" ] || [ "$preview" = 1 ]; }; then
  fail "Cannot combine --base-url with --repo or --preview."
fi
if [ "$preview" = 1 ] && [ -n "$tag" ]; then
  fail "Cannot combine --preview and --tag."
fi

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

github_cli() {
  home_gh=""
  case "${HOME:-}" in
    /*) home_gh="$(strip_trailing_slashes "$HOME")/.local/bin/gh" ;;
  esac
  for candidate in "$(command -v gh || :)" "$home_gh" /opt/homebrew/bin/gh /usr/local/bin/gh; do
    if [ -f "$candidate" ] && [ -x "$candidate" ]; then
      GH_PROMPT_DISABLED=1 "$candidate" "$@" </dev/null && return 0
      break
    fi
  done
  fail "Cannot access the release. Install GitHub CLI (gh), run 'gh auth login' and check repository access."
}

fallback=0
if [ -n "$repo$tag" ] && [ -z "$mirror" ]; then fallback=1; fi
repo=${repo:-CuddlerAI/troupe}
protocols="=https"
use_gh=$preview
if [ "$preview" = 1 ]; then
  releases=$(github_cli api "repos/$repo/releases?per_page=100" --paginate --jq \
    '.[] | [.draft, .prerelease, .published_at, .tag_name] | @tsv')
  tag=$(printf '%s\n' "$releases" | awk -F '\t' '
    $1 == "false" && $2 == "true" && $3 > latest { latest = $3; tag = $4 }
    END { print tag }
  ')
  [ -n "$tag" ] || fail "No published prerelease found in $repo."
  validate_tag "$tag"
elif [ -n "$mirror" ]; then
  base="$mirror${tag:+/$tag}"
  case "$mirror" in
    http://*) protocols="=http,https" ;;
  esac
elif [ -n "$tag" ]; then
  base="https://github.com/$repo/releases/download/$tag"
else
  base="https://github.com/$repo/releases/latest/download"
fi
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

curl_download() {
  if [ "$1" = SHA256SUMS ]; then
    curl -fsSL --proto "$protocols" --tlsv1.2 "$base/$1" -o "$dir/$1" --proto-redir '=https'
  else
    curl -fL --proto "$protocols" --tlsv1.2 --progress-bar "$base/$1" -o "$dir/$1" --proto-redir '=https'
  fi
}

download() {
  if [ "$use_gh" = 0 ]; then
    if curl_download "$1"; then return 0; fi
    [ "$fallback" = 1 ] || fail "Failed to download $1."
    use_gh=1
  fi
  github_cli release download ${tag:+"$tag"} --repo "$repo" --pattern "$1" --clobber --output "$dir/$1"
}

download SHA256SUMS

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
download "$dmg"
(cd -- "$dir" && shasum -a 256 -c checksum)

mkdir "$dir/mnt"
hdiutil attach "$dir/$dmg" -nobrowse -readonly -mountpoint "$dir/mnt" >/dev/null
[ -d "$dir/mnt/Troupe.app" ] || fail "The disk image does not contain Troupe.app."

stage_dir=$(mktemp -d "$app_prefix/.Troupe-install.XXXXXXXX")
ditto "$dir/mnt/Troupe.app" "$stage_dir/Troupe.app"
[ -d "$stage_dir/Troupe.app" ] || fail "Failed to stage Troupe.app."

restart=0
if [ -d "$app" ]; then
  target=$(cd -- "$app" && pwd -P)
  pid=$(osascript -l JavaScript - "$target" <<'EOF'
ObjC.import("AppKit");
function run(argv) {
  const apps = $.NSRunningApplication.runningApplicationsWithBundleIdentifier("ai.cuddler.troupe").js;
  const matches = apps.filter(app => app.bundleURL.URLByResolvingSymlinksInPath.path.js === argv[0]);
  if (!matches.length) return 0;
  if (matches.length > 1) throw Error("Quit all copies of Troupe first.");
  const pid = matches[0].processIdentifier;
  if (!matches[0].terminate) throw Error("Troupe declined to quit.");
  return pid;
}
EOF
  ) || fail "Unable to check or quit Troupe. Quit it manually and retry."
  case "$pid" in
    ""|*[!0-9]*) fail "Unable to determine whether Troupe quit." ;;
    0) ;;
    *)
      restart=1
      remaining=15
      while kill -0 "$pid" 2>/dev/null; do
        [ "$remaining" -gt 0 ] || fail "Timed out waiting for Troupe to quit. Quit it manually and retry."
        sleep 1
        remaining=$((remaining - 1))
      done ;;
  esac
fi

if [ "$restart" = 1 ]; then
  osascript -l JavaScript - "$app" "$stage_dir/Troupe.app" <<'EOF'
ObjC.bindFunction("renamex_np", ["int", ["char *", "char *", "unsigned int"]]);
function run(argv) {
  const RENAME_SWAP = 0x00000002;
  if ($.renamex_np(argv[0], argv[1], RENAME_SWAP) !== 0) {
    throw Error("Cannot exchange the app bundles. The original app has been preserved.");
  }
}
EOF
else
  if exists "$app"; then
    mv -- "$app" "$stage_dir/Troupe.app.old"
  fi
  mv -- "$stage_dir/Troupe.app" "$app"
fi
rm -rf -- "$stage_dir" || true
stage_dir=""
printf 'Installed %s\n' "$app"
if [ "$restart" = 1 ]; then open "$app"; fi
