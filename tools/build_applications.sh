#!/usr/bin/env bash
# Build and size-optimize the selected WASI guest applications.
#
# Usage: tools/build_applications.sh [--config <path>] [--no-locked] <package>...
#
# Released guests carry a standard library built for size and trap on panic
# without a message (documentation/decisions/0036). The options are unstable,
# so only this command sets RUSTC_BOOTSTRAP for the pinned compiler. It needs
# the rust-src component. RUSTFLAGS replaces any inherited flags, so that every
# machine builds the same modules. For a guest with panic messages, run Cargo
# without them.
set -euo pipefail

config=""
locked=1
packages=()
while (( $# > 0 )); do
  case "$1" in
    --config)
      config="${2:?missing argument for --config}"
      shift 2
      ;;
    --no-locked)
      locked=0
      shift
      ;;
    --)
      shift
      packages+=("$@")
      break
      ;;
    -*)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
    *)
      packages+=("$1")
      shift
      ;;
  esac
done

if (( ${#packages[@]} == 0 )); then
  echo "Usage: $0 [--config <path>] [--no-locked] <package>..." >&2
  exit 2
fi

script_directory="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_directory/.." && pwd)"

cargo_args=(--manifest-path "$repo_root/Cargo.toml")
if (( locked )); then
  cargo_args+=(--locked)
fi
if [[ -n "$config" ]]; then
  cargo_args+=(--config "$config")
fi
for package in "${packages[@]}"; do
  cargo_args+=(-p "$package")
done

RUSTC_BOOTSTRAP=1 \
RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort" \
cargo build "${cargo_args[@]}" --target wasm32-wasip1 --profile release-wasm \
  -Zbuild-std=std,panic_abort -Zbuild-std-features=optimize_for_size

output_directory="${CARGO_TARGET_DIR:-$repo_root/target}/wasm32-wasip1/release-wasm"
# The enabled proposals are exactly those the host accepts: keep them in sync
# with executables/wasm/src/host/engine.rs, so the optimizer can neither reject
# a guest nor emit an instruction the engine refuses. Everything else stays off.
for package in "${packages[@]}"; do
  name="${package#xila-}"
  name="${name//-/_}"
  module="$output_directory/$name.wasm"
  wasm-opt -Oz \
    --strip-debug \
    --strip-dwarf \
    --strip-producers \
    --enable-mutable-globals \
    --enable-sign-ext \
    --enable-nontrapping-float-to-int \
    --enable-multivalue \
    --enable-bulk-memory \
    --enable-reference-types \
    --enable-tail-call \
    --enable-extended-const \
    --enable-custom-page-sizes \
    "$module" -o "$module.optimized"
  mv -- "$module.optimized" "$module"
done
