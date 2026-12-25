#!/usr/bin/env python3
"""Keeps the inventory of places where Rust calls back into Lua current.

Every call made from Rust runs on the native stack, so the native-stack
envelope (docs/limits.md, "Native stack") depends on every compiled caller
path that can end in one. reference/native-calls.md describes the guard;
reference/native-calls.toml is the inventory this script checks the source
against. Run with no arguments; it prints `ok` when everything holds, and
one line per problem otherwise.

    python3 scripts/native_calls.py           # check
    python3 scripts/native_calls.py sites     # list every call site to an
                                              # inventoried function

The model is lexical, not a compiler call graph. It finds `fn` items and
their bodies (closure bodies count as part of the enclosing function, and a
library callback written as a closure in a registration list, `("id",
|state| { ... })`, counts as a function of its own named `lib:id` after its
catalog id, `lib:table.insert`), skips
test code, and resolves a call by its name and receiver: `self.f(` inside
`impl T` and `Self::f(` resolve to `T::f`, `state.f(` to `State::f`,
`T::f(` to `T::f`, a bare or module-path `f(` to a free function, and any
other receiver to every method named `f`. That is the direct-call convention
reference/native-calls.md asks re-entering functions to follow.
"""

import bisect
import fnmatch
import heapq
import pathlib
import re
import sys

if sys.version_info < (3, 11):
    sys.exit("native_calls.py requires Python 3.11 or newer")

import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "src"
INVENTORY = ROOT / "reference" / "native-calls.toml"
TEST = ROOT / "tests" / "native_stack.rs"
BROKKR = ROOT / "brokkr.toml"
TEXTLINT_RULE = "native-call-marker"
METHOD_VALUE_RULE = "native-call-method-value"

# The execution boundaries: every call made from Rust goes through the first,
# and every Rust callback invocation through the second.
BOUNDARIES = [("State", "call_unguarded"), ("State", "invoke_rust_fn")]

LEGACY_MARKER = re.compile(r"//\s*native-call\s*:")
EDGE_ID = re.compile(r"^([\w:.]+)->(\w+)(?::([\w-]+))?$")


# ---------------------------------------------------------------- lexing

RAW_STRING = re.compile(r'(?:b|c)?r(#*)"')
ESCAPED_CHAR = re.compile(r"\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)'")


def sanitize(text, keep_strings=False):
    """Blank literals and comments, keeping offsets and newlines.
    With keep_strings, retain string literals but still blank comments/chars.
    Returns the code and the line comments as (line, text)."""
    out = []
    comments = []
    i = 0
    n = len(text)
    line = 1

    def blank(s):
        return "".join("\n" if c == "\n" else " " for c in s)

    def ident_before(k):
        return k > 0 and (text[k - 1].isalnum() or text[k - 1] == "_")

    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            out.append(c)
            i += 1
            continue
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            comments.append((line, text[i:j]))
            out.append(blank(text[i:j]))
            i = j
            continue
        keep = False
        if text.startswith("/*", i):
            depth = 0
            j = i
            while j < n:
                if text.startswith("/*", j):
                    depth += 1
                    j += 2
                elif text.startswith("*/", j):
                    depth -= 1
                    j += 2
                    if depth == 0:
                        break
                else:
                    j += 1
            if depth:
                raise ValueError(f"unterminated block comment at offset {i}")
        elif (raw := RAW_STRING.match(text, i)) and not ident_before(i):
            hashes = raw.group(1)
            end = text.find('"' + hashes, raw.end())
            if end < 0:
                raise ValueError(f"unterminated raw string at offset {i}")
            j = end + 1 + len(hashes)
            keep = keep_strings
        elif c == '"' or (c in "bc" and text.startswith('"', i + 1) and not ident_before(i)):
            j = i + (1 if c == '"' else 2)
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            if j >= n:
                raise ValueError(f"unterminated string at offset {i}")
            j += 1
            keep = keep_strings
        elif c == "'" or (c == "b" and text.startswith("'", i + 1) and not ident_before(i)):
            k = i + (1 if c == "'" else 2)
            if k < n and text[k] == "\\":
                escape = ESCAPED_CHAR.match(text, k)
                if not escape:
                    raise ValueError(f"invalid or unterminated character literal at offset {i}")
                j = escape.end()
            elif k + 1 < n and text[k + 1] == "'":
                j = k + 2
            elif c == "b":
                raise ValueError(f"unterminated byte literal at offset {i}")
            else:
                # A lifetime or a label.
                out.append(c)
                i += 1
                continue
        else:
            out.append(c)
            i += 1
            continue
        seg = text[i:j]
        line += seg.count("\n")
        out.append(seg if keep else blank(seg))
        i = j
    return "".join(out), comments


