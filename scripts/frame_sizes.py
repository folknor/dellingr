#!/usr/bin/env python3
"""Print the native frame size of every function in a binary whose symbol
matches one of the given substrings.

Usage: scripts/frame_sizes.py [--calls | --body] <binary> <substring>...

Frame size is read from straight-line prologue `sub $N, %rsp` instructions
(x86-64 only), plus pushes, up to the first control transfer. This includes
unrolled stack probes, but cannot measure looped probes or dynamic frames.
A function with no `sub rsp` reports only the bytes pushed. Symbols are
demangled by objdump; the match is a plain substring test against the
demangled name, so `call_unguarded` matches every monomorphization and
closure containing it. Functions that were inlined into their callers do not
appear; measure the caller then.

With `--calls`, each matched function is followed by the distinct call
targets in its body, one per line, indented. These help compare inlining;
indirect calls and tail jumps are not included. With `--body`, the
matched functions' instructions are printed with addresses blanked, so two
builds' bodies can be diffed to find where spills or live ranges changed.
"""

import re
import subprocess
import sys


PREFIX = re.compile(
    r"(?:(?:rep(?:e|z|ne|nz)?|bnd|notrack|lock|data16|addr32|[cdefgs]s|rex(?:\.[WRXB]+)?)\s+)*"
)
TRANSFER = re.compile(r"(?:l?call|l?ret|iret|l?j|loop|syscall|sysenter|sysexit|sysret|int|ud2|hlt|xbegin)")
WORD_REGISTER = re.compile(r"%(?:[abcd]x|[sb]p|[sd]i|r(?:[89]|1[0-5])w)$")


def instruction(body):
    """Separate objdump prefixes from the mnemonic and operands."""
    prefix = PREFIX.match(body).group()
    parts = body[len(prefix):].split(None, 1)
    return prefix, parts[0] if parts else "", parts[1] if len(parts) > 1 else ""


def push_size(prefix, mnemonic, operands):
    if mnemonic not in {"push", "pushq", "pushw", "pushf", "pushfq", "pushfw"}:
        return 0
    if mnemonic.endswith("w") or "data16" in prefix or WORD_REGISTER.fullmatch(operands):
        return 2
    return 8


def blank_addresses(body):
    # Only target operands and objdump comments contain bare addresses.
    # Hex-only symbol names and mnemonics such as fadd must survive.
    _, mnemonic, operands = instruction(body)
    if TRANSFER.match(mnemonic) and re.match(r"[0-9a-f]+\b", operands):
        body = body[:-len(operands)] + re.sub(r"^[0-9a-f]+", "ADDR", operands)
    return re.sub(r"(#\s*)[0-9a-f]+\b", r"\1ADDR", body)


def main() -> int:
    args = sys.argv[1:]
    calls = False
    body_dump = False
    if args and args[0] == "--calls":
        calls = True
        args = args[1:]
    elif args and args[0] == "--body":
        body_dump = True
        args = args[1:]
    if len(args) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    binary = args[0]
    needles = args[1:]
    file_info = subprocess.run(
        ["objdump", "-f", binary],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    architecture = re.search(r"^\s*architecture:\s*([^,\s]+)", file_info, re.MULTILINE)
    if architecture is None or architecture.group(1) not in {
        "i386:x86-64",
        "x86-64",
        "x86_64",
        "i386:x86_64",
    }:
        print(f"{binary}: expected an x86-64 binary", file=sys.stderr)
        return 1

    text = subprocess.run(
        ["objdump", "-d", "--no-show-raw-insn", "-C", binary],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    header = re.compile(r"^[0-9a-f]+ <(.*)>:$")
    call = re.compile(r"[0-9a-f]+ <(.*)>$")
    name = None
    matched = False
    pushes = push_bytes = 0
    allocation = 0
    prologue = True
    targets: list[str] = []
    matched_symbols = 0

    def flush() -> None:
        if matched and not body_dump:
            print(f"{allocation + push_bytes}\tsub={allocation}\tpushes={pushes}\t{name}")
        if calls and matched:
            for target in targets:
                print(f"\t{target}")

    for line in text.splitlines():
        m = header.match(line)
        if m:
            flush()
            name = m.group(1)
            matched = any(n in name for n in needles)
            if matched:
                matched_symbols += 1
            pushes = push_bytes = 0
            allocation = 0
            prologue = True
            targets = []
            if matched and body_dump:
                print(f"<{name}>:")
            continue
        if name is None or not matched:
            continue
        body = line.split("\t", 1)[1].strip() if "\t" in line else ""
        if body_dump:
            print(blank_addresses(body))
            continue
        prefix, mnemonic, operands = instruction(body)
        if calls and mnemonic in {"call", "callq"}:
            target = call.fullmatch(operands)
            if target and target.group(1) not in targets:
                targets.append(target.group(1))
        if not prologue:
            continue
        if TRANSFER.match(mnemonic):
            prologue = False
        elif size := push_size(prefix, mnemonic, operands):
            pushes += 1
            push_bytes += size
        elif mnemonic in {"sub", "subq"}:
            sub = re.fullmatch(r"\$(0x[0-9a-f]+|\d+),\s*%rsp", operands)
            if sub:
                allocation += int(sub.group(1), 0)
    flush()
    if matched_symbols == 0:
        print(f"{binary}: no symbols matched: {', '.join(needles)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
