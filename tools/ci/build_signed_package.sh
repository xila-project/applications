#!/usr/bin/env bash
# Build the staged application with a temporary signing seed.
set -euo pipefail

builder="${XILA_PACKAGE_EXECUTABLE:?}"
staging="${CI_PACKAGE_STAGING:?}"
output="${CI_PACKAGE_DIRECTORY:?}"
manifest="$staging/xila-package.json"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
umask 077

seed="$work/package.seed"
public_key="$work/package.pub"
if [[ "${SIGN_WITH_SECRET:-false}" == true ]]; then
  (set +x; printf '%s' "${PACKAGE_SIGNING_KEY:?Missing package signing seed}" | base64 --decode > "$seed")
  unset PACKAGE_SIGNING_KEY
  "$builder" key public "$seed" "$public_key"
  python3 tools/ci/check_signing_key.py "$manifest" packaging/public-keys.json "$public_key"
else
  "$builder" key generate "$seed" "$public_key"
fi

name="$(jq -er .name "$manifest")"
version="$(jq -er .version "$manifest")"
target="$(jq -er .target "$manifest")"
archive="$output/$name-$version-$target.xpk"
mkdir -p "$output"
"$builder" bundle build "$staging" "$work/bundle" --signing-key "$seed"
"$builder" bundle archive "$work/bundle" "$archive"
cp -- "$public_key" "$archive.pub"
