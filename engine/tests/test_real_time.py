"""Close by name, no look after an open Windows confirms, and "then ..." waits."""

import asyncio

import pytest

import test_steer
from freefall import instant
from freefall.brain.loop import Brain
from freefall.brain.phrases import Phrases, is_correction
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
