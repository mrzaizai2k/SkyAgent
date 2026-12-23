"""Plan 1 stops matching the screen: nothing after the mismatch may run."""

import asyncio
from io import BytesIO
from unittest.mock import AsyncMock

from PIL import Image

from brain_host import as_brain_host
from freefall.act.executor import ExecResult
from freefall.config import Config
from freefall.elements import parse_table
from freefall.server import steer
from freefall.server.session import Session
from freefall.tasklog import TaskLog, redact
from freefall.types import Frame

BUF = BytesIO()
Image.new("RGB", (200, 100), "white").save(BUF, "JPEG")


class Pc:
    """A pretend PC: `screens` maps a line that runs to the names it brings."""

    def __init__(self, session, screens, start):
        self.s, self.screens, self.ran, self.seq = session, screens, [], 0
        self.show(start)

    def show(self, names):
        self.seq += 1
        f = Frame(BUF.getvalue(), 200, 100, self.s.clock.now() + 0.001, seq=self.seq)
        f.meta["foreground"] = [1, [0, 0, 200, 100]]
        self.s.ring.push(f)
        els = [
            dict(n=i, role=role, title=name, x=10 * i, y=10, w=8, h=8) for i, (role, name) in enumerate(names, 1)
        ]
        seq = self.s.ring.newest().seq
        self.s.elements.put(
            parse_table(dict(table=f"t{self.seq}", frame_seq=seq, frame=[200, 100], elements=els))
        )

    async def execute(self, cmd, frame):
        self.ran.append(cmd.as_written)
        posted = self.s.clock.now()
        await asyncio.sleep(0.01)
        if cmd.as_written in self.screens:
            self.show(self.screens[cmd.as_written])
        return ExecResult(cmd, posted_t=posted)


CHATS = [("AXCell", "Saved Messages"), ("AXCell", "2. Sach Noi")]


def scenario(monkeypatch, lines, screens, start=CHATS, seen=("no", "the group 2. Sach Noi is open"), task="send hi"):
    as_brain_host(monkeypatch, "windows")
    looks = []

    async def look(provider, **asked):
        looks.append(asked["expected"])
        return seen

    monkeypatch.setattr(steer, "look", look)
    monkeypatch.setattr(steer, "EXPECT_S", 0.1)
    monkeypatch.setattr(steer, "LOADING_S", 0.1)

    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        s.mode, s.platform, s.owner = "drive", "windows", True
        s.capabilities.add("ax.elements")
        s.elements.exact = True
        b = s.brain(planning=True)
        assert b.steering
        b.pointer, b.task = None, task
        b.gate.confirm = AsyncMock(return_value=True)
        pc = Pc(s, screens, start)
        b.executor.execute = pc.execute
        try:
            await b.raw(lines)
            return b, pc, looks
        finally:
            await s.close()

    return asyncio.run(run())


def test_a_failed_expect_cancels_every_later_step(monkeypatch):
    lines = ['tap "Saved Messages"', 'expect "Saved Messages"', 'type "hi"', "press tab", 'done "sent"']
    b, pc, looks = scenario(monkeypatch, lines, {})
    assert pc.ran == ['tap "Saved Messages"']
    assert looks == ["Saved Messages"]  # its name in the chat list proved nothing
    assert b._done_summary is None and b.plans == 1 and b.interrupted.is_set()
    assert "2. Sach Noi is open" in b.feedback[-1] and "did NOT run" in b.feedback[-1]


def test_something_new_on_screen_passes_without_the_model(monkeypatch):
    lines = ['tap "2. Sach Noi"', 'expect "17 members"', 'type "hi"', 'done "typed"']
    b, pc, looks = scenario(monkeypatch, lines, {'tap "2. Sach Noi"': [*CHATS, ("AXStaticText", "17 members")]})
    assert pc.ran == ['tap "2. Sach Noi"', 'type "hi"'] and looks == []
    assert b._done_summary is None  # typed after the last look: not done yet


def test_done_counts_after_an_expect_that_held(monkeypatch):
    lines = ['tap "2. Sach Noi"', 'expect "chat open"', 'done "opened"']
    b, _, looks = scenario(monkeypatch, lines, {}, seen=("yes", ""))
    assert b._done_summary == "opened" and looks == ["chat open"]


