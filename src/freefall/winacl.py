"""Who can change a file on Windows: owner and access list (DACL) checks.

The Windows counterpart of the POSIX owner and mode-bit test the ChatGPT plan
provider runs before it starts a CLI (providers/chatgpt.py `_safe_owner`): a
file or folder is trusted when it is owned by this user, SYSTEM,
Administrators or TrustedInstaller, and its access list lets nobody else
write, append, delete, change its permissions or take it over.

Split in two so the rules can be tested anywhere: `read()` asks Windows for
the owner and the access list (ctypes, advapi32; Windows only), and
`judge()` decides from that data alone. Fails closed: no access list (anyone
may do anything), an entry it cannot read, or a lookup error all mean "not
trusted".
"""

from __future__ import annotations

import ctypes
import sys
from dataclasses import dataclass, field

SYSTEM = "S-1-5-18"
ADMINISTRATORS = "S-1-5-32-544"
TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
CREATOR_OWNER = "S-1-3-0"
OWNER_RIGHTS = "S-1-3-4"
# Owners that can already act as the machine's administrator (or are this user).
TRUSTED_OWNERS = frozenset({SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER})
# May hold write rights too: they stand for the (already trusted) owner.
TRUSTED_WRITERS = TRUSTED_OWNERS | {CREATOR_OWNER, OWNER_RIGHTS}

NAMES = {
    "S-1-1-0": "Everyone",
    "S-1-5-11": "Authenticated Users",
    "S-1-5-32-545": "Users",
    "S-1-5-4": "Interactive",
    "S-1-5-32-546": "Guests",
    "S-1-5-7": "Anonymous",
    "S-1-5-2": "Network",
    "S-1-5-32-547": "Power Users",
    SYSTEM: "SYSTEM",
    ADMINISTRATORS: "Administrators",
    TRUSTED_INSTALLER: "TrustedInstaller",
}

# Rights that let someone replace or change what runs: write or append data
# (add a file or folder, for a folder), delete a child, delete, change the
# permissions or the owner, and the generic and maximum rights that include them.
FILE_WRITE_DATA = 0x0002  # FILE_ADD_FILE on a folder
FILE_APPEND_DATA = 0x0004  # FILE_ADD_SUBDIRECTORY on a folder
FILE_DELETE_CHILD = 0x0040
DELETE = 0x0001_0000
WRITE_DAC = 0x0004_0000
WRITE_OWNER = 0x0008_0000
MAXIMUM_ALLOWED = 0x0200_0000
GENERIC_ALL = 0x1000_0000
GENERIC_WRITE = 0x4000_0000
WRITE_RIGHTS = (
    FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | MAXIMUM_ALLOWED
    | GENERIC_ALL
    | GENERIC_WRITE
)

ACCESS_ALLOWED = 0x0
ACCESS_DENIED = 0x1
ACCESS_ALLOWED_OBJECT = 0x5
ACCESS_DENIED_OBJECT = 0x6
ACCESS_ALLOWED_CALLBACK = 0x9
ACCESS_DENIED_CALLBACK = 0xA
ACCESS_ALLOWED_CALLBACK_OBJECT = 0xB
ACCESS_DENIED_CALLBACK_OBJECT = 0xC
DENY_TYPES = {ACCESS_DENIED, ACCESS_DENIED_OBJECT, ACCESS_DENIED_CALLBACK, ACCESS_DENIED_CALLBACK_OBJECT}
# Types whose SID sits right after the mask (header 4 bytes + mask 4 bytes).
SIMPLE_ALLOW = {ACCESS_ALLOWED, ACCESS_ALLOWED_CALLBACK}
SID_AFTER_MASK = SIMPLE_ALLOW | {ACCESS_DENIED, ACCESS_DENIED_CALLBACK}
INHERIT_ONLY_ACE = 0x08


@dataclass
class Ace:
    type: int
    flags: int
    mask: int
    sid: str | None  # None: an entry whose SID this module does not read


@dataclass
class Security:
    owner: str
    dacl_present: bool
    aces: list[Ace] = field(default_factory=list)


def name(sid: str | None) -> str:
    if sid is None:
        return "an account Freefall cannot read"
    return NAMES.get(sid, sid)


def judge(sec: Security, user: str) -> str | None:
    """Why `sec` is not trusted for the account `user` (a SID string), or None
    when only `user`, SYSTEM, Administrators or TrustedInstaller can change it."""
    if sec.owner != user and sec.owner not in TRUSTED_OWNERS:
        return f"it is owned by {name(sec.owner)}"
    if not sec.dacl_present:
        return "it has no access list, so anyone can change it"
    for ace in sec.aces:
        if ace.flags & INHERIT_ONLY_ACE or ace.type in DENY_TYPES:
            continue  # applies only to new children / only takes rights away
        if not ace.mask & WRITE_RIGHTS:
            continue
        if ace.type not in SIMPLE_ALLOW or ace.sid is None:
            return "an entry in its access list that Freefall cannot read grants write access"
        if ace.sid != user and ace.sid not in TRUSTED_WRITERS:
            return f"{name(ace.sid)} can change it"
    return None


# --------------------------------------------------------------------- Windows
_api = None


