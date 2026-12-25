#!/usr/bin/env bash
# Differential test: dellingr vs reference Lua 5.2 and 5.4.
#
# A manual tool. The gate's reference comparison is the example corpus
# tests, tests/integration/corpus/run_examples.rs, which brokkr check runs;
# this script is for comparing chosen files or directories by hand, and it
# owns its own requirements (bash, GNU timeout unless --timeout 0, lua5.2,
# lua5.4, diff and python3). Explicit paths are relative to the caller.
# Follow symlinks given as operands, skip symlinks inside directories.
#
# Without arguments it takes the example corpus from its checked-in list,
# tests/common/examples.rs (through scripts/example_list.py); a
# directory argument is walked for its .lua files. It runs each script
# through dellingr and compares ordinary examples with the fixed reference
# runtimes. A file passes when
# its dellingr output matches either reference. Files tagged with -- DIFF:
# <reason> are expected to differ from both references; matching either one
# reports a stale marker after dellingr exits successfully. A DIFF file is
# judged by its -- EXPECT: transcript instead: dellingr's stdout must equal it
# byte for byte, with empty stderr, by the rules run_examples.rs documents
# (one contiguous run of EXPECT lines inside the leading comment header).
#
# Accepting either reference is deliberate: dellingr is a Lua 5.2/5.4 hybrid
# (the README's "Won't implement" list removes most of what separates the two),
# and where the references disagree, which one dellingr should follow is a
# per-feature decision, not a global one. A per-file reference pin would need
# upkeep on every example for little gain, since a file where both references
# agree cannot hide a regression, and a deliberate divergence is already
# marked with -- DIFF: <reason>.
#
# It compares each process's stdout and stderr together and ignores the
# references' exit status; the corpus tests compare stream by stream and
# require a matching reference to exit 0, so on a reference that errors
# silently or writes to stderr the two can disagree.
#
# Usage: diff_test.sh [--bin <path>] [--timeout <time>] [file-or-dir...]
#   --bin <path>                  use an already-built binary instead of building
#   --timeout <time>              per-process timeout in timeout(1) syntax
#                                 (default is in lib.sh); 0 disables it
#
# Output is intentionally terse: prints "ok" on success, or one failure line
# per failing script. Invalid timeout configuration exits 2; comparison
# failures exit 1.

set -u

# dellingr's character classes are fixed ASCII; reference Lua follows the
# locale. Pin the C locale so a Latin-1 host locale cannot make the references
# disagree on bytes 0x80..0xFF.
export LC_ALL=C

CALLER="$PWD"
SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)" || exit 1
CDPATH= cd -- "$SCRIPT_DIR/.." || exit 1
. "$SCRIPT_DIR/lib.sh" || exit 1

OUR_LUA=""
DIFF_TIMEOUT="$DEFAULT_DIFF_TIMEOUT"
while [ "$#" -gt 0 ]
do
    case "$1" in
        --bin|--timeout)
            if [ "$#" -lt 2 ]; then
                echo "$1 requires a value" >&2
                exit 2
            fi
            if [ "$1" = --bin ]; then
                case "$2" in
                    /*) OUR_LUA="$2" ;;
                    *) OUR_LUA="$CALLER/$2" ;;
                esac
            else
                DIFF_TIMEOUT="$2"
            fi
            shift 2
            ;;
        --)
            shift
            break
            ;;
        *) break ;;
    esac
done

DURATION_RE='^\+?([0-9]+([.][0-9]*)?|[.][0-9]+)([smhd])?$'
if [[ ! "$DIFF_TIMEOUT" =~ $DURATION_RE ]]; then
    echo "invalid --timeout: $DIFF_TIMEOUT" >&2
    exit 2
fi

TIMEOUT_MODE=""
TIMEOUT_BIN=""
ZERO_DURATION_RE='^\+?(0+([.]0*)?|[.]0+)[smhd]?$'
if [[ "$DIFF_TIMEOUT" =~ $ZERO_DURATION_RE ]]; then
    TIMEOUT_MODE=none
elif command -v timeout >/dev/null 2>&1; then
    TIMEOUT_BIN="$(command -v timeout)"
    TIMEOUT_MODE=external
else
    echo "missing timeout support; install GNU coreutils or pass --timeout 0" >&2
    exit 1
fi

if [ "$TIMEOUT_MODE" = external ]; then
    timeout_status=0
    "$TIMEOUT_BIN" "$DIFF_TIMEOUT" true >/dev/null 2>&1 || timeout_status=$?
    if [ "$timeout_status" -ne 0 ] && [ "$timeout_status" -ne 124 ]; then
        echo "invalid --timeout: $DIFF_TIMEOUT" >&2
        exit 2
    fi
fi

if [ -z "$OUR_LUA" ]; then
    OUR_LUA="$(dellingr_bin_built release)" || exit 1
fi
if [ ! -f "$OUR_LUA" ] || [ ! -x "$OUR_LUA" ]; then
    echo "FAIL: dellingr binary is not executable: $OUR_LUA" >&2
    exit 1
fi

exec python3 -B scripts/diff_test.py "$OUR_LUA" "$TIMEOUT_BIN" "$DIFF_TIMEOUT" "$CALLER" "$@"