def test_two_things_with_one_name_are_never_guessed(monkeypatch):
    b, pc, _ = scenario(monkeypatch, ['tap "Mom"'], {}, start=[("AXCell", "Mom"), ("AXCell", "Mom")])
    assert pc.ran == [] and "2 things" in b.feedback[-1]


def test_the_stronger_model_takes_over(monkeypatch):
    s = Session(Config(provider="fake", decider="fake"), AsyncMock())
    try:
        b = s.brain()
        strong = b.strong = type("P", (), {"name": "strong"})()
        b.hints.append(steer.FAST_HINT)
        s.ring.push(Frame(BUF.getvalue(), 200, 100, 0.0))
        asyncio.run(b.raw(['hard "many parts"', "press tab"]))
        assert b.provider is strong and b.strong is None
        assert steer.STRONG_HINT in b.hints and steer.FAST_HINT not in b.hints
        assert not any(t.command == "press tab" and "skipped" not in t.extra for t in b.timings)
    finally:
        s.tasks.close()


def test_after_three_new_plans_the_task_stops(monkeypatch):
    s = Session(Config(provider="fake", decider="fake"), AsyncMock())
    try:
        b = s.brain()
        b.plans = steer.MAX_PLANS

        async def run():
            s.ring.push(Frame(BUF.getvalue(), 200, 100, 0.0))
            await b.raw(['tap "nowhere"'])

        b.pointer = None
        asyncio.run(run())
        assert b.killswitch.stopped
    finally:
        s.tasks.close()


def test_the_log_has_no_typed_text(tmp_path):
    assert redact('type "secret \\"x\\""\npress return') == "type (12 characters)\npress return"
    assert redact('type #4 "secret"') == "type #4 (6 characters)"
    log = TaskLog(tmp_path)
    log.begin("send hi", "luna")
    log.event("turn_done", ttft_ms=1900, text='type "secret"\n')
    log.event("run_done", status="done", summary="ok")
    text = next(tmp_path.glob("*_send-hi.log")).read_text()
    assert "secret" not in text and "1.9s to first line" in text and "END    done: ok" in text


def test_no_method_is_written_twice_in_a_class():
    """A second `_turn` once replaced the first in silence: every `done` was
    refused until the task ran out of rounds."""
    import ast
    from pathlib import Path

    import freefall.server.dispatch as module

    for c in ast.walk(ast.parse(Path(module.__file__).read_text())):
        if isinstance(c, ast.ClassDef):
            names = [f.name for f in c.body if isinstance(f, (ast.FunctionDef, ast.AsyncFunctionDef)) and not f.decorator_list]
            assert len(names) == len(set(names)), c.name


def test_a_search_box_and_its_button_with_one_name():
    box, go = dict(role="combobox", title="Search"), dict(role="button", title="Search")
    pair = [(59, box), (60, go)]
    assert steer.search_or_go(pair, typed=False) == 59
    assert steer.search_or_go(pair, typed=True) == 60
    assert steer.search_or_go([(1, go), (2, go)], typed=False) is None
    assert steer.search_or_go([(1, box), (2, box)], typed=False) is None


def test_tapping_search_does_not_ask_which_one(monkeypatch):
    screen = [("combobox", "Search"), ("button", "Search")]
    for lines, x in ((['tap "Search"'], 10), (['tap "Search"', 'type "lofi"', 'tap "Search"'], 20)):
        b, pc, _ = scenario(monkeypatch, lines, {}, start=screen)
        assert b.plans == 0 and pc.ran == lines and b._tapped[0] == x  # the box, then the button
    b, pc, _ = scenario(monkeypatch, ['tap "Go"'], {}, start=[("button", "Go"), ("button", "Go")])
    assert not pc.ran and b.plans == 1 and "button at 14 14, button at 24 14" in b.feedback[-1]


def test_the_write_first_rule_has_a_switch(monkeypatch):
    for value, there in (("1", True), ("0", False)):
        monkeypatch.setenv("SKYAGENT_WRITE_FIRST", value)
        b, _, _ = scenario(monkeypatch, ["press tab"], {})
        assert (steer.WRITE_FIRST in b.hints) is there