def _load():
    """advapi32/kernel32 with argument types set (64-bit pointers), or None."""
    global _api
    if _api is not None or sys.platform != "win32":
        return _api
    try:
        from ctypes import wintypes as w

        adv = ctypes.WinDLL("advapi32", use_last_error=True)
        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        adv.GetNamedSecurityInfoW.argtypes = [
            w.LPCWSTR,
            ctypes.c_int,
            w.DWORD,
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
        ]
        adv.GetNamedSecurityInfoW.restype = w.DWORD
        adv.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(w.LPWSTR)]
        adv.ConvertSidToStringSidW.restype = w.BOOL
        adv.GetAce.argtypes = [ctypes.c_void_p, w.DWORD, ctypes.POINTER(ctypes.c_void_p)]
        adv.GetAce.restype = w.BOOL
        adv.OpenProcessToken.argtypes = [w.HANDLE, w.DWORD, ctypes.POINTER(w.HANDLE)]
        adv.OpenProcessToken.restype = w.BOOL
        adv.GetTokenInformation.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD)]
        adv.GetTokenInformation.restype = w.BOOL
        k32.LocalFree.argtypes = [ctypes.c_void_p]
        k32.LocalFree.restype = ctypes.c_void_p
        k32.GetCurrentProcess.argtypes = []
        k32.GetCurrentProcess.restype = w.HANDLE
        k32.CloseHandle.argtypes = [w.HANDLE]
        k32.CloseHandle.restype = w.BOOL
        _api = (adv, k32)
    except (OSError, AttributeError):
        _api = None
    return _api


def available() -> bool:
    """Whether this process can read Windows owners and access lists."""
    return _load() is not None


def _sid_string(sid: int | None) -> str | None:
    if not sid:
        return None
    adv, k32 = _load()
    out = ctypes.c_wchar_p()
    if not adv.ConvertSidToStringSidW(sid, ctypes.byref(out)):
        return None
    try:
        return out.value
    finally:
        k32.LocalFree(ctypes.cast(out, ctypes.c_void_p))


_USER: str | None = None


def current_user() -> str | None:
    """This process's user SID ("S-1-5-21-..."), or None."""
    global _USER
    if _USER is not None or not available():
        return _USER
    from ctypes import wintypes as w

    adv, k32 = _load()
    token = w.HANDLE()
    if not adv.OpenProcessToken(k32.GetCurrentProcess(), 0x0008, ctypes.byref(token)):  # TOKEN_QUERY
        return None
    try:
        size = w.DWORD(0)
        adv.GetTokenInformation(token, 1, None, 0, ctypes.byref(size))  # TokenUser
        if not size.value:
            return None
        buf = ctypes.create_string_buffer(size.value)
        if not adv.GetTokenInformation(token, 1, buf, size, ctypes.byref(size)):
            return None
        sid = ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[0]  # TOKEN_USER.User.Sid
        _USER = _sid_string(sid)
    finally:
        k32.CloseHandle(token)
    return _USER


class _AceHeader(ctypes.Structure):
    _fields_ = [("type", ctypes.c_ubyte), ("flags", ctypes.c_ubyte), ("size", ctypes.c_ushort)]


class _Acl(ctypes.Structure):
    _fields_ = [
        ("revision", ctypes.c_ubyte),
        ("sbz1", ctypes.c_ubyte),
        ("size", ctypes.c_ushort),
        ("count", ctypes.c_ushort),
        ("sbz2", ctypes.c_ushort),
    ]


def read(path: str) -> Security | str:
    """The owner and access list of `path` (followed through links), or a
    plain reason it could not be read."""
    if not available():
        return "Windows access lists cannot be read here"
    adv, k32 = _load()
    owner = ctypes.c_void_p()
    dacl = ctypes.c_void_p()
    sd = ctypes.c_void_p()
    # SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
    rc = adv.GetNamedSecurityInfoW(
        str(path), 1, 0x1 | 0x4, ctypes.byref(owner), None, ctypes.byref(dacl), None, ctypes.byref(sd)
    )
    if rc != 0:
        return f"Windows could not read its permissions (error {rc})"
    try:
        owner_sid = _sid_string(owner.value)
        if owner_sid is None:
            return "Windows did not say who owns it"
        if not dacl.value:
            return Security(owner_sid, False)
        acl = _Acl.from_address(dacl.value)
        aces: list[Ace] = []
        for i in range(acl.count):
            ptr = ctypes.c_void_p()
            if not adv.GetAce(dacl, i, ctypes.byref(ptr)) or not ptr.value:
                return "Windows could not read an entry in its access list"
            head = _AceHeader.from_address(ptr.value)
            mask = ctypes.c_uint32.from_address(ptr.value + 4).value
            sid = _sid_string(ptr.value + 8) if head.type in SID_AFTER_MASK else None
            aces.append(Ace(head.type, head.flags, mask, sid))
        return Security(owner_sid, True, aces)
    finally:
        k32.LocalFree(sd)


def untrusted(path: str) -> str | None:
    """Why `path` is not trusted (plain words), or None when only this user,
    SYSTEM, Administrators or TrustedInstaller can change it."""
    user = current_user()
    if user is None:
        return "Freefall could not tell which Windows account it runs as"
    sec = read(path)
    if isinstance(sec, str):
        return sec
    return judge(sec, user)
