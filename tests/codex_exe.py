"""Test helpers: a fake `codex` program Freefall will trust, on any OS.

POSIX: a script with a shebang, mode 0755. Windows: Freefall runs only a real
.exe, so the script goes behind pip's console-script launcher (the same
t64.exe pip puts in front of every installed command), and the folder gets an
access list only this user, SYSTEM and Administrators can change (a test temp
folder may inherit write access for Authenticated Users).
"""

from __future__ import annotations

import io
import platform
import stat
import subprocess
import sys
import zipfile
from pathlib import Path

import pytest

WINDOWS = sys.platform == "win32"
EXE = "codex.exe" if WINDOWS else "codex"


def private_dir(path: Path) -> Path:
    """`path` (made if needed), changeable only by this user and administrators."""
    path.mkdir(parents=True, exist_ok=True)
    if WINDOWS:
        from freefall import winacl

        user = winacl.current_user()
        subprocess.run(
            [
                "icacls",
                str(path),
                "/inheritance:r",
                "/grant:r",
                f"*{user}:(OI)(CI)F",
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
            ],
            check=True,
            capture_output=True,
        )
    return path


def grant_everyone_write(path: Path) -> None:
    """Windows: let Everyone modify `path` (what a careless install does)."""
    subprocess.run(["icacls", str(path), "/grant", "*S-1-1-0:(M)"], check=True, capture_output=True)


def write_script_exe(exe: Path, body: str) -> Path:
    """A program at `exe` that runs the Python `body` with this interpreter."""
    exe.parent.mkdir(parents=True, exist_ok=True)
    if not WINDOWS:
        exe.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        exe.chmod(exe.stat().st_mode | stat.S_IXUSR)
        return exe
    try:
        from pip._vendor import distlib
    except ImportError:
        pytest.skip("pip's console-script launcher is needed to fake codex.exe on Windows")
    name = "t64-arm.exe" if platform.machine().upper() == "ARM64" else "t64.exe"
    launcher = (Path(distlib.__file__).parent / name).read_bytes()
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as z:
        z.writestr("__main__.py", body)
    exe.write_bytes(launcher + f'#!"{sys.executable}"\n'.encode() + archive.getvalue())
    return exe
