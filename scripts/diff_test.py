"""Manual comparison driver for diff_test.sh. Keep pathnames as argv entries
and output as bytes. Only the shell wrapper handles options and builds.
"""

import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

from example_list import ROOT, ListError, listed_paths

REFERENCES = ("lua5.2", "lua5.4")
WHITE_SPACE = " \t\n\r\v\f\x85\xa0\u1680\u2028\u2029\u202f\u205f\u3000" + "".join(
    chr(code) for code in range(0x2000, 0x200b)
)


def lua_files(directory):
    """Like find -H, with every traversal/stat error propagated."""
    with os.scandir(directory) as entries:
        for entry in entries:
            mode = entry.stat(follow_symlinks=False).st_mode
            if stat.S_ISDIR(mode):
                yield from lua_files(entry.path)
            elif stat.S_ISREG(mode) and entry.name.endswith(".lua"):
                yield Path(entry.path)


def discover(caller, operands):
    if not operands:
        return [ROOT / path for path in listed_paths(ROOT)]
    paths = []
    for operand in operands:
        if not operand:
            raise ValueError("empty path")
        path = Path(caller) / operand
        mode = path.stat().st_mode
        if stat.S_ISDIR(mode):
            paths.extend(sorted(lua_files(path), key=os.fsencode))
        elif stat.S_ISREG(mode):
            paths.append(path)
        else:
            raise ValueError(f"expected a file or directory: {path}")
    if not paths:
        raise ValueError("no Lua scripts found")
    return paths


def transcript(source):
    """Read both markers in one pass. Mirror run_examples.rs::oracle:
    Rust trim_ascii excludes VT, trim_start uses Unicode White_Space
    (Python also strips U+001C through U+001F), and only LF splits lines.
    """
    header = True
    diverges = False
    expected = bytearray()
    last = None
    for number, raw in enumerate(source.decode("utf-8").split("\n"), 1):
        line = raw.removesuffix("\r")
        header = header and line.startswith("--") and not line.startswith("--[")
        if line.startswith("-- DIFF:"):
            diverges = True
            if not line.removeprefix("-- DIFF:").strip(" \t\r\n\f"):
                raise ValueError(f"line {number}: diff marker requires a reason")
        if not line.lstrip(WHITE_SPACE).startswith("-- EXPECT"):
            continue
        if not header:
            raise ValueError(f"line {number}: -- EXPECT: belongs in the leading comment header")
        if last is not None and number != last + 1:
            raise ValueError("-- EXPECT: lines must form one contiguous run")
        if line != "-- EXPECT:" and not line.startswith("-- EXPECT: "):
            raise ValueError(f"line {number}: malformed -- EXPECT: line")
        expected.extend(line[len("-- EXPECT: "):].encode("utf-8"))
        expected.append(10)
        last = number
    if diverges and not expected:
        raise ValueError("a DIFF example needs its expected stdout as -- EXPECT: lines")
    if expected and not diverges:
        raise ValueError("-- EXPECT: lines are only for DIFF examples")
    return bytes(expected) if diverges else None


def same(left, right, *, show=False):
    mode = "-u" if show else "-q"
    output = sys.stderr if show else subprocess.DEVNULL
    status = subprocess.run(["diff", mode, left, right], stdout=output).returncode
    if status not in (0, 1):
        raise OSError(f"diff exited {status}")
    return status == 0


def run(prefix, command, output, errors=None):
    # Copy through a pipe so a failed capture write reaches the driver even
    # when the child ignores output errors. Keep large outputs off the heap.
    with output.open("wb") as sink, subprocess.Popen(
        [*prefix, *command], stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT if errors is None else errors,
    ) as child:
        shutil.copyfileobj(child.stdout, sink)
    if prefix and child.returncode == 124:
        raise ValueError(f"{command[0]}: timeout")
    return child.returncode


def compare(path, binary, prefix, work):
    source = path.read_bytes()
    expected = transcript(source)
    ours = work / "dellingr"
    with (work / "stderr").open("wb") as errors:
        status = run(prefix, [binary, "--quiet", path], ours,
                     errors if expected is not None else None)
    if status or (work / "stderr").stat().st_size:
        for capture in (ours, work / "stderr"):
            with capture.open("rb") as stream:
                shutil.copyfileobj(stream, sys.stderr.buffer)
        raise ValueError(f"dellingr exited {status}" if status else "dellingr wrote to stderr")
    if expected is not None:
        golden = work / "expected"
        if golden.write_bytes(expected) != len(expected):
            raise OSError("short transcript write")
        if not same(golden, ours, show=True):
            raise ValueError("stdout differs from its -- EXPECT: transcript")

    matches = []
    for tool in REFERENCES:
        output = work / tool
        run(prefix, [tool, "-E", path], output)
        if same(ours, output):
            matches.append(tool)
    if path.read_bytes() != source:
        raise ValueError("source changed during comparison")
    if expected is not None and matches:
        raise ValueError(f"stale DIFF marker, matches {' and '.join(matches)}")
    if expected is None and not matches:
        for tool in REFERENCES:
            same(ours, work / tool, show=True)
        raise ValueError("output mismatch")


def main(binary, timeout, duration, caller, *operands):
    prefix = [timeout, duration] if timeout else []
    failed = False
    try:
        paths = discover(caller, operands)
        # With timeout in front, a missing interpreter would otherwise
        # appear to be an ordinary (ignored) reference exit status.
        for tool in REFERENCES:
            if shutil.which(tool) is None:
                raise OSError(f"missing reference executable: {tool}")
        # A simultaneous check deletes .scratch. Keep this run's private
        # captures beside it, outside the example tree. Git ignores the
        # prefix, since a killed run cannot remove its directory.
        with tempfile.TemporaryDirectory(dir=ROOT, prefix=".diff-") as work:
            for path in paths:
                try:
                    compare(path, binary, prefix, Path(work))
                except (OSError, ValueError) as error:
                    print(f"FAIL: {path} ({error})")
                    failed = True
    except (ListError, OSError, ValueError) as error:
        print(f"FAIL: {error}")
        return 1
    if failed:
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