def match_brace(code, open_at):
    depth = 0
    for j in range(open_at, len(code)):
        if code[j] == "{":
            depth += 1
        elif code[j] == "}":
            depth -= 1
            if depth == 0:
                return j
    raise ValueError("unbalanced braces")


# Items compiled only for tests: `#[cfg(test)]` and `#[cfg(all(test, ...))]`.
CFG_TEST = re.compile(r"#\[cfg\((?:test|all\(test\b[^\]]*)\)\]")
IMPL = re.compile(r"\bimpl\b")
FN = re.compile(r"\bfn\s+([A-Za-z_]\w*)")
# A library callback written as a closure in a registration list.
CLOSURE_CALLBACK = re.compile(r'\(\s*"([\w.]+)"\s*,\s*\|state\|\s*\{')
CALL = re.compile(r"(\.|::|\b)([A-Za-z_]\w*)\s*(?:::\s*<[^()]*?>\s*)?\(")
NOT_CALLS = {
    "if", "while", "match", "for", "return", "fn", "loop", "in", "as", "move",
    "let", "else", "break", "continue", "where", "Some", "Ok", "Err", "None",
}


class Fn:
    def __init__(self, src, name, owner, start, body_open, body_close, sig):
        self.src = src
        self.name = name
        self.owner = owner
        self.start = start
        self.body_open = body_open
        self.body_close = body_close
        self.sig = sig
        self.line = src.line_of(start)

    @property
    def key(self):
        return (self.owner, self.name)

    @property
    def qual(self):
        return f"{self.owner}::{self.name}" if self.owner else self.name


