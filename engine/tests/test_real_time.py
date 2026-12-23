"""Close by name, no look after an open Windows confirms, and "then ..." waits."""

import asyncio

import pytest

import test_steer
from freefall import instant
from freefall.brain.loop import Brain
from freefall.brain.phrases import Phrases, is_correction
from freefall.clock import ActionTiming
from freefall.commands import Command, parse_line
from freefall.safety.gate import SafetyGate, asked_to_close
from freefall.server.dispatch import SessionBrain, recoverable
from brain_host import as_brain_host
from test_steer import CHATS, scenario
from test_windows_answers import new_window, windows_says  # noqa: F401


def verdict(app, said):
    gate = SafetyGate(None, platform="windows")
    gate.said = lambda: said
    cmd = parse_line(f'close "{app}"', width=9, height=9)
    assert isinstance(cmd, Command)
    return asyncio.run(gate.assess(cmd))


def test_close_runs_when_the_user_asked_and_browsers_always_ask(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    assert verdict("Microsoft Teams", "close teams").action == "allow"
    assert verdict("Zalo", "mở zalo rồi đóng zalo").action == "allow"
    v = verdict("Zalo", "open teams")
    assert v.action == "confirm" and v.reason.startswith("risk ")  # the second look decides
    v = verdict("Microsoft Edge", "close edge")
    assert v.action == "confirm" and not v.reason.startswith("risk ")  # the user decides
    assert not asked_to_close("close facebook", "Microsoft Edge")


def test_close_teams_needs_no_model():
    i = instant.match("close teams", platform="windows")
    assert (i.kind, i.text) == ("close", "teams") and instant.plan(i, 100, 100, None) == ['close "teams"']
    for no in ("close all facebook and threads tabs", "close the tab", "close teams in the tray", "close it"):
        assert instant.match(no, platform="windows") is None, no
    assert instant.match("close teams", platform="macos") is None


def test_a_close_that_did_not_work_is_told_to_the_planner():
    assert "save" in recoverable("close_still_open", "drive")
    assert recoverable("close_not_open", "drive") and recoverable("post_failed", "drive") is None


def test_done_right_after_close(monkeypatch):
    b, pc, looks = scenario(monkeypatch, ['close "Zalo"', 'done "Closed"'], {}, task="close zalo")
    assert pc.ran[0] == 'close "Zalo"' and b._done_summary == "Closed" and looks == []


@pytest.mark.parametrize("want, front, asks", [("Zalo", True, False), ("Zalo", False, True), ("Ngan", True, True)])
def test_windows_confirms_an_opened_app_but_never_a_chat(monkeypatch, new_window, want, front, asks):  # noqa: F811
    windows_says(monkeypatch, dict(known=True, running=True, windows=1, front=front))
    monkeypatch.setattr(test_steer.steer.Steering, "_quiet_for", lambda self: 1.0)
    lines = ['open "Zalo"', f'expect "{want}"']
    names = [*CHATS, ("AXCell", "Ngan")]
    _, _, looks = scenario(monkeypatch, lines, {lines[0]: names}, start=[("AXCell", "x")], task="open zalo and say hi to ngan")
    assert bool(looks) is asks


def test_phrases_wait_and_a_correction_interrupts(monkeypatch):
    b, _, _ = scenario(monkeypatch, ['tap "Saved Messages"'], {})
    b.interrupted.clear()
    monkeypatch.setattr(SessionBrain, "phrases_changed", Brain.phrases_changed)  # no window to tell
    b.phrases = Phrases("open canva")
    b.add_message("import the dock")
    assert not b.interrupted.is_set() and "part 2 [waiting]: import the dock" in b.task
    b._unread = 0  # a new plan read it
    b.add_message("okay close the canvas tab")
    assert not b.interrupted.is_set()
    b.add_message("uh no remove it, search for quy nhon")
    assert b.interrupted.is_set() and "part 4" in b.feedback[-1]
    assert "remove it" in b.gate.said()  # the safety check knows the correction


def test_parts_keep_their_order():
    p = Phrases("open canva")
    p.add("import the doc")
    p.add("close the tab")
    assert "part 2" in p.start(3) and p.items[0].state == "now"
    assert p.start(2) is None and p.waiting() == [3]
    assert p.start(3) is None and p.waiting() == []
    assert [i.state for i in p.items] == ["done", "done", "now"]
    p = Phrases("search ha noy")
    p.add("no, search quy nhon")
    assert p.skip(1) is None and p.start(2) is None and p.items[0].state == "skipped"
    assert p.skip(2)  # nothing replaced the last thing said
    p = Phrases("search ha noy")
    p.add("no, search quy nhon")
    p.start(2)
    assert p.items[0].state == "done" and p.skip(1)  # it was finished: the correction is the next step


@pytest.mark.parametrize("line, stops", [("part 3", True), ("part 2", False)])
def test_a_part_out_of_order_is_refused(monkeypatch, line, stops):
    raw = SessionBrain.raw

    async def with_parts(self, lines):
        self.phrases = Phrases("open canva")
        self.phrases.add("import the doc")
        self.phrases.add("close the tab")
        return await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", with_parts)
    b, pc, _ = scenario(monkeypatch, [line, "press ctrl+w"], {})
    assert (pc.ran == []) is stops and ("refused" in " ".join(b.feedback)) is stops


def test_what_counts_as_a_correction():
    for yes in ("no no too big, make it smaller", "uh no remove it", "no wait, friday", "stop", "hmm no, find x", "không, tìm quy nhơn"):
        assert is_correction(yes), yes
    for no in ("okay stop it and close you tube", "uh make it bigger", "now zoom in", "north side", "okay close the canvas tab"):
        assert not is_correction(no), no


def test_a_new_search_replaces_the_old_text_but_a_message_box_keeps_its_draft():
    from freefall.server.dispatch import is_search_box

    assert is_search_box({"role": "combobox", "name": "SUNHOUSE"})
    assert is_search_box({"role": "field", "name": "Tìm kiếm trên Shopee"})
    assert not is_search_box({"role": "field", "name": "Write a message..."})
    assert not is_search_box({"role": "button", "name": "Search"})


def test_a_task_about_buying_is_not_a_purchase():
    from freefall.safety.judge import read

    def verdict(say, step="press return"):
        return read('{"verdict": "ok", "say": "%s"}' % say, step).verdict

    assert verdict("Opening Microsoft To Do to add the task to buy the keyboard.", 'open "Microsoft To Do"') == "ok"
    assert verdict("Adding the task 'buy keyboard 679.000đ' to the list.") == "ok"
    assert verdict("Pressing Enter pays for the order.") == "harmful"
    assert verdict("Deletes the file 'notes.txt'.") == "harmful"
    assert verdict("Opens a page that deletes the account.", 'open "https://x.com/delete"') == "harmful"


def test_what_the_bar_did_while_the_user_spoke_is_not_done_again():
    p = Phrases("search for Hanoi", ["open Facebook"])
    assert p.rows() == [{"t": "open Facebook", "s": "done"}, {"t": "search for Hanoi", "s": "now"}]
    assert "part 1 [done]: open Facebook" in p.prompt() and "part 2 [DOING NOW]: search for Hanoi" in p.prompt()
    assert p.waiting() == [] and p.start(1) == "part 1 is already done"
    assert Phrases("open Facebook").prompt() == "open Facebook"


def test_what_only_adds_waits_and_what_may_change_things_is_decided_first():
    from freefall.brain.phrases import adds

    for more in ("And type hello for me.", "rồi thêm hình con vịt", "Okay, now zoom in", "and then I want you to open Zalo", "make the second one smaller"):
        assert adds(more), more
    for maybe in ("No, I mean you should type my phone number.", "Okay, I want a duplicate of it", "type bye instead", "ý tôi là gõ số khác",
                  "gõ goodbye thay vì hello", "trời đẹp quá"):
        assert not adds(maybe), maybe


def with_message(monkeypatch, text, lines, **kw):
    """The user says `text` after the plan was asked for and before it runs."""
    raw = SessionBrain.raw

    async def said(self, lines):
        self.phrases = Phrases("open canva")
        self.add_message(text)
        self.interrupted.clear()
        self._message_interrupt = False
        return await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", said)
    return scenario(monkeypatch, lines, {}, **kw)


def test_the_planner_can_say_words_were_not_for_it(monkeypatch):
    b, pc, _ = with_message(monkeypatch, "trời đẹp quá", ['skip 2 "not for me"', "press tab"])
    assert pc.ran == ["press tab"] and b.phrases.rows()[1]["s"] == "ignored" and not b.phrases.waiting()
    b.phrases.add("trời đẹp quá")  # clicked in the bar
    assert b.phrases.skip(2, "not for me") and b.phrases.waiting() == [2]
    assert Phrases("open canva").skip(1, "not for me")


def test_other_voices_do_not_stop_the_work_again_and_again(monkeypatch):
    monkeypatch.setattr(SessionBrain, "phrases_changed", Brain.phrases_changed)
    b, _, _ = scenario(monkeypatch, ["press tab"], {})
    b.interrupted.clear()
    b.phrases = Phrases("open canva")
    b.add_message("trời đẹp quá")
    assert b.interrupted.is_set() and b.phrases.skip(2, "not for me") is None
    b.interrupted.clear()
    b.add_message("ăn cơm chưa")
    assert not b.interrupted.is_set()
    b.add_message("no, I mean the other one")
    assert b.interrupted.is_set()


def test_nothing_is_sent_before_the_last_words_were_read(monkeypatch):
    # Return with nothing known about the focus is a step the gate asks about.
    b, pc, _ = with_message(monkeypatch, "and then open Zalo", ["press return", "press tab"])
    assert pc.ran == [] and b.interrupted.is_set() and b._message_interrupt and "did NOT run yet" in b.feedback[-1]
    b.gate.confirm.assert_not_awaited()
    assert not b.killswitch.stopped


def test_done_is_not_believed_when_the_typing_never_ran(monkeypatch):
    raw = SessionBrain.raw

    async def lost(self, lines):
        self._lost_text = "hello"
        await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", lost)
    b, _, _ = scenario(monkeypatch, ['done "typed hello"'], {})
    assert b._done_summary is None and "never ran" in b.feedback[-1] and not b._lost_text
    # A plan that was cancelled before its typing is where that comes from.
    async def cancelled(self, lines):
        self.interrupt("plan changed")
        cmd = parse_line('type "hello"', width=200, height=100)
        await self._dispatch(cmd, ActionTiming(1, 1, cmd.raw), self.ring.newest())

    monkeypatch.setattr(SessionBrain, "raw", cancelled)
    b, _, _ = scenario(monkeypatch, ["press tab"], {})
    assert b._lost_text == "hello"


def test_two_waiting_requests_give_one_new_plan(monkeypatch):
    monkeypatch.setattr(SessionBrain, "phrases_changed", Brain.phrases_changed)
    b, _, _ = scenario(monkeypatch, ["press tab"], {})
    b.interrupted.clear()
    b.phrases, b._unread = Phrases("open canva"), 0
    b.add_message("then add a duck image")
    assert not b.interrupted.is_set()
    b.add_message("and duplicate it")
    assert b.interrupted.is_set() and b._message_interrupt and "one plan for everything" in b.feedback[-1]
    # Read by the new plan: the next one waits its turn again.
    b.interrupted.clear()
    b._unread = 0
    b.add_message("and zoom in")
    assert not b.interrupted.is_set()


def test_a_long_wait_ends_when_the_user_says_more(monkeypatch):
    from freefall.server import steer

    monkeypatch.setattr(steer, "NEWS_S", 0.0)
    b, pc, _ = with_message(monkeypatch, "and open the folder Image", ['expect "Search Results" 60', "press tab"])
    assert pc.ran == [] and b.interrupted.is_set() and "the wait ended" in b.feedback[-1] and b.plans == 0


def test_the_last_part_can_repeat_an_earlier_one():
    p = Phrases("send the comment")
    p.add("send it in the chat now")
    assert p.skip(2, "same request as 1, already sent") is None and p.waiting() == []
    assert Phrases("send the comment").skip(1, "already sent")


def test_a_paste_counts_as_typing(monkeypatch):
    raw = SessionBrain.raw

    async def lost(self, lines):
        self._lost_text = "hello"
        await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", lost)
    b, pc, _ = scenario(monkeypatch, ["press ctrl+v"], {}, start=[("AXTextField", "Message")])
    assert pc.ran == ["press ctrl+v"] and b._lost_text == ""


def test_the_log_hides_long_numbers():
    from freefall.tasklog import redact

    assert redact("my phone number is 0912345678") == "my phone number is (number)"
    assert redact("call 0912 345 678 or +84912345678") == "call (number) or (number)"
    for kept in ("drag 1360 826 1176 585", "open 2026-12-23 at 11:35", "press #158", "Facebook - Memory usage - 519 MB"):
        assert redact(kept) == kept


def test_the_same_step_is_sent_back_once_then_the_user_decides(monkeypatch):
    from unittest.mock import AsyncMock

    from freefall.config import Config
    from freefall.safety.gate import Verdict
    from freefall.safety.judge import Judgement
    from freefall.server.session import Session

    as_brain_host(monkeypatch, "windows")

    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        gate, s.cmd_id = s.brain().gate, "c_000000000001"
        gate.judge_provider = object()
        gate.typing_undoable = gate.focus_ok = AsyncMock(return_value=False)
        gate.look = AsyncMock(return_value=Judgement("unsure", "Send it to the chat?"))
        s.request = AsyncMock(return_value=True)
        cmd = parse_line("press return", width=9, height=9)
        first = await gate.ask(cmd, Verdict("confirm", "risk 1.00 >= 0.6"))
        asked = s.request.await_count
        second = await gate.ask(cmd, Verdict("confirm", "risk 1.00 >= 0.6"))
        await s.close()
        return first, asked, second, s.request.await_count

    assert asyncio.run(run()) == (False, 0, True, 1)


def test_an_overheard_sentence_is_done_or_dropped_by_the_planner(monkeypatch):
    raw = SessionBrain.raw

    async def overheard(self, lines):
        self.phrases = Phrases("trời đẹp quá", (), True)
        return await raw(self, lines)

    monkeypatch.setattr(SessionBrain, "raw", overheard)
    b, pc, _ = scenario(monkeypatch, ['skip 1 "not for me"', "press tab"], {})
    assert pc.ran == [] and b.not_for_me and b._done_summary and b.phrases.rows()[0]["s"] == "ignored"
    b, pc, _ = scenario(monkeypatch, ["press tab"], {})
    assert pc.ran == ["press tab"] and not b.not_for_me
