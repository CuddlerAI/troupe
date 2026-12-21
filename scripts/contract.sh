#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  generate|check) ;;
  *) echo 'Usage: scripts/contract.sh {generate|check}' >&2; exit 2 ;;
esac
if [[ "$1" == check ]]; then
  node scripts/contract-version.mjs
fi
stage=$(mktemp -d .contract-gen.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
cargo run --locked --quiet --bin openrpc > "$stage/openrpc.json"
node scripts/client-types.mjs "$stage/openrpc.json" "$stage/contract.ts"
if [[ "$1" == generate ]]; then
  mkdir -p protocol client/src/generated
  mv "$stage/openrpc.json" protocol/openrpc.json
  mv "$stage/contract.ts" client/src/generated/contract.ts
else
  status=0
  for file in protocol/openrpc.json client/src/generated/contract.ts; do
    if ! diff -q "$file" "$stage/${file##*/}"; then
      status=1
    fi
  done
  if (( status )); then
    echo 'Contract artifacts differ. Run: make generate' >&2
    exit 1
  fi
  node scripts/check-client-protocol-docs.mjs
fi