class Source:
    def __init__(self, path):
        self.path = path
        self.rel = path.relative_to(ROOT).as_posix()
        self.text = path.read_text()
        self.lines = self.text.split("\n")
        self.code, comments = sanitize(self.text)
        self.comments = dict(comments)
        self.code_lines = self.code.split("\n")
        self.newlines = [i for i, c in enumerate(self.code) if c == "\n"]
        self.tests = self.test_spans()
        self.test_starts = [a for a, _ in self.tests]
        self.test_ends = []
        end = -1
        for _, close in self.tests:
            end = max(end, close)
            self.test_ends.append(end)
        self.impls = self.impl_spans()
        self.fns = [f for f in self.functions() + self.closure_callbacks()
                    if not self.in_test(f.start)]
        self.fn_points = sorted({point for f in self.fns
                                 for point in (f.body_open + 1, f.body_close)})
        starts = {}
        for order, fn in enumerate(self.fns):
            starts.setdefault(fn.body_open + 1, []).append((order, fn))
        active = []
        self.fn_at_point = []
        for point in self.fn_points:
            for order, fn in starts.get(point, []):
                heapq.heappush(active, (-fn.body_open, order, fn))
            while active and active[0][2].body_close <= point:
                heapq.heappop(active)
            self.fn_at_point.append(active[0][2] if active else None)

    def line_of(self, offset):
        lo, hi = 0, len(self.newlines)
        while lo < hi:
            mid = (lo + hi) // 2
            if self.newlines[mid] < offset:
                lo = mid + 1
            else:
                hi = mid
        return lo + 1

    def test_spans(self):
        spans = []
        for m in CFG_TEST.finditer(self.code):
            j = m.end()
            while j < len(self.code) and self.code[j] not in "{;":
                j += 1
            if j < len(self.code) and self.code[j] == "{":
                j = match_brace(self.code, j)
            spans.append((m.start(), j + 1))
        return spans

    def in_test(self, offset):
        index = bisect.bisect_right(self.test_starts, offset) - 1
        return index >= 0 and offset < self.test_ends[index]

    def impl_spans(self):
        spans = []
        for m in IMPL.finditer(self.code):
            j = m.end()
            while j < len(self.code) and self.code[j] not in "{;":
                j += 1
            if j >= len(self.code) or self.code[j] != "{":
                continue
            header = re.sub(r"\bwhere\b.*", "", self.code[m.end():j], flags=re.S)
            if " for " in header:
                target = header.split(" for ")[-1]
            else:
                target = re.sub(r"^\s*<[^{]*?>\s*(?=[A-Za-z_])", "", header)
            names = re.findall(r"[A-Za-z_]\w*", re.sub(r"<.*", "", target.strip(), flags=re.S))
            spans.append((j, match_brace(self.code, j), names[-1] if names else "?"))
        return spans

    def owner_at(self, offset):
        owner = None
        for open_at, close_at, name in self.impls:
            if open_at < offset < close_at:
                owner = name
        return owner

    def functions(self):
        fns = []
        code = self.code
        for m in FN.finditer(code):
            j = m.end()
            depth = 0
            while j < len(code):
                c = code[j]
                if c in "([":
                    depth += 1
                elif c in ")]":
                    depth -= 1
                elif depth == 0 and c in "{;":
                    break
                j += 1
            if j >= len(code) or code[j] == ";":
                continue
            close = match_brace(code, j)
            fns.append(Fn(self, m.group(1), self.owner_at(m.start()), m.start(), j, close,
                          code[m.start():j]))
        return fns

    def closure_callbacks(self):
        # The registration list spells each entry's full catalog id.
        out = []
        for m in CLOSURE_CALLBACK.finditer(self.text):
            open_at = m.end() - 1
            if self.code[open_at] != "{":
                continue
            close = match_brace(self.code, open_at)
            out.append(Fn(self, f"lib:{m.group(1)}", None, m.start(), open_at, close, ""))
        return out

    def enclosing(self, offset):
        index = bisect.bisect_right(self.fn_points, offset) - 1
        return self.fn_at_point[index] if index >= 0 else None

    def calls(self):
        """Every call-shaped token outside test code, as
        (name, offset, enclosing fn, owner); `owner` is a type name, None
        for a free function, or `?` for an untyped receiver."""
        for m in CALL.finditer(self.code):
            name = m.group(2)
            if name in NOT_CALLS or self.in_test(m.start()):
                continue
            if re.search(r"\bfn\s*$", self.code[max(0, m.start(2) - 8):m.start(2)]):
                continue
            enc = self.enclosing(m.start(2))
            yield name, m.start(2), enc, self.call_owner(m, enc)

    def receiver_text(self, start):
        """The run of whitespace, word and dot characters ending at `start`.

        Every receiver pattern below matches only such characters and is
        anchored at `start`, so searching this run finds what searching the
        whole prefix would. Slicing the whole prefix made each call linear in
        the file's length and the scan quadratic, about 20 s of every check.
        """
        j = start
        code = self.code
        while j > 0 and (code[j - 1].isalnum() or code[j - 1] in "_.") or (
                j > 0 and code[j - 1].isspace()):
            j -= 1
        return code[j:start]

    def call_owner(self, m, enc):
        sep = m.group(1)
        start = m.start(1)
        self_owner = enc.owner if enc else None
        if sep == "::":
            seg = re.search(r"([A-Za-z_]\w*)\s*$", self.receiver_text(start))
            seg = seg.group(1) if seg else "?"
            if seg == "Self":
                return self_owner or "?"
            return seg if seg[:1].isupper() else None
        if sep == ".":
            chain = re.search(r"([A-Za-z_][\w.]*)$", self.receiver_text(start).rstrip())
            receiver = chain.group(1) if chain else ""
            if receiver == "self":
                return self_owner or "?"
            if receiver == "state":
                return "State"
            return "?"
        return None


def source_files():
    # src/bin/ holds separate host binaries (the bench harness), built only
    # under their own features; they call the public State API from outside
    # the VM, like src/main.rs, but are not the CLI's binary root.
    return [
        Source(path)
        for path in sorted(SRC.rglob("*.rs"))
        if not path.relative_to(SRC).parts[0] == "bin"
    ]


def production_sources(sources=None):
    sources = source_files() if sources is None else sources
    test_files = set()
    test_dirs = set()
    for source in sources:
        # Out-of-line test modules inherit their cfg throughout their subtree.
        # A suggestive filename alone never exempts production code.
        base = source.path.parent
        if source.path.stem not in ("lib", "main", "mod"):
            base = base / source.path.stem
        inline_modules = []
        for module in re.finditer(r"\bmod\s+(\w+)\s*\{", source.code):
            opening = module.end() - 1
            inline_modules.append((opening, match_brace(source.code, opening), module.group(1)))
        for m in re.finditer(r"\bmod\s+(\w+)\s*;", source.code):
            if source.in_test(m.start()):
                module_base = base
                for opening, closing, name in inline_modules:
                    if opening < m.start() < closing:
                        module_base = module_base / name
                test_files.add(module_base / (m.group(1) + ".rs"))
                test_dirs.add(module_base / m.group(1))
    return [source for source in sources
            if source.path not in test_files
            and not any(directory in source.path.parents for directory in test_dirs)]


