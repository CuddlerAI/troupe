#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
  echo "Build on the Mac that will run Troupe." >&2
  exit 1
fi

valid_release_repo() {
  local LC_ALL=C
  [[ $1 =~ ^[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+$ && $1 != ./* && $1 != */. && $1 != *..* ]]
}

export TROUPE_RELEASE_REPO=${TROUPE_RELEASE_REPO:-CuddlerAI/troupe}
if ! valid_release_repo "$TROUPE_RELEASE_REPO"; then
  echo "TROUPE_RELEASE_REPO must be owner/repo using ASCII letters, digits, '.', '_' or '-' without '.' segments or '..'." >&2
  exit 1
fi

cd "$(dirname "$0")/.."
version=$(node scripts/check-version-sync.mjs)
arch=$(node -p 'process.arch')
case "$arch" in
  arm64) target=aarch64-apple-darwin ;;
  x64) target=x86_64-apple-darwin ;;
  *) echo "Unsupported macOS architecture: $arch" >&2; exit 1 ;;
esac
bash scripts/build-trp.sh "$target"
binary=$(cd "${CARGO_TARGET_DIR:-target}/trp-bin" && pwd)/trp-$target
cd client
npm run build

stage=$(mktemp -d "${TMPDIR:-/tmp}/troupe-app.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/app/dist"
install -m 755 "$binary" "$stage/trp"
cp package.json "$stage/app/"
cp dist/{index.html,favicon.svg,renderer.js,renderer.css,preload.js,style.css} "$stage/app/dist/"
main=$(node -p "require('./package.json').main")
esbuild src/main.ts --bundle --platform=node --external:electron --outfile="$stage/app/$main" \
  --define:__TROUPE_RELEASE_REPO__="\"$TROUPE_RELEASE_REPO\""

sign=()
if [[ -n ${TROUPE_MAC_SIGN_IDENTITY:-} || -n ${TROUPE_MAC_NOTARY_PROFILE:-} ]]; then
  sign+=("--osx-sign.identity=${TROUPE_MAC_SIGN_IDENTITY:?set the Developer ID Application identity}")
  sign+=("--osx-notarize.keychainProfile=${TROUPE_MAC_NOTARY_PROFILE:?set the notarytool keychain profile}")
fi
electron-packager "$stage/app" Troupe --icon="$PWD/assets/icon.icns" --out=release --overwrite --no-prune --arch="$arch" \
  --extra-resource="$stage/trp" "${sign[@]+"${sign[@]}"}" \
  --app-bundle-id=ai.cuddler.troupe --electron-version="$(node -p "require('electron/package.json').version")" \
  --download.cacheRoot="$PWD/release/.electron-cache"
bundle="release/Troupe-darwin-$arch/Troupe.app"
icon=$(plutil -extract CFBundleIconFile raw -o - "$bundle/Contents/Info.plist")
if [[ $icon != *.icns ]]; then icon+=.icns; fi
if [[ $icon == */* || ! -f "$bundle/Contents/Resources/$icon" ]] || ! cmp -s "$PWD/assets/icon.icns" "$bundle/Contents/Resources/$icon"; then
  echo "Troupe.app CFBundleIconFile does not reference the final icon. Check electron-packager --icon and Resources/$icon." >&2
  exit 1
fi
if [[ -z ${TROUPE_MAC_SIGN_IDENTITY:-} ]]; then
  codesign --force --deep --sign - "$bundle"
fi
embedded="$bundle/Contents/Resources/trp"
codesign --verify --strict "$embedded"
codesign --verify --deep --strict "$bundle"
[[ $("$embedded" --version) == "$("$binary" --version)" ]]
[[ $("$embedded" --build-info | node -pe 'JSON.parse(require("fs").readFileSync(0)).controlVersion') == "$version" ]]
[[ $(plutil -extract CFBundleShortVersionString raw -o - "$bundle/Contents/Info.plist") == "$version" ]]
if [[ -n ${TROUPE_MAC_SIGN_IDENTITY:-} ]]; then
  xcrun stapler validate "$bundle"
fi

dmg="Troupe-$version-darwin-$arch.dmg"
mkdir "$stage/dmg"
ditto "$bundle" "$stage/dmg/Troupe.app"
ln -s /Applications "$stage/dmg/Applications"
hdiutil create -volname Troupe -srcfolder "$stage/dmg" -format UDZO "$stage/$dmg"
hdiutil verify "$stage/$dmg"
mv "$stage/$dmg" release/
(cd release && shasum -a 256 "$dmg" > SHA256SUMS)
