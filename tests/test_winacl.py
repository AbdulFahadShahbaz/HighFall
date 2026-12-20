"""Windows owner and access-list checks (freefall.winacl): the rules on plain
data everywhere, and the real Windows lookups on Windows."""

import os
from pathlib import Path

import pytest

from codex_exe import WINDOWS, grant_everyone_write, private_dir
from freefall import winacl
from freefall.winacl import Ace, Security

ME = "S-1-5-21-1-2-3-1001"
OTHER = "S-1-5-21-1-2-3-1002"
EVERYONE, AUTH_USERS, USERS = "S-1-1-0", "S-1-5-11", "S-1-5-32-545"
FULL, MODIFY, READ_EXEC = 0x1F01FF, 0x1301BF, 0x1200A9
windows_only = pytest.mark.skipif(not WINDOWS, reason="reads real Windows access lists")


def sec(*aces, owner=ME):
    return Security(owner, True, [Ace(*a) for a in aces])


def test_owned_by_me_or_the_system_and_writable_only_by_us_is_trusted():
    base = [
        (0, 0, FULL, winacl.SYSTEM),
        (0, 0, FULL, winacl.ADMINISTRATORS),
        (0, 0, FULL, ME),
        (0, 0, READ_EXEC, USERS),
    ]
    assert winacl.judge(sec(*base), ME) is None
    for owner in (winacl.SYSTEM, winacl.ADMINISTRATORS, winacl.TRUSTED_INSTALLER):
        assert winacl.judge(sec(*base, owner=owner), ME) is None


def test_another_owner_is_refused():
    assert winacl.judge(sec(owner=OTHER), ME) == f"it is owned by {OTHER}"


@pytest.mark.parametrize(
    "sid,mask,who",
    [
        (EVERYONE, MODIFY, "Everyone"),
        (AUTH_USERS, MODIFY, "Authenticated Users"),
        (USERS, 0x0002, "Users"),  # write data / add a file
        ("S-1-5-4", 0x0004, "Interactive"),  # append / add a folder
        ("S-1-5-32-546", 0x0040, "Guests"),  # delete a child
        ("S-1-5-7", 0x10000, "Anonymous"),  # delete
        (EVERYONE, 0x40000, "Everyone"),  # change permissions
        (EVERYONE, 0x80000, "Everyone"),  # take ownership
        (EVERYONE, 0x10000000, "Everyone"),  # generic all
        (EVERYONE, 0x40000000, "Everyone"),  # generic write
        (OTHER, FULL, OTHER),  # any other account, not only broad groups
    ],
)
def test_write_rights_for_anyone_else_are_refused(sid, mask, who):
    assert winacl.judge(sec((0, 0, FULL, ME), (0, 0, mask, sid)), ME) == f"{who} can change it"


def test_read_only_entries_inherit_only_entries_and_denials_do_not_matter():
    assert winacl.judge(sec((0, 0, READ_EXEC, EVERYONE)), ME) is None
    assert winacl.judge(sec((0, 0x08 | 0x03, 0x10000000, AUTH_USERS)), ME) is None  # applies to new children only
    assert winacl.judge(sec((1, 0, FULL, EVERYONE)), ME) is None
    assert winacl.judge(sec((0, 0x08, FULL, winacl.CREATOR_OWNER), (0, 0, FULL, winacl.OWNER_RIGHTS)), ME) is None


def test_no_access_list_or_an_unreadable_write_entry_fails_closed():
    assert "anyone can change it" in winacl.judge(Security(ME, False), ME)
    assert "cannot read" in winacl.judge(sec((0x5, 0, MODIFY, None)), ME)  # an object entry
    assert winacl.judge(sec((0x5, 0, READ_EXEC, None)), ME) is None


@windows_only
def test_real_folders(tmp_path):
    assert winacl.current_user().startswith("S-1-5-")
    system32 = Path(os.environ["SYSTEMROOT"]) / "System32"
    assert winacl.untrusted(str(system32)) is None  # owned by TrustedInstaller
    assert winacl.untrusted(str(system32 / "cmd.exe")) is None
    mine = private_dir(tmp_path / "mine")
    (mine / "codex.exe").write_bytes(b"MZ")
    assert winacl.untrusted(str(mine)) is None
    assert winacl.untrusted(str(mine / "codex.exe")) is None
    grant_everyone_write(mine)
    assert winacl.untrusted(str(mine)) == "Everyone can change it"
    assert "could not read" in winacl.untrusted(str(tmp_path / "missing"))
