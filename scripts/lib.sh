#!/usr/bin/env bash
# Shared build and command-line helpers for the repository scripts.
#
# The scripts read no environment variables of their own; their tunables are
# the constants below, and per-run choices are command-line flags. The hotpath
# crate consumes HOTPATH_OUTPUT_PATH set by brokkr, and the harness reads
# BROKKR_MARKER_FIFO, also set by brokkr.

# Per-process timeout for manual diff_test.sh runs, in timeout(1) syntax.
readonly DEFAULT_DIFF_TIMEOUT=5s
# Virtual-memory cap applied by test_limited.sh, in KiB (2 GiB). The example
# runner reads this exact line (tests/integration/support/process.rs), so keep
# it a bare `readonly TEST_LIMIT_KB=<integer>` assignment.
readonly TEST_LIMIT_KB=2097152
REFERENCE_LUAS=("lua5.2" "lua5.4")
REFERENCE_LUA_LABELS=("Lua 5.2" "Lua 5.4")

brokkr_artifact() {
    if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
        echo "usage: brokkr_artifact <debug|release> <name> <bin|example> [features]" >&2
        return 2
    fi

    local profile="$1"
    local target_name="$2"
    local target_kind="$3"
    local features="${4:-}"
    local artifact
    local -a brokkr_args

    if ! command -v brokkr >/dev/null 2>&1; then
        echo "missing tool: brokkr (needed to build $target_kind $target_name)" >&2
        return 1
    fi

    brokkr_args=(build "$target_name")
    case "$profile" in
        debug) brokkr_args+=(--debug) ;;
        release) brokkr_args+=(--release) ;;
        *)
            echo "unsupported build profile: $profile" >&2
            return 2
            ;;
    esac
    case "$target_kind" in
        bin|example) ;;
        *)
            echo "unsupported target kind: $target_kind" >&2
            return 2
            ;;
    esac
    if [ -n "$features" ]; then
        brokkr_args+=(-F "$features")
    fi

    if ! artifact="$(brokkr "${brokkr_args[@]}")"; then
        echo "failed to build target: $target_kind $target_name ($profile)" >&2
        return 1
    fi

    if [ -z "$artifact" ]; then
        echo "brokkr did not print an executable for $target_kind $target_name" >&2
        return 1
    fi
    printf '%s\n' "$artifact"
}

dellingr_bin_built() {
    if [ "$#" -ne 1 ]; then
        echo "usage: dellingr_bin_built <debug|release>" >&2
        return 2
    fi
    brokkr_artifact "$1" dellingr bin
}

# Regular files only, in C-locale byte order. For the directories
# diff_test.sh is given; the corpus itself is listed in
# tests/common/examples.rs.
sorted_lua_files() {
    if [ "$#" -ne 1 ]; then
        echo "usage: sorted_lua_files <directory>" >&2
        return 2
    fi

    find "$1" -type f -name '*.lua' -print | LC_ALL=C sort
}
