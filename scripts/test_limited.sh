#!/usr/bin/env bash
# Apply the smaller of TEST_LIMIT_KB and the inherited hard address-space
# cap before exec, leaving the caller's working directory unchanged.
. "$(dirname -- "${BASH_SOURCE[0]}")/lib.sh" || exit 2
if [ "$#" -eq 0 ]; then
    echo "usage: test_limited.sh COMMAND [ARG...]" >&2
    exit 2
fi
hard="$(ulimit -Hv)" || exit 2
limit="$TEST_LIMIT_KB"
if [ "$hard" != unlimited ] && [ "$hard" -lt "$limit" ]; then
    limit="$hard"
fi
if ! ulimit -v "$limit"; then
    echo "cannot set virtual-memory limit to: $limit KiB" >&2
    exit 2
fi
exec -- "$@"