def item_attributes(fn):
    """The contiguous outer attributes before a function's modifiers."""
    prefix = fn.src.code[:fn.start]
    prefix = re.sub(r"(?:pub(?:\([^()]*\))?\s+)?"
                    r"(?:(?:async|unsafe|const)\s+)*$", "", prefix).rstrip()
    attributes = []
    while prefix.endswith("]"):
        depth = 1
        j = len(prefix) - 2
        while j >= 0 and depth:
            if prefix[j] == "]":
                depth += 1
            elif prefix[j] == "[":
                depth -= 1
            j -= 1
        if j < 0 or prefix[j] != "#":
            break
        attributes.append(prefix[j:])
        prefix = prefix[:j].rstrip()
    return "\n".join(attributes)


def has_hotpath_measure(fn):
    """Recognize direct attributes and measures nested inside cfg_attr."""
    return re.search(r"\bhotpath\s*::\s*measure\b", item_attributes(fn)) is not None


# ------------------------------------------------------------ call graph


class Site:
    """One lexical call to an inventoried function."""

    def __init__(self, src, offset, caller, callee):
        self.src = src
        self.offset = offset
        self.caller = caller
        self.callee = callee
        self.line = src.line_of(offset)
        self.ids = []

    @property
    def where(self):
        return f"{self.src.rel}:{self.line}"


def resolves(fn_key, name, owner):
    fn_owner, fn_name = fn_key
    if name != fn_name:
        return False
    if owner == "?":
        return fn_owner is not None
    return owner == fn_owner


def closure(sources):
    """The caller closure of the boundaries, and every call site into it."""
    calls = [(s, name, off, enc, owner)
             for s in sources for name, off, enc, owner in s.calls()]
    by_name = {}
    for call in calls:
        by_name.setdefault(call[1], []).append(call)
    reached = {key: None for key in BOUNDARIES}
    queue = list(BOUNDARIES)
    sites = []
    toplevel = []
    while queue:
        key = queue.pop()
        for s, name, off, enc, owner in by_name.get(key[1], []):
            if not resolves(key, name, owner):
                continue
            if enc is None:
                toplevel.append((s, off, key))
                continue
            sites.append(Site(s, off, enc, key))
            if enc.key not in reached:
                reached[enc.key] = enc
                queue.append(enc.key)
    sites.sort(key=lambda site: (site.src.rel, site.offset))
    return reached, sites, toplevel


def definitions(sources):
    defs = {}
    for s in sources:
        for f in s.fns:
            defs.setdefault(f.key, []).append(f)
    return defs


# ------------------------------------------------------------- checking


def reject_legacy_markers(sources, problems):
    """Reject the retired comment spelling, including in test-only source."""
    for source in sources:
        for line, comment in source.comments.items():
            if LEGACY_MARKER.match(comment):
                problems.append(
                    f"{source.rel}:{line}: legacy native-call comment is unsupported; "
                    "use a native_call! wrapper")


def attach_markers(sources, sites, problems):
    """Attach ids from wrappers. Every production call needs an observable one."""
    # A wrapper owns precisely one call expression.
    # Read literals from the original text, but find wrappers in sanitized code
    # so strings, comments and inactive test items cannot invent markers.
    for source in sources:
        for marker in re.finditer(r"\bnative_call!\s*\(", source.code):
            if source.in_test(marker.start()):
                continue
            opening = marker.end() - 1
            depth = 1
            closing = opening + 1
            while closing < len(source.code) and depth:
                if source.code[closing] == "(":
                    depth += 1
                elif source.code[closing] == ")":
                    depth -= 1
                closing += 1
            literal = re.match(r'\s*"([^"\\]*)"\s*,', source.text[opening + 1:closing])
            where = f"{source.rel}:{source.line_of(marker.start())}"
            if not literal or not EDGE_ID.fullmatch(literal.group(1)):
                problems.append(f"{where}: malformed native-call wrapper")
                continue
            edge_id = literal.group(1)
            targets = [site for site in sites if site.src is source
                       and opening < site.offset < closing]
            if len(targets) != 1:
                problems.append(f"{where}: native-call wrapper must contain exactly one inventoried call")
                continue
            site = targets[0]
            caller, callee, _ = EDGE_ID.fullmatch(edge_id).groups()
            if site.caller.name != caller or site.callee[1] != callee:
                problems.append(f"{where}: marker {edge_id} does not match its call")
            else:
                site.ids.append(edge_id)


