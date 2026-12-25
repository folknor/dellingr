#!/usr/bin/env python3
"""Filter `perf annotate --stdio` output down to its hot instructions.

    perf_hot_lines.py <annotate-output> [min-percent] [context]

Prints every disassembly line whose sample percentage is at least
`min-percent` (default 0.5), with `context` cold lines either side
(default 2), and a `--` separator between non-adjacent runs.
"""

import math
import sys


def percent(line: str) -> float | None:
    head, _, body = line.partition(":")
    if not body.strip():
        return None
    try:
        value = float(head)
    except ValueError:
        return None
    return value if 0 <= value <= 100 else None


def main() -> int:
    if not 2 <= len(sys.argv) <= 4:
        print(__doc__, file=sys.stderr)
        return 2
    path = sys.argv[1]
    try:
        threshold = float(sys.argv[2]) if len(sys.argv) > 2 else 0.5
        context = int(sys.argv[3]) if len(sys.argv) > 3 else 2
        if not math.isfinite(threshold) or threshold < 0 or context < 0:
            raise ValueError("min-percent and context must be finite and nonnegative")
    except ValueError as error:
        print(error, file=sys.stderr)
        return 2
    with open(path, encoding="utf-8", errors="replace") as f:
        lines = f.read().splitlines()
    keep = set()
    for i, line in enumerate(lines):
        if (value := percent(line)) is not None and value >= threshold:
            keep.update(range(max(0, i - context), min(len(lines), i + context + 1)))
    last = None
    for i in sorted(keep):
        if last is not None and i != last + 1:
            print("--")
        print(lines[i])
        last = i
    return 0


if __name__ == "__main__":
    sys.exit(main())
