"""Publish generated files atomically under the same directory lock as
examples/tools/output.rs. The destination inode changes on replacement.
"""

import fcntl
import os
from pathlib import Path
import stat


def write_if_changed(path, content):
    """Write bytes to path, returning whether the destination changed."""
    destination = Path(path)
    directory = os.open(destination.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX)
        try:
            mode = destination.lstat().st_mode
        except FileNotFoundError:
            mode = None
        if mode is not None:
            if not stat.S_ISREG(mode):
                raise ValueError(f"expected a regular file: {destination}")
            if destination.read_bytes() == content:
                print(f"unchanged {destination}")
                return False

        # Exclusive creation also handles leftovers from a killed writer.
        index = 0
        while True:
            sibling = destination.with_name(f".{destination.name}.{index}")
            try:
                stream = sibling.open("xb")
                break
            except FileExistsError:
                index += 1
        try:
            with stream:
                if stream.write(content) != len(content):
                    raise OSError(f"short write to {sibling}")
                stream.flush()
                if mode is not None:
                    os.fchmod(stream.fileno(), stat.S_IMODE(mode))
                os.fsync(stream.fileno())
            sibling.replace(destination)
        finally:
            sibling.unlink(missing_ok=True)
        return True
    finally:
        os.close(directory)
