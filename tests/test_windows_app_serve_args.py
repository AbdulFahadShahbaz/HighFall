"""The Windows tray app starts the brain with `freefall serve` and these flags
(clients/windows-app/src/host/brain_manager.rs serve_args): the parser must
take every one of them, --stt included (WINDOWS_APP_PLAN.md item 12)."""

import re
from pathlib import Path

from freefall import cli

ROOT = Path(__file__).resolve().parents[1]
MANAGER = ROOT / "clients/windows-app/src/host/brain_manager.rs"

# What the app passes after `-m freefall.cli` (the Rust test's expectation).
APP_ARGS = [
    "serve",
    "--host",
    "127.0.0.1",
    "--port",
    "8770",
    "--app-provider",
    "openai:gpt-6-luna",
    "--stt",
    "whisper-local",
    "--stt-language",
    "en",
    "--only-named-hosted",
]


def test_serve_takes_every_flag_the_app_passes():
    ns = cli.build_parser().parse_args(APP_ARGS)
    assert ns.func is cli.cmd_serve
    assert (ns.host, ns.port) == ("127.0.0.1", 8770)
    assert ns.app_provider == "openai:gpt-6-luna"
    assert ns.stt == "whisper-local" and ns.stt_language == "en"
    assert ns.only_named_hosted is True


def test_the_list_matches_the_apps_own_test():
    src = MANAGER.read_text(encoding="utf-8")
    flags = set(re.findall(r'"(--[a-z-]+)"', src))
    for flag in (a for a in APP_ARGS if a.startswith("--")):
        assert flag in flags, flag
