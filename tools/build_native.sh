#!/usr/bin/env bash
# Build the native programs that a package installs, and check each image with
# the image checker of the locked Core revision. The checker does not read the
# extensions of a RISC-V image, which the loader also checks.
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
# Absolute, because the working directory changes below.
output="$(realpath --canonicalize-missing -- "${CARGO_TARGET_DIR:-$root/target}")"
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
    *) echo "::error::no options of the image checker for $target"; exit 1 ;;
  esac
  image="$output/$target/release-wasm/$name"
  python3 "$core/tools/sdk/check_elf.py" "$image" "${options[@]}"
  # The loader reserves one block for the addresses of all segments, with the
  # gaps between them. The linker script starts at address 0.
  memory=0 writable=0
  while read -r type _ address _ _ size flags _; do
    [[ "$type" == LOAD ]] || continue
    if (( address + size > memory )); then memory=$((address + size)); fi
    if [[ "$flags" == RW* ]]; then writable=$((writable + size)); fi
  done < <(readelf --program-headers --wide "$image")
  (( memory > 0 )) || { echo "::error::readelf shows no segment in $image"; exit 1; }
  echo "$name ($target): file $(stat -c %s "$image") bytes, image in RAM $memory bytes, writable $writable bytes"
done