def scan_test_lists(problems, native_counts=None):
    """Names declared in tests/native_stack.rs: `const NAME: &[...] = &[`
    lists whose entries carry `name: "..."`."""
    text = TEST.read_text()
    code, _ = sanitize(text)
    names_code, _ = sanitize(text, keep_strings=True)
    lists = {}
    for const in ("SCENARIOS", "CHAINS", "LEAVES"):
        m = re.search(rf"const {const}: &\[\w+\] = &\[", code)
        if not m:
            problems.append(f"tests/native_stack.rs: no `const {const}` list")
            lists[const] = []
            continue
        depth = 0
        end = m.end() - 1
        for j in range(m.end() - 1, len(code)):
            if code[j] == "[":
                depth += 1
            elif code[j] == "]":
                depth -= 1
                if depth == 0:
                    end = j
                    break
        # Only fields of direct entries count; comments, Lua strings and
        # nested structs must not manufacture scenario coverage.
        names = []
        depth = 0
        entry_name = None
        entry_native = None
        for field in re.finditer(r'[{}\[\]()]|\b(?:name|native)\s*:', code[m.end():end]):
            token = field.group()
            if token in ("{", "[", "("):
                if depth == 0:
                    entry_name = entry_native = None
                depth += 1
            elif token in ("}", "]", ")"):
                depth -= 1
                if depth == 0 and const == "SCENARIOS" and entry_name is not None:
                    if native_counts is not None:
                        native_counts[entry_name] = entry_native
            elif depth == 1:
                offset = m.end() + field.end()
                if token.startswith("native"):
                    value = re.match(r"\s*([0-9]+)\s*,", code[offset:])
                    entry_native = int(value.group(1)) if value else None
                    continue
                name = re.match(r'\s*"([\w-]+)"', names_code[offset:])
                if name:
                    names.append(name.group(1))
                    entry_name = name.group(1)
        if len(names) != len(set(names)):
            problems.append(f"tests/native_stack.rs: duplicate names in {const}")
        lists[const] = names
    return lists


def check_textlint(names, problems, config):
    value_rules = [r for r in config.get("textlint", [])
                   if r.get("name") == METHOD_VALUE_RULE]
    expected_value = method_value_pattern(names)
    if len(value_rules) != 1 or value_rules[0].get("pattern") != expected_value:
        problems.append(
            f"brokkr.toml: {METHOD_VALUE_RULE} must track the inventory; "
            f"expected pattern = '{expected_value}'")
    rules = [r for r in config.get("textlint", []) if r.get("name") == TEXTLINT_RULE]
    if len(rules) != 1:
        problems.append(f"brokkr.toml: expected one [[textlint]] rule named {TEXTLINT_RULE}")
        return
    rule = rules[0]
    # The tripwire must cover the same sources as the call rule, or a
    # narrowed scope would silently exempt files the inventory scans.
    for value_rule in value_rules[:1]:
        for key in ("paths", "exclude", "region", "test_code"):
            if value_rule.get(key) != rule.get(key):
                problems.append(
                    f"brokkr.toml: {METHOD_VALUE_RULE} {key} must match {TEXTLINT_RULE}'s")
    expected = textlint_pattern(names)
    if rule.get("pattern") != expected:
        problems.append(
            f"brokkr.toml: {TEXTLINT_RULE} pattern does not match the inventory; "
            f"expected pattern = '{expected}'")
    except_expected = [rf"\bfn\s+(?:{'|'.join(sorted(names))})\b"]
    if rule.get("except") != except_expected:
        problems.append(
            f"brokkr.toml: {TEXTLINT_RULE} except does not match the inventory; "
            f"expected except = ['{except_expected[0]}']")
    # rustfmt lays out a wrapper that does not fit on one line vertically:
    # `native_call!(`, then the edge id, then the call, so the call's name sits
    # two lines below the macro name. The script itself checks containment.
    if rule.get("allow_marker") != "native_call!" or rule.get("allow_marker_above") != 2:
        problems.append(
            f"brokkr.toml: {TEXTLINT_RULE} must use allow_marker = \"native_call!\" "
            "and allow_marker_above = 2, the window rustfmt's wrapper layout needs")


def textlint_pattern(names):
    return rf"\b(?:{'|'.join(sorted(names))})\s*(?:::\s*<[^>]*>\s*)?\("


