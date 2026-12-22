"""Pauses and refusals that used to cost a new plan for nothing."""

import asyncio
from unittest.mock import AsyncMock

import pytest

from brain_host import as_brain_host
from freefall.act.executor import ExecResult
from freefall.commands import Rejected, parse_line
from freefall.config import Config
from freefall.decide.local import risky
from freefall.point.dexter import PointResult
from freefall.safety.gate import SafetyGate
from freefall.safety.judge import ALWAYS_ASK
from freefall.server.session import Session
from freefall.types import Frame
from test_steer import BUF, CHATS, Pc


class Dexter:
    """Runs the given lines, as the pointer model would."""

    name, foreground_only = "dexter", True

    def __init__(self, *lines):
        self.lines, self.asked = lines, []

    async def point(self, instruction, *, frames, dispatch, should_stop, stop_after_press=False):
        self.asked.append(instruction)
        for line in self.lines:
            if not await dispatch(line):
                return PointResult("stopped", f"command not run: {line}", lines=list(self.lines))
        return PointResult("done", lines=list(self.lines))


def play(monkeypatch, lines, refuse=(), pointer=None):
    """Run lines on a pretend PC that refuses the first of each in `refuse`."""
    as_brain_host(monkeypatch, "windows")
    refuse, sent = list(refuse), []

    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        s.mode, s.platform, s.owner = "drive", "windows", True
        s.capabilities.add("ax.elements")
        s.elements.exact = True
        b = s.brain(planning=True)
        b.pointer, b.task = pointer, "send hi"
        b.gate.confirm = AsyncMock(return_value=True)
        pc = Pc(s, {}, CHATS)

        async def execute(cmd, frame):
            sent.append((cmd.verb, bool(cmd.args.get("foreground_only"))))
            if cmd.verb in refuse:
                refuse.remove(cmd.verb)
                pc.show(CHATS)
                return ExecResult(cmd, error="stale_target")
            return await pc.execute(cmd, frame)

        b.executor.execute = execute
        try:
            await asyncio.wait_for(b.raw(lines), 20)
            return b, pc, sent
        finally:
            await s.close()

    return asyncio.run(run())


def test_the_wait_for_a_reaction_counts_from_the_action():
    async def run(ago):
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        try:
            b = s.brain()
            b.cfg.dry_run = False
            now = s.clock.now()
            s.ring.push(Frame(BUF.getvalue(), 200, 100, now - 9, seq=1))
            b._last_dispatch_t = now - ago
            await b._settle()
            return s.clock.now() - now
        finally:
            await s.close()

    assert asyncio.run(run(5.0)) < 0.3 < 1.0 < asyncio.run(run(0.0))


def test_a_refused_step_of_dexter_needs_a_new_plan(monkeypatch):
    # Refused because it aimed outside the window in front: trying again, or
    # letting the move through, only aimed there once more.
    dexter = Dexter("move 150 50", "click 190 90")
    b, _, sent = play(monkeypatch, ['tap "Quit"', "press tab"], refuse=["move"], pointer=dexter)
    assert sent == [("move", True)] and len(dexter.asked) == 1 and b.interrupted.is_set()


@pytest.mark.parametrize("line", ['tap "#2"', "tap #2"])
def test_tap_with_a_number_is_that_element(monkeypatch, line):
    dexter = Dexter("click 1 1")
    _, pc, _ = play(monkeypatch, [line], pointer=dexter)
    assert not dexter.asked
    assert isinstance(parse_line('tap "#99"', width=200, height=100), Rejected)
    assert parse_line('tap "#1 in the list"', width=200, height=100).verb == "tap"


@pytest.mark.parametrize("name", ["Gỡ", "Gỡ tin nhắn", "Thu hồi", "Xóa", "Xoá đoạn chat", "XÓA", "Unsend"])
def test_deleting_in_vietnamese_always_asks_the_user(name):
    el = dict(role="AXButton", title=name, x=1, y=1, w=9, h=9)
    why = SafetyGate.floor(parse_line("click 3 3", width=200, height=100), "", [el])
    assert why and ALWAYS_ASK.search(why)


@pytest.mark.parametrize("name", ["Google", "Go to top", "Gợi ý", "Hủy", "Xoay ảnh", "Thu nhỏ"])
def test_ordinary_names_do_not(name):
    assert not risky(name)


def test_after_a_miss_the_planner_is_told_to_click_it_itself(monkeypatch):
    b, _, _ = play(monkeypatch, ['tap "Quit"'], refuse=["click"], pointer=Dexter("click 190 90"))
    assert "write click X Y" in b.feedback[-1] and '"Quit"' in b.feedback[-1]
    b, _, _ = play(monkeypatch, ['tap "Quit"'], pointer=Dexter("click 190 90"))
    assert not any("could not find" in f for f in b.feedback)


@pytest.mark.parametrize("moves_for, least, most", [(0.0, 0.0, 0.5), (0.3, 0.55, 0.8), (3.0, 0.7, 1.1)])
def test_a_menu_finishes_opening_before_the_next_plan(moves_for, least, most):
    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        try:
            b = s.brain()
            b.cfg.dry_run = False
            start = s.clock.now()
            b._last_dispatch_t = start

            async def menu():
                seq = 1
                while seq == 1 or s.clock.now() - start < moves_for:
                    f = Frame(BUF.getvalue() + bytes(seq), 200, 100, s.clock.now() + 0.001, seq=seq)
                    f.changed = True
                    s.ring.push(f)
                    seq += 1
                    await asyncio.sleep(0.05)

            opening = asyncio.create_task(menu())
            await b._settle()
            took = s.clock.now() - start
            opening.cancel()
            return took
        finally:
            await s.close()

    assert least <= asyncio.run(run()) <= most
