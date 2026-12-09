#!/usr/bin/env bash
# Test and publish the `xila/integration` branches of the WAMR forks. See
# "Update the WAMR forks" in executables/wasm/README.md.
#
# Usage:
#   tools/wamr_forks.sh test <WAMR checkout> <build directory>
#   tools/wamr_forks.sh tag <WAMR checkout> <SDK checkout> <tag>
#
# `test` runs the WAMR unit test suites that the Xila patches change. It needs
# CMake, wabt and the WASI SDK (`WASISDK_ROOT`, default /opt/wasi-sdk).
#
# `tag` pushes both branches and creates an annotated tag with the same name in
# each fork. Run `git fetch origin` in both checkouts before you rebase: the
# push refuses to replace commits that the last fetch did not see. The script
# never moves or deletes a published tag.
set -euo pipefail

branch=xila/integration
submodule=crates/wamr-sys/wasm-micro-runtime

fail() {
    echo "$*" >&2
    exit 1
}

usage() {
    echo "usage: $0 test <WAMR checkout> <build directory>" >&2
    echo "       $0 tag <WAMR checkout> <SDK checkout> <tag>" >&2
    exit 2
}

run_tests() {
    # Global, because the exit trap restores the file after this function returns.
    list="$1/tests/unit/CMakeLists.txt"
    local wamr="$1" build="$2" suite
    local -a unused=()
    git -C "$wamr" diff --quiet HEAD -- tests/unit/CMakeLists.txt ||
        fail "$list has local changes"

    # The complete unit test tree needs an LLVM build. Keep only the suites that
    # differ from upstream, for the duration of this run.
    while read -r suite; do
        if git -C "$wamr" diff --quiet "upstream/main...HEAD" -- "tests/unit/$suite"; then
            unused+=(-e "\#^ *add_subdirectory($suite)#d")
        fi
    done < <(sed -n 's/^ *add_subdirectory(\([^)]*\))$/\1/p' "$list")

    trap 'git -C "${list%/*}" checkout --quiet -- CMakeLists.txt' EXIT
    [[ ${#unused[@]} -eq 0 ]] || sed -i "${unused[@]}" "$list"
    cmake -S "$wamr/tests/unit" -B "$build"
    cmake --build "$build" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
    ctest --test-dir "$build" --output-on-failure --no-tests=error
}

publish() {
    local wamr="$1" sdk="$2" tag="$3" repository wamr_commit pinned_commit
    [[ "$tag" == xila-integration-* ]] || fail "the tag must start with xila-integration-"

    for repository in "$wamr" "$sdk"; do
        git -C "$repository" rev-parse --verify --quiet "refs/heads/$branch" >/dev/null ||
            fail "$repository has no branch $branch"
        if git -C "$repository" rev-parse --verify --quiet "refs/tags/$tag" >/dev/null ||
            [[ -n "$(git -C "$repository" ls-remote origin "refs/tags/$tag")" ]]; then
            fail "tag $tag exists in $repository, use a new name"
        fi
    done

    wamr_commit="$(git -C "$wamr" rev-parse "$branch")"
    pinned_commit="$(git -C "$sdk" rev-parse "$branch:$submodule")"
    [[ "$pinned_commit" == "$wamr_commit" ]] ||
        fail "the SDK submodule is at $pinned_commit, WAMR $branch is at $wamr_commit"

    # WAMR goes first: an SDK tag must never name a commit that cannot be fetched.
    push_tag "$wamr" "$tag" \
        "The tag $tag of the Rust SDK fork uses this commit as its WAMR submodule. Never move or delete this tag."
    push_tag "$sdk" "$tag" \
        "The WAMR submodule of this commit is $wamr_commit, tag $tag of the WAMR fork. Never move or delete this tag."
}

push_tag() {
    local repository="$1" tag="$2" message="$3"
    git -C "$repository" tag --annotate "$tag" "$branch" \
        --message "Xila integration state: $tag" --message "$message"
    if ! git -C "$repository" push --atomic --force-with-lease="$branch" \
        origin "$branch" "refs/tags/$tag"; then
        git -C "$repository" tag --delete "$tag"
        fail "the push from $repository failed and published nothing from it"
    fi
}

case "${1:-}" in
test) [[ $# -eq 3 ]] || usage; run_tests "$2" "$3" ;;
tag) [[ $# -eq 4 ]] || usage; publish "$2" "$3" "$4" ;;
*) usage ;;
esac