def method_value_pattern(names):
    # Callback registration intentionally takes free functions as values.
    # Restrict this tripwire to the owners used by the direct-call convention.
    return (rf"\b(?:State|Self|Frame)\s*::\s*(?:{'|'.join(sorted(names))})"
            r"\s*(?:::\s*<[^>]*>\s*)?(?:[,;)\]}]|as\b)")


ROOT_KINDS = {"callback", "host-api", "binary"}


def is_pub_fn(f):
    """Declared `pub fn`, not `pub(crate) fn` or narrower."""
    line_start = f.src.code.rfind("\n", 0, f.start) + 1
    return re.search(r"\bpub\s+fn\s*$", f.src.code[line_start:f.start + 2]) is not None


def check_root(fn_entry, defs, sources, problems):
    key = (fn_entry.get("owner"), fn_entry["name"])
    kind = fn_entry["root"]
    label = fn_entry["name"] if not key[0] else f"{key[0]}::{key[1]}"
    if kind not in ROOT_KINDS:
        problems.append(f"inventory: {label}: unknown root kind {kind!r}")
        return
    if not fn_entry.get("evidence"):
        problems.append(f"inventory: {label}: a root needs evidence")
    found = defs.get(key, [])
    if kind == "callback":
        if key[1].startswith("lib:"):
            return
        rust_fn = [f for f in found if re.search(
            r"\(\s*state\s*:\s*&mut\s+State\s*\)\s*->\s*(?:crate::)?Result<u8>", f.sig)]
        if not rust_fn:
            problems.append(f"inventory: {label}: a callback root must have the RustFunc signature")
        # A use as a value, not a call and not the definition: how a
        # callback reaches `invoke_rust_fn`.
        value_use = re.compile(rf"(?<![\w.]){re.escape(key[1])}\b(?!\s*[(:!])")
        referenced = any(
            not re.search(r"\bfn\s+$", s.code[max(0, m.start() - 8):m.start()])
            and not s.in_test(m.start())
            for s in sources for m in value_use.finditer(s.code))
        if not referenced:
            problems.append(f"inventory: {label}: a callback root must be referenced as a value")
    elif kind == "host-api":
        if key[0] != "State" or not any(is_pub_fn(f) for f in found):
            problems.append(f"inventory: {label}: a host-api root must be a `pub fn` on State")
    elif kind == "binary":
        if not any(f.name == "main" and f.src.rel == "src/main.rs" for f in found):
            problems.append(f"inventory: {label}: a binary root must be src/main.rs's main")


def check_public_roots(listed, defs, problems):
    """A public State method in the closure is a host-api root by
    derivation, not by choice: scripts/poison_contract.py holds every one to
    the guarded entry shape, and check_root holds every host-api root to
    being one."""
    for key, entry in listed.items():
        if key[0] == "State" and entry.get("root") != "host-api" and any(
                is_pub_fn(f) for f in defs.get(key, [])):
            problems.append(f"inventory: State::{key[1]} is a public method that reaches "
                            "Lua, so its root kind is host-api")


