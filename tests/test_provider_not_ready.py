"""A ChatGPT plan that cannot start (no trusted Codex CLI, not signed in) is
said as soon as the session opens, as a plain `error` with code "provider",
and again when a task asks for it. Loopback TCP, so it runs on every OS."""

import asyncio
import json

from websockets.asyncio.client import connect
from websockets.asyncio.server import serve

from freefall.config import Config
from freefall.providers import chatgpt
from freefall.providers.base import ProviderError
from freefall.server import Hub
from freefall.server import session as session_mod


class NotSignedIn:
    async def warm(self):
        raise ProviderError(f"the Codex CLI is not signed in. {chatgpt.SIGN_IN_HINT}")


async def first_events(hub, count):
    async with serve(hub.websocket, "127.0.0.1", 0) as server:
        port = server.sockets[0].getsockname()[1]
        async with connect(f"ws://127.0.0.1:{port}/v1/session") as ws:
            create = {"mode": "dry-run", "modes": ["dry-run"], "platform": "windows"}
            await ws.send(json.dumps({"type": "session.create", "data": create}))
            out = []
            async with asyncio.timeout(10):
                while len(out) < count:
                    ev = json.loads(await ws.recv())
                    out.append((ev["type"], ev["data"]))
            return out


def test_a_planner_that_cannot_start_says_so_when_the_session_opens(monkeypatch):
    monkeypatch.setattr(session_mod, "get_provider", lambda *a, **k: NotSignedIn())
    hub = Hub(Config(provider="chatgpt:", decider="local"))
    events = asyncio.run(first_events(hub, 3))
    errors = [d for t, d in events if t == "error"]
    assert errors == [
        {
            "code": "provider",
            "message": "The ChatGPT plan is not ready: the Codex CLI is not signed in. " + chatgpt.SIGN_IN_HINT,
        }
    ]
    assert len(errors[0]["message"]) <= 300
