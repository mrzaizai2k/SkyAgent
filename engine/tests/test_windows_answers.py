"""Windows answers what it can; the model is only asked about the rest."""

import asyncio
from unittest.mock import AsyncMock

import pytest

import test_steer
from freefall.commands import parse_line
from freefall.config import Config
from freefall.server import steer
from freefall.server.dispatch import SessionBrain
from freefall.server.session import Session
from test_steer import CHATS, scenario


def windows_says(monkeypatch, *answers):
    left = list(answers)

    async def app_state(self, name):
        return left.pop(0) if len(left) > 1 else left[0]

    monkeypatch.setattr(Session, "app_state", app_state)
    monkeypatch.setattr(steer, "CLOSING_S", {"closed": 0.3, "quit": 0.3})


OPEN = dict(known=True, running=True, windows=1)
TRAY = dict(known=True, running=True, windows=0)
GONE = dict(known=True, running=False, windows=0)
NEVER = dict(known=False, windows=0)


def close(how):
    return ["press alt+f4", f'expect "Microsoft Teams" {how}', 'done "Closed Teams"']


@pytest.mark.parametrize("how, answers", [("closed", (OPEN, TRAY)), ("closed", (GONE,)), ("quit", (TRAY, GONE))])
def test_closed_is_done_without_the_model(monkeypatch, how, answers):
    windows_says(monkeypatch, *answers)
    b, _, looks = scenario(monkeypatch, close(how), {}, task="close teams")
    assert b._done_summary == "Closed Teams" and looks == [] and not b._placed


@pytest.mark.parametrize("how, answer, said", [("closed", OPEN, "1 open window"), ("quit", TRAY, "system tray")])
def test_still_there_means_a_new_plan(monkeypatch, how, answer, said):
    windows_says(monkeypatch, answer)
    b, _, looks = scenario(monkeypatch, close(how), {}, task="close teams")
    assert b._done_summary is None and looks == [] and said in b.feedback[-1]


@pytest.mark.parametrize("answer", [None, NEVER])
def test_when_windows_cannot_tell_the_model_looks(monkeypatch, answer):
    windows_says(monkeypatch, answer)
    b, _, looks = scenario(monkeypatch, close("closed"), {}, task="close teams")
    assert b._done_summary is None and looks and "Microsoft Teams" in looks[0]


def test_an_old_app_that_does_not_know_the_question():
    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        try:
            s.mode, s.platform, s.owner = "drive", "windows", True
            s.capabilities |= {"ax.query", "ax.elements"}
            s.request = AsyncMock(return_value={"query_id": "q", "elements": []})
            assert s.screen_drive and await s.app_state("Teams") is None
            s.request = AsyncMock(return_value={"query_id": "q", "elements": [], "state": GONE})
            assert await s.app_state("Teams") == GONE
        finally:
            await s.close()

    asyncio.run(run())


@pytest.fixture
def new_window(monkeypatch):
    show = test_steer.Pc.show

    def moved(self, names):
        show(self, names)
        self.s.ring.newest().meta["foreground"] = [self.seq, [0, 0, 200, 100]]

    monkeypatch.setattr(test_steer.Pc, "show", moved)


@pytest.mark.parametrize(
    "want, task, asks",
    [
        ("Calendar", "open teams and check my messages", False),
        ("FA AI", "open teams and check FA AI", True),  # listed, not open
        ("Saved Messages", "open teams", True),  # a row, not a button
    ],
)
def test_a_button_of_the_opened_app_proves_it_is_there(monkeypatch, new_window, want, task, asks):
    names = [*CHATS, ("AXWindow", "Chat | Microsoft Teams"), ("AXButton", "Calendar"), ("AXButton", "FA AI")]
    lines = ['open "Microsoft Teams"', f'expect "{want}"']
    raw = SessionBrain.raw

    async def as_task(self, lines):  # raw() names every task "Direct commands"
        self.transcript = [task]
        return await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", as_task)
    _, _, looks = scenario(monkeypatch, lines, {lines[0]: names}, start=[("AXCell", "x")], task=task)
    assert bool(looks) is asks


def test_the_lines_are_read():
    assert parse_line('expect "Zalo" quit', width=9, height=9).args == {"text": "Zalo", "gone": "quit"}
    assert parse_line('expect "Zalo" Closed', width=9, height=9).args["gone"] == "closed"
    assert "gone" not in parse_line('expect "closed"', width=9, height=9).args