def check():
    problems = []
    config = tomllib.loads(BROKKR.read_text())
    excludes = textlint_excludes(config)
    all_sources = source_files()
    sources = production_sources(all_sources)
    defs = definitions(sources)
    reached, sites, toplevel = closure(sources)
    inv = tomllib.loads(INVENTORY.read_text())

    # Timing guards stay live across the entire nested Lua invocation and
    # add native-stack frames while attributing arbitrary script work here.
    unmeasured = set(reached) | {
        (entry.get("owner"), entry["name"]) for entry in inv.get("function", [])
    } | set(BOUNDARIES) | {
        ("State", "run_invocation"), ("Frame", "run")}
    for key in sorted(unmeasured, key=lambda key: (key[0] or "", key[1])):
        for fn in defs.get(key, []):
            if has_hotpath_measure(fn):
                problems.append(f"{fn.src.rel}:{fn.line}: {fn.qual} stays live across "
                                "native re-entry and must not use hotpath::measure")

    for s, off, key in toplevel:
        problems.append(f"{s.rel}:{s.line_of(off)}: call to {key[1]} outside any function")

    # Functions: the inventory equals the computed closure.
    fns = inv.get("function", [])
    listed = {}
    for entry in fns:
        key = (entry.get("owner"), entry["name"])
        if key in listed:
            problems.append(f"inventory: function {entry['name']} listed twice")
        listed[key] = entry
    for key in reached:
        if key not in listed:
            f = reached[key]
            where = f" ({f.src.rel}:{f.line})" if f else ""
            label = f"{key[0]}::{key[1]}" if key[0] else key[1]
            problems.append(f"inventory: re-entering function {label}{where} is not listed")
    for key in listed:
        if key not in reached:
            label = f"{key[0]}::{key[1]}" if key[0] else key[1]
            problems.append(f"inventory: {label} is listed but does not reach a call into Lua")
    if len({key[1] for key in listed}) != len(listed):
        problems.append("inventory: two inventoried functions share a name; "
                        "edge ids and markers need names to be unique")
    # The names a call can spell: closure callbacks have none.
    names = {key[1] for key in listed if not key[1].startswith("lib:")}
    callers_of = {}
    for site in sites:
        callers_of.setdefault(site.callee, []).append(site)
    check_public_roots(listed, defs, problems)
    for key, entry in listed.items():
        if "root" in entry:
            check_root(entry, defs, sources, problems)
        elif key in reached and key not in callers_of and key not in BOUNDARIES:
            problems.append(
                f"inventory: {entry['name']} has no callers in src and is not a classified root")

    # Markers.
    reject_legacy_markers(all_sources, problems)
    attach_markers(sources, sites, problems)
    seen = {}
    for site in sites:
        if not site.ids:
            problems.append(
                f"{site.where}: call {site.caller.name}->{site.callee[1]} has no "
                "native_call! edge id")
        if len(site.ids) > 1:
            problems.append(f"{site.where}: several markers for one call: {site.ids}")
        for edge_id in site.ids:
            if edge_id in seen:
                problems.append(
                    f"{site.where}: edge id {edge_id} also marks {seen[edge_id].where}")
            seen[edge_id] = site
    tagged = {}
    for edge_id, site in seen.items():
        tagged.setdefault((site.caller.name, site.callee[1]), []).append(edge_id)
    for pair, ids in tagged.items():
        untagged = [i for i in ids if EDGE_ID.match(i).group(3) is None]
        if len(ids) > 1 and untagged:
            problems.append(
                f"edges {pair[0]}->{pair[1]}: several call sites, so every id needs a "
                f":tag ({', '.join(sorted(ids))})")

    # Edges and scenarios. A scenario covers the edges on its path; chains
    # and leaves cover the edges an edge entry names them for.
    native_counts = {}
    lists = scan_test_lists(problems, native_counts)
    scenarios = set(lists["SCENARIOS"])
    chains = set(lists["CHAINS"])
    leaves = set(lists["LEAVES"])
    edges = {}
    for entry in inv.get("edge", []):
        edge_id = entry["id"]
        if edge_id in edges:
            problems.append(f"inventory: edge {edge_id} listed twice")
        edges[edge_id] = entry
        if edge_id not in seen:
            problems.append(f"inventory: edge {edge_id} has no marked call site")
        for name in entry.get("chains", []):
            if name not in chains:
                problems.append(f"inventory: edge {edge_id}: unknown chain {name}")
        for name in entry.get("leaves", []):
            if name not in leaves:
                problems.append(f"inventory: edge {edge_id}: unknown leaf {name}")
    for edge_id, site in seen.items():
        if edge_id not in edges:
            problems.append(f"{site.where}: marker {edge_id} names no inventory edge")

    declared = {}
    on_path = {}
    segments = inv.get("segment", {})
    used_segments = set()
    for entry in inv.get("scenario", []):
        name = entry["name"]
        if name in declared:
            problems.append(f"inventory: scenario {name} listed twice")
        declared[name] = entry
        path = []
        for item in entry.get("path", []):
            if item.startswith("@"):
                if item[1:] not in segments:
                    problems.append(f"inventory: scenario {name}: unknown segment {item}")
                    continue
                used_segments.add(item[1:])
                path.extend(segments[item[1:]])
            else:
                path.append(item)
        check_path(name, path, edges, listed, problems)
        if name in native_counts:
            check_native_count(name, path, native_counts[name], problems)
        for edge_id in path:
            on_path.setdefault(edge_id, []).append(name)
    for name in sorted(set(segments) - used_segments):
        problems.append(f"inventory: segment {name} is not used by any scenario")
    for name in sorted(scenarios - set(declared)):
        problems.append(f"tests/native_stack.rs: scenario {name} is not in the inventory")
    for name in sorted(set(declared) - scenarios):
        problems.append(f"inventory: scenario {name} is not in tests/native_stack.rs")

    for edge_id, entry in edges.items():
        covered = edge_id in on_path or entry.get("chains") or entry.get("leaves")
        excluded = entry.get("excluded")
        if covered and excluded:
            problems.append(
                f"inventory: edge {edge_id} is excluded but a scenario, chain or leaf "
                "covers it")
        elif not covered and not excluded:
            problems.append(
                f"inventory: edge {edge_id} is neither covered by a scenario, chain or "
                "leaf nor excluded with a reason")

    check_textlint(names, problems, config)
    for stray in textlint_strays(sources, sites, names):
        if not stray_excluded(stray, excludes):
            problems.append(
                f"{stray}: matches the textlint pattern but calls no inventoried "
                f"function; add its path to {TEXTLINT_RULE}'s exclude only if the "
                "file can never call into Lua")
    for site in sites:
        if stray_excluded(f"{site.where}:", excludes):
            problems.append(
                f"{site.where}: call into an inventoried function in a file the "
                f"{TEXTLINT_RULE} rule excludes")
    return problems


