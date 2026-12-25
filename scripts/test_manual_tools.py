"""Regression fixtures for manual comparison, disassembly and publication."""

import contextlib
import io
from pathlib import Path
from subprocess import CompletedProcess
import sys
import tomllib
import unittest
from unittest.mock import patch

import asm_diff
import diff_test
import frame_sizes
import perf_hot_lines
from test_example_list import scratch_dir
from write_if_changed import write_if_changed


class ManualTools(unittest.TestCase):
    def test_transcripts(self):
        with (diff_test.ROOT / "examples/tools/transcripts.toml").open("rb") as fixture:
            cases = tomllib.load(fixture)
        for source, expected in cases["valid"].items():
            self.assertEqual(diff_test.transcript(source.encode()), expected.encode())
        for source in cases["invalid"].values():
            with self.assertRaises(ValueError):
                diff_test.transcript(source.encode())
        for source in cases["unmarked"].values():
            self.assertIsNone(diff_test.transcript(source.encode()))

    def test_discovery(self):
        with scratch_dir() as temp:
            root = Path(temp)
            folder = root / "folder"
            folder.mkdir()
            (folder / "-\nx.lua").touch()
            (folder / "a.lua").touch()
            (folder / "loop").symlink_to(folder)
            alias = root / "alias"
            alias.symlink_to(folder)
            self.assertEqual(diff_test.discover(root, ["alias"]),
                             [alias / "-\nx.lua", alias / "a.lua"])
            with patch("os.scandir", side_effect=PermissionError), self.assertRaises(OSError):
                diff_test.discover(root, ["folder/a.lua", "alias"])

    def test_diff_error_cannot_hide_behind_a_match_or_divergence(self):
        with scratch_dir() as temp, patch("diff_test.run", return_value=0) as run:
            work = Path(temp)
            script = work / "-"
            for source, statuses in [(b"", (0, 2)), (b"-- DIFF: r\n-- EXPECT:\n", (0, 1, 2))]:
                script.write_bytes(source)
                with patch("subprocess.run") as diff, self.assertRaises(OSError):
                    diff.side_effect = [CompletedProcess([], s) for s in statuses]
                    diff_test.compare(script, "vm", [], work)
                self.assertEqual(run.call_args.args[1], ["lua5.4", "-E", script])

    def test_prologue(self):
        for body in ("repz retq", "loopne aaaa", "bnd jmp 1234", "notrack call *%rax"):
            self.assertRegex(frame_sizes.instruction(body)[1], frame_sizes.TRANSFER)
        for body in ("pushw $0x1", "push %ax", "data16 pushf"):
            self.assertEqual(frame_sizes.push_size(*frame_sizes.instruction(body)), 2)
        self.assertEqual(frame_sizes.push_size(*frame_sizes.instruction("push %rax")), 8)
        self.assertEqual(frame_sizes.blank_addresses("call beef <fade>"), "call ADDR <fade>")

    def test_displacements(self):
        self.assertEqual(asm_diff.normalize("mov (%rip),%rax # abcd <foo>"),
                         asm_diff.normalize("mov -0x45(%rip),%rax # face <bar>"))
        uses = asm_diff.slots(["mov -0x20(%rsp,%rsi,8),%rax", "lea (%rsp,%rax),%rdx"])
        self.assertEqual(set(uses), {-32, 0})

    def test_perf(self):
        self.assertIsNone(perf_hot_lines.percent("header: text"))
        self.assertEqual(perf_hot_lines.percent(" 0.00 : ret"), 0)
        with patch.object(sys, "argv", ["perf", "file", "0", "-1"]):
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(perf_hot_lines.main(), 2)

    def test_failed_publish(self):
        with scratch_dir() as temp:
            path = Path(temp) / "golden"
            path.write_bytes(b"original")
            with patch("os.fsync", side_effect=OSError), self.assertRaises(OSError):
                write_if_changed(path, b"replacement")
            self.assertEqual(path.read_bytes(), b"original")
            self.assertEqual(list(path.parent.iterdir()), [path])
            self.assertTrue(write_if_changed(path, b"replacement"))
            self.assertEqual(path.read_bytes(), b"replacement")


if __name__ == "__main__":
    if not unittest.main(exit=False).result.wasSuccessful():
        sys.exit(1)
    print("ok")
