"""`close "CapCut"` failed five times for one reason, with 1.5 s of waiting each time."""

import asyncio
from unittest.mock import AsyncMock

from brain_host import as_brain_host
from freefall.act.executor import ExecResult
from freefall.config import Config
from freefall.server.session import Session
from test_steer import CHATS, Pc

CLOSE = 'close "CapCut"'


def test_a_close_that_cannot_work_is_not_tried_a_third_time(monkeypatch):
    as_brain_host(monkeypatch, "windows")

    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        s.mode, s.platform, s.owner = "drive", "windows", True
        s.capabilities.add("ax.elements")
        s.elements.exact = True
        b = s.brain(planning=True)
        b.pointer, b.task, b.gate.confirm = None, "close CapCut", AsyncMock(return_value=True)
        pc = Pc(s, {}, CHATS)

        async def execute(cmd, frame):
            pc.ran.append(cmd.raw)
            return ExecResult(cmd, error="close_not_open" if cmd.verb == "close" else None)

        b.executor.execute = execute
        try:
            async def turn(line):
                b.interrupted.clear()
                b._refused_turn = False
                pc.show(CHATS)
                await b.raw([line])

            await turn(CLOSE)
            start = s.clock.now()
            await b._settle()
            waited = s.clock.now() - start
            await turn(CLOSE)
            await turn(CLOSE)
            tried, told = list(pc.ran), b.feedback[-1]
            await turn('open "CapCut"')
            await turn(CLOSE)
            return b, pc, tried, told, waited
        finally:
            await s.close()

    b, pc, tried, told, waited = asyncio.run(run())
    assert tried == [CLOSE, CLOSE]
    assert b.plans == 1 and "already failed 2 times" in told
    assert waited < 1  # nothing was sent, so nothing to wait for
    assert pc.ran[-1] == CLOSE  # opened since: closing it may work now
