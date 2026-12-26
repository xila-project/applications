#!/usr/bin/env bash
# Build the native programs that a package installs, and check each image with
# the loader rules of the locked Core revision.
#
# Usage: tools/build_native.sh <package> [<target>...]
#
# A native program is a static position-independent file. Its standard library
# needs the same code model, which only the nightly compiler of Core can build.
set -euo pipefail

package="${1:?Usage: $0 <package> [<target>...]}"
shift
targets=("$@")
(( ${#targets[@]} )) || targets=(x86_64-unknown-linux-gnu thumbv7em-none-eabihf riscv32imac-unknown-none-elf)

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
output="${CARGO_TARGET_DIR:-$root/target}"
name="${package#xila-}"
name="${name//-/_}"

sdk="$(cargo metadata --locked --format-version 1 --manifest-path "$root/Cargo.toml" |
  python3 -c 'import json, sys; print(*(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"] == "xila-sys"))')"
core="$(git -C "$(dirname -- "$sdk")" rev-parse --show-toplevel)"
read_nightly() { sed -n 's/^nightly_version = "\(.*\)"$/\1/p' "$1/mise.toml"; }
if [[ "$(read_nightly "$root")" != "$(read_nightly "$core")" ]]; then
  echo "::error::nightly_version must be $(read_nightly "$core"), the version of the locked Core revision"
  exit 1
fi

# Cargo reads its configuration from the working directory. The one of this
# repository selects a linker for programs of the host.
cd /
for target in "${targets[@]}"; do
  RUSTFLAGS="-Crelocation-model=pic -Clinker=rust-lld" \
    cargo build --locked --manifest-path "$root/Cargo.toml" --target-dir "$output" \
    -p "$package" --bin "$name" --features guest --target "$target" --profile release-wasm \
    -Zbuild-std=core,alloc,compiler_builtins -Zbuild-std-features=compiler-builtins-mem
  case "$target" in
    x86_64-*) options=(--machine x86_64) ;;
    thumbv7em-*) options=(--machine arm --float-abi hard) ;;
    riscv32imac-*) options=(--machine riscv32 --float-abi soft) ;;
    *) echo "::error::no loader rules for $target"; exit 1 ;;
  esac
  image="$output/$target/release-wasm/$name"
  python3 "$core/tools/sdk/check_elf.py" "$image" "${options[@]}"
  # The loader copies the segments to RAM, unless the board has a code store.
  readelf --program-headers --wide "$image" | awk -v name="$name ($target)" -v file="$(stat -c %s "$image")" \
    '$1 == "LOAD" { size = strtonum($6); memory += size; if ($0 ~ / RW /) writable += size }
     END { printf "%s: file %d bytes, segments %d bytes, writable %d bytes\n", name, file, memory, writable }'
done
