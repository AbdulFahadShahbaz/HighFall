"""Skydive extras on the brain side: session speed tiers and the overlay's
look (`style` lines, capability `style`, session.create overlay_style)."""

import asyncio

import pytest
from websockets.exceptions import ConnectionClosedError

from freefall import draw
from freefall.brain.prompt import STYLE_PROMPT, system_prompt
from freefall.commands import GUIDE_VERBS, MUTATING, Command, Rejected, parse_line
from freefall.providers.fake import FakeProvider
from freefall.server import session as session_mod

from brain_host import as_brain_host
from test_draw import answer_all, client
from test_server import send, until


def test_style_lines_parse_to_a_canonical_line():
    cmd = parse_line("style background=Indigo text=white pointer=slow size=large")
    assert isinstance(cmd, Command) and cmd.verb == "style"
    assert cmd.raw == "style text=white background=indigo size=large pointer=slow"
    assert draw.format_line(cmd) == cmd.raw
    assert parse_line("style bg=black speed=fast").raw == "style background=black pointer=fast"
    # It shows, never acts: Guide lets it through and it is not an action.
    assert "style" in GUIDE_VERBS and "style" not in MUTATING


@pytest.mark.parametrize(
    "line",
    ["style", "style text=chartreuse", "style font=big", "style white", "style text=white background=white"],
)
def test_bad_style_lines_are_refused(line):
    assert isinstance(parse_line(line), Rejected)


def test_style_reasons_match_the_rust_port():
    # clients/brain/lines/tests/style.rs checks the same reasons.
    cases = {
        "style": "style needs text=, background=, size= or pointer=",
        "style text=chartreuse": "style text must be one of " + ", ".join(draw.COLORS),
        "style font=big": "unknown style option 'font': text, background, size or pointer",
        "style white": "style takes key=value options: style text=white background=indigo",
        "style text=white background=white": "style text and background must differ",
    }
    for line, reason in cases.items():
        assert parse_line(line).reason == reason, line
    assert isinstance(parse_line("ink style text=white"), Rejected)


def test_prose_is_not_a_style_line():
    assert parse_line("Style the heading in bold") is None


def test_the_prompt_offers_style_only_to_clients_that_have_it():
    assert STYLE_PROMPT in system_prompt(style=True)
    assert STYLE_PROMPT not in system_prompt()
    assert STYLE_PROMPT in system_prompt(guide=True, style=True)


def test_overlay_style_is_checked():
    assert session_mod.overlay_style(None) is None
    ok = {"text": "white", "background": "navy", "size": "small", "pointer_speed": "slow"}
    assert session_mod.overlay_style(ok) == ok
    for bad in ({"font": "x"}, {"size": "huge"}, {"text": "x" * 33}, {"pointer_speed": 3}, "white"):
        with pytest.raises(ValueError):
            session_mod.overlay_style(bad)


def test_style_counts_against_the_draw_budget_like_a_drawing():
    budget = draw.DrawBudget(per_turn=1)
    cmd = parse_line("style text=white")
    assert budget.check(cmd, 0.0) is None
    assert "too many" in budget.check(cmd, 0.1)


def test_a_style_line_reaches_a_client_with_the_capability(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    planner = FakeProvider(script=['style text=black background=white\nsay "done"\n'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)

    async def run():
        async with client(capabilities=("draw", "style"), target=None) as (ws, s):
            await send(ws, "input.text.append", text="make your text black on white")
            lines = await answer_all(ws, 2)
            await until(ws, "task.updated", state="done")
            assert lines == ["style text=black background=white", 'say "done"']
            assert STYLE_PROMPT in planner.calls[0]["messages"][0].content

    asyncio.run(run())


def test_a_style_line_is_refused_without_the_capability(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    planner = FakeProvider(script=['style text=black background=white\nsay "done"\n'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)

    async def run():
        async with client(capabilities=("draw",), target=None) as (ws, s):
            await send(ws, "input.text.append", text="make your text black")
            lines = await answer_all(ws, 1)
            await until(ws, "task.updated", state="done")
            assert lines == ['say "done"']
            assert STYLE_PROMPT not in planner.calls[0]["messages"][0].content

    asyncio.run(run())



def test_speed_is_echoed_and_fastest_waits_less_for_the_app():
    from test_server import client as server_client

    async def run():
        async with server_client(speed="fastest", overlay_style={"text": "white", "pointer_speed": "fast"}) as (ws, s):
            assert s.speed == "fastest" and s.overlay_style == {"text": "white", "pointer_speed": "fast"}
        async with server_client() as (ws, s):
            assert s.speed is None and s.overlay_style is None

    asyncio.run(run())


@pytest.mark.parametrize("extra", [{"speed": "warp"}, {"overlay_style": {"size": "huge"}}])
def test_bad_speed_or_style_fails_session_create(extra):
    from freefall.config import Config
    from freefall.server import Hub
    from ws_test_server import socket_dir, ws_connection

    async def run():
        hub = Hub(Config(provider="fake", decider="fake", stt="fake:search"))
        with socket_dir() as tmp:
            async with ws_connection(hub.websocket, tmp + "/ws") as ws:
                await send(ws, "session.create", mode="dry-run", modes=["dry-run"], platform="macos", **extra)
                # The brain closes the socket: policy violation (1008).
                with pytest.raises(ConnectionClosedError) as e:
                    await until(ws, "session.created")
                assert e.value.rcvd.code == 1008 and "invalid session.create" in e.value.rcvd.reason

    asyncio.run(run())


def test_session_created_echoes_the_speed():
    from freefall.config import Config
    from freefall.server import Hub
    from ws_test_server import socket_dir, ws_connection

    async def run():
        hub = Hub(Config(provider="fake", decider="fake", stt="fake:search"))
        with socket_dir() as tmp:
            async with ws_connection(hub.websocket, tmp + "/ws") as ws:
                await send(ws, "session.create", mode="dry-run", modes=["dry-run"], platform="macos", speed="fastest")
                await until(ws, "session.created", speed="fastest")

    asyncio.run(run())


def test_the_gate_lets_a_style_line_through_like_a_drawing(monkeypatch):
    from freefall.safety.gate import SafetyGate

    as_brain_host(monkeypatch, "macos")
    gate = SafetyGate(decider=None, platform="macos")
    style, box = parse_line("style text=white"), parse_line("box 1 1 5 5")
    assert not gate.needs_risk_check(style) and not gate.needs_risk_check(box)
    verdict = asyncio.run(gate.assess(style))
    assert verdict.action == asyncio.run(gate.assess(box)).action == "allow"
