"""The model's second look before the user is interrupted (safety/judge.py)."""

import asyncio
import functools
from types import SimpleNamespace

import pytest

from freefall.safety.gate import Verdict
from freefall.safety.judge import ALWAYS_ASK, judge, read
from freefall.server import dispatch
from freefall.commands import parse_line
from freefall.config import Config
from freefall.decide import get_decider
from freefall.server.session import Session
from freefall.server.dispatch import WireGate


def sync(fn):
    @functools.wraps(fn)
    def run(*args, **kwargs):
        asyncio.run(fn(*args, **kwargs))

    return run


class Says:
    def __init__(self, reply="", delay=0.0):
        self.reply, self.delay, self.calls = reply, delay, 0

    async def stream(self, messages, *, images=(), tools=(), max_tokens=0):
        self.calls += 1
        await asyncio.sleep(self.delay)
        yield self.reply


def gate(provider, user=False):
    """A WireGate with a stub session; `asked` collects what the user saw."""
    asked = []

    async def request(key, kind, timeout, **data):
        if "check_focus" in data:
            return False
        asked.append(data["summary"])
        return user

    async def wait_for(predicate, timeout):
        return None

    async def label(_):
        pass

    g = WireGate.__new__(WireGate)
    g.said = lambda: ""
    g.held, g.redirect, g.redirects, g.judge_provider = set(), "", 0, provider
    g.s = SimpleNamespace(
        clock=SimpleNamespace(now=lambda: 0.0),
        learned=lambda: None,
        request=request,
        label=label,
        state={},
        cmd_id="c_1",
        current=1,
        tasks=SimpleNamespace(get=lambda _: SimpleNamespace(title="send hi to myself on Telegram")),
        ring=SimpleNamespace(newest=lambda: SimpleNamespace(seq=1), wait_for=wait_for),
    )
    return g, asked


CLICK = dispatch.Command("click", {"x": 1, "y": 2, "button": "left", "count": 1}, "click 1 2", 0)
RISK = Verdict("confirm", "risk 0.75 >= 0.6")


@sync
async def test_ok_runs_without_a_question():
    g, asked = gate(Says('{"verdict":"ok","say":""}'))
    assert await g.ask(CLICK, RISK) is True and asked == []


@sync
async def test_wrong_target_is_refused_with_a_reason_then_the_user_decides():
    g, asked = gate(Says('{"verdict":"wrong_target","say":"The open chat is Sách Nói."}'))
    # Back to the planner once; the same step again is the user's decision.
    assert await g.ask(CLICK, RISK) is False
    assert g.redirect == "The open chat is Sách Nói." and asked == []
    assert await g.ask(CLICK, RISK) is False
    assert "Sách Nói" in asked[0]


@sync
async def test_harmful_asks_in_plain_words():
    g, asked = gate(Says('{"verdict":"harmful","say":"Delete Report.docx?"}'), user=True)
    assert await g.ask(CLICK, RISK) is True
    assert asked[0].startswith("Delete Report.docx?")


@pytest.mark.parametrize(
    "reason",
    [
        "deletes: cmd+delete",
        "opens Run or locks the PC: cmd+r",
        'target is button "Uninstall"',
        'target is button "Xóa"',
        "changes Microsoft Defender's protection",
    ],
)
@sync
async def test_some_steps_always_ask_the_user(reason):
    says = Says('{"verdict":"ok","say":""}')
    g, asked = gate(says)
    assert ALWAYS_ASK.search(reason)
    assert await g.ask(CLICK, Verdict("confirm", reason)) is False
    assert len(asked) == 1 and says.calls == 0


@sync
async def test_a_slow_or_broken_answer_goes_to_the_user():
    frame = object()
    slow = await judge(Says('{"verdict":"ok"}', delay=1), task="t", step="s", reason="r", frame=frame, timeout_s=0.01)
    assert slow.verdict == "unsure"
    for raw in ("", "ok", '{"verdict":"yes"}', '{"verdict":["ok"]}', '[{"verdict"'):
        assert read(raw).verdict == "unsure"
    g, asked = gate(Says("nonsense"))
    assert await g.ask(parse_line("press return"), RISK) is False and len(asked) == 1
    # Nobody can answer "allow click 1000 532?": the planner names its target instead.
    g, asked = gate(Says("nonsense"))
    assert await g.ask(CLICK, RISK) is False and asked == [] and "tap" in g.redirect


def test_an_ok_that_deletes_still_asks():
    assert read('{"verdict":"ok","say":"This deletes test.txt, as requested."}').verdict == "harmful"
    assert read('{"verdict":"ok","say":"Opens Saved Messages."}').verdict == "ok"


def test_a_named_harmless_click_never_asks_and_delete_always_does():
    async def run():
        s = Session(Config(provider="fake", decider="local"))
        try:
            s.mode, s.cmd_id = "drive", "c_1"
            g = WireGate(s, get_decider("local", s.cfg))
            context = "Task: send hi to myself on Telegram\nRecent: "
            for name, want in (("Search", "allow"), ("Saved Messages", "allow"), ("Delete", "confirm"), ("Pay now", "confirm")):
                el = dict(role="AXButton", title=name, x=0, y=0, w=20, h=20)
                assert (await g.assess(CLICK, None, context, targets=[el])).action == want, name
        finally:
            s.tasks.close()

    asyncio.run(run())
