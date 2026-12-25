#!/usr/bin/env bash
# Stage, build, sign and verify one application, or all of them.
#
# Environment: CI_APPLICATION (an application name, or `all`),
# CI_WASM_DIRECTORY, CI_PACKAGE_STAGING, CI_PACKAGE_DIRECTORY,
# XILA_PACKAGE_EXECUTABLE, SIGN_WITH_SECRET and PACKAGE_SIGNING_KEY.
# The staging and package directories get one subdirectory for each
# application.
set -euo pipefail

applications="${CI_APPLICATION:?}"
staging="${CI_PACKAGE_STAGING:?}"
output="${CI_PACKAGE_DIRECTORY:?}"
# Give the signing seed to the signing command only.
seed="${PACKAGE_SIGNING_KEY:-}"
unset PACKAGE_SIGNING_KEY

if [[ "$applications" == all ]]; then
  # A signing key belongs to one application (decision record 0005).
  if [[ "${SIGN_WITH_SECRET:-false}" == true ]]; then
    echo "::error::a job that signs with a secret packages one application, not all"
    exit 1
  fi
  applications="$(python3 -c 'import sys; sys.path.insert(0, "tools"); import validate_manifests; print(*validate_manifests.APPS + validate_manifests.SERVICES)')"
fi

failed=()
for application in $applications; do
  echo "::group::$application"
  if ! CI_APPLICATION="$application" CI_PACKAGE_STAGING="$staging/$application" \
      mise run ci:stage-package ||
    ! PACKAGE_SIGNING_KEY="$seed" CI_PACKAGE_STAGING="$staging/$application" \
      CI_PACKAGE_DIRECTORY="$output/$application" mise run ci:build-signed-package ||
    ! CI_PACKAGE_DIRECTORY="$output/$application" \
      CI_PACKAGE_MANIFEST="packaging/$application.json" mise run ci:verify-package; then
    failed+=("$application")
  fi
  echo "::endgroup::"
done

if [[ ${#failed[@]} -gt 0 ]]; then
  echo "::error::packaging failed for: ${failed[*]}"
  exit 1
fi
