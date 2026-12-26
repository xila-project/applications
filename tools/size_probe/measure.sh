#!/bin/sh
# Usage: tools/size_probe/measure.sh FEATURES
# FEATURES selects the probe features, for example `shell` or `transfer,graphics`.
# Set CC_thumbv7em_none_eabihf or LLVM_SIZE to use other tools than clang and llvm-size.
set -eu

feature=${1:?usage: measure.sh FEATURES}
directory=$(cd "$(dirname "$0")" && pwd)
target=thumbv7em-none-eabihf
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$directory/target}"
export CC_thumbv7em_none_eabihf="${CC_thumbv7em_none_eabihf:-clang}"
export BINDGEN_EXTRA_CLANG_ARGS_thumbv7em_none_eabihf="${BINDGEN_EXTRA_CLANG_ARGS_thumbv7em_none_eabihf:--ffreestanding}"
# The C code of WAMR needs the processor and the floating-point interface of the target.
export WAMR_CPU_FLAGS="${WAMR_CPU_FLAGS:--mcpu=cortex-m4 -mthumb -mfpu=fpv4-sp-d16 -mfloat-abi=hard}"

# Measure with the dependency versions of the repository.
cp "$directory/../../Cargo.lock" "$directory/Cargo.lock"
cd "$directory"
# WAMR reads `_stack_end`, which the linker script of a board defines.
cargo build --profile release-embedded --target "$target" --features "$feature" \
    --config "target.$target.rustflags=['-C', 'link-arg=--entry=probe', '-C', 'link-arg=--defsym=_stack_end=0']"

"${LLVM_SIZE:-llvm-size}" -A "$CARGO_TARGET_DIR/$target/release-embedded/xila-applications-size-probe" |
    awk '/^\.(text|rodata|data|bss) / { size[$1] = $2 }
        END {
            printf ".text %d\n.rodata %d\n.data %d\n.bss %d\n", size[".text"], size[".rodata"], size[".data"], size[".bss"]
            printf "Flash (.text + .rodata + .data) %d\n", size[".text"] + size[".rodata"] + size[".data"]
            printf "Static RAM (.data + .bss) %d\n", size[".data"] + size[".bss"]
        }'