def textlint_excludes(config):
    for rule in config.get("textlint", []):
        if rule.get("name") == TEXTLINT_RULE:
            return rule.get("exclude", [])
    return []


def stray_excluded(location, excludes):
    path = location.split(":", 1)[0]
    return any(fnmatch.fnmatch(path, glob.replace("**", "*")) for glob in excludes)


def check_path(name, path, edges, listed, problems):
    if not path:
        problems.append(f"inventory: scenario {name} has an empty path")
        return
    parsed = []
    for edge_id in path:
        if edge_id not in edges:
            problems.append(f"inventory: scenario {name}: unknown edge {edge_id}")
            return
        parsed.append(EDGE_ID.match(edge_id).groups()[:2])
    if parsed[0][0] != "call_unguarded" or parsed[-1][1] != "call_unguarded":
        problems.append(
            f"inventory: scenario {name}: a cycle path starts at "
            "call_unguarded and ends with a call into it")
    roots = {key[1]: entry["root"] for key, entry in listed.items() if "root" in entry}
    for (_, callee), (caller, _) in zip(parsed, parsed[1:]):
        if callee == caller:
            continue
        # A Rust callback is entered through a function pointer.
        if callee == "invoke_rust_fn" and roots.get(caller) in ("callback", "host-api"):
            continue
        problems.append(
            f"inventory: scenario {name}: path breaks between ->{callee} and {caller}->")


def check_native_count(name, path, native, problems):
    count = sum(bool(EDGE_ID.fullmatch(edge)) and
                EDGE_ID.fullmatch(edge).group(2) == "call_unguarded" for edge in path)
    if native != count:
        problems.append(f"tests/native_stack.rs: scenario {name}: native count {native!r} "
                        f"does not match path's {count} calls into call_unguarded")


def textlint_strays(sources, sites, names):
    """Lines the textlint rule would flag that call no inventoried function:
    a same-named function of another type."""
    # Keep these conservative strays: the separate textlint gate cannot
    # resolve receivers, so ignoring them here would leave an unexplained
    # failure there. Narrowing policy needs receiver support in that gate.
    pattern = re.compile(textlint_pattern(names))
    definition = re.compile(rf"\bfn\s+(?:{'|'.join(sorted(names))})\b")
    site_lines = {(site.src.rel, site.line) for site in sites}
    strays = []
    for s in sources:
        for number, line in enumerate(s.code_lines, 1):
            if not pattern.search(line) or definition.search(line):
                continue
            offset = 0 if number == 1 else s.newlines[number - 2] + 1
            if s.in_test(offset) or (s.rel, number) in site_lines:
                continue
            strays.append(f"{s.rel}:{number}: {s.lines[number - 1].strip()}")
    return strays


def list_sites():
    all_sources = source_files()
    sources = production_sources(all_sources)
    reached, sites, _ = closure(sources)
    problems = []
    reject_legacy_markers(all_sources, problems)
    attach_markers(sources, sites, problems)
    for problem in problems:
        print(problem)
    for site in sites:
        mark = ", ".join(site.ids) if site.ids else "UNMARKED"
        print(f"{site.where}\t{site.caller.qual}->{site.callee[1]}\t{mark}")
    print(f"{len(reached)} functions, {len(sites)} call sites")
    for stray in textlint_strays(sources, sites, {key[1] for key in reached}):
        print("STRAY", stray)


def main() -> int:
    if sys.argv[1:] == ["sites"]:
        list_sites()
        return 0
    if sys.argv[1:]:
        sys.exit(f"usage: {sys.argv[0]} [sites]")
    problems = check()
    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
