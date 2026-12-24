"""What is in use comes first: browser, tab, chat; slow scroll; work given to another AI; time."""

import asyncio
from types import SimpleNamespace

import pytest

from freefall import instant
from freefall.server import area, quick, steer
from freefall.tasklog import TaskLog
from test_steer import scenario


def table(*els):
    keys = ("role", "title", "x", "y", "w", "h")
    return SimpleNamespace(elements={i: dict(zip(keys, e[:6]), **(e[6] if len(e) > 6 else {})) for i, e in enumerate(els, 1)})


@pytest.fixture(autouse=True)
def fresh():
    area.forget()
    yield
    area.forget()


@pytest.mark.parametrize("said, app, kind", [
    ("open browser history", "Code", "history"), ("Okay. Can you check for my history browser?", "Code", "history"),
    ("No, check for my browser history.", None, "history"), ("mở lịch sử trình duyệt", None, "history"),
    ("open history", "msedge", "history"), ("scroll down", None, "glide"), ("Just keep scrolling down.", None, "glide"),
    ("Can you just keep scrolling down but slowly so I can read them?", None, "glide"), ("scroll down smoothly", None, "glide"),
    ("cuộn xuống từ từ", None, "glide"), ("scroll down a little", None, "scroll"), ("scroll down 5", None, "scroll"),
    ("page down", None, "scroll"),
])
def test_understood_at_once(said, app, kind):
    assert instant.match(said, platform="windows", app=app, glide=True).kind == kind


def test_not_taken_for_a_scroll_or_the_history():
    for said in ("scroll down and open the second post", "delete my browser history", "scroll to the comments"):
        got = instant.match(said, platform="windows", app="msedge", glide=True)
        assert got is None or got.kind not in ("glide", "history"), said
    assert instant.match("scroll down", platform="windows").kind == "scroll"  # other clients: as before


def test_words_during_a_slow_scroll():
    for said, want in {
        "No, slowly.": "slower", "slower": "slower", "too fast": "slower", "faster please": "faster", "nhanh lên": "faster",
        "chậm lại": "slower", "stop scrolling": "stop", "okay stop": "stop", "dừng lại": "stop", "scroll up": "up",
        "open LinkedIn": "", "stop the music": "", "scroll down": "down",
    }.items():
        assert instant.glide_word(said) == want, said


def test_only_the_users_words_close_the_browser():
    for said in ("Okay, close Facebook.", "check for my browser history. Okay, close Facebook.", "I mean close Facebook, not close the Edge"):
        assert not area.may_close_browser(said, "Edge"), said
    for said in ("close Edge", "close the browser", "đóng trình duyệt", "open Zalo, then close Edge"):
        assert area.may_close_browser(said, "Edge"), said


def test_a_tab_by_its_name():
    assert quick.tab_named("I mean click on Google Translate tab.") == "Google Translate"
    assert quick.tab_named("switch back to the Gemini Live page") == "Gemini Live"
    assert quick.tab_named("switch to VNExpress") == "VNExpress"
    for said in ("click send", "open the second tab", "switch to Facebook and say hi", "open Zalo"):
        assert quick.tab_named(said) == "", said
    t = table(("tab", "Messenger | Facebook", 0, 0, 90, 20), ("tab", "Google Translate", 90, 0, 90, 20), ("link", "Google Translate", 0, 90, 90, 20))
    assert len(area.tabs(t, "google translate")) == 1 and not area.tabs(t, "Google Trans")
    grouped = table(("tab", "Báo mới - Part of tab group Facebook - Memory usage - 86 MB", 0, 0, 90, 20))
    assert not area.tabs(grouped, "Facebook") and len(area.tabs(grouped, "báo mới")) == 1
    assert quick.by_order("open the chat") and not quick.by_order("open Zalo")


def test_the_open_chats_own_box():
    t = table(
        ("field", "Tìm tin nhắn", 40, 10, 200, 20), ("field", "Viết bình luận", 500, 600, 300, 30),
        ("text", "Tào Lao", 1500, 500, 80, 20), ("field", "Viết cho Tào Lao", 1480, 900, 250, 30), ("field", "Tin nhắn", 1100, 900, 250, 30),
        ("button", "Đóng", 1700, 500, 20, 20), ("button", "Đóng", 1320, 500, 20, 20),
    )
    assert steer.message_box(t) is None  # nobody said which chat
    area.remember_chat("tào lao")
    assert steer.message_box(t) is t.elements[4]
    where = area.chat_area(t, steer.is_message_box)
    assert steer.find_named(t, "Đóng") == (None, 2) and steer.find_named(t, "Đóng", near=where) == (6, 1)
    assert area.about_chat('the dots left of the "hi" message in the Tào Lao chat', "tào lao")
    assert not area.about_chat("Tào Lao in the chat list", "tào lao")
    assert area.inside(dict(x=1560, y=700, w=0, h=0), where) and not area.inside(dict(x=1229, y=463, w=0, h=0), where)
    assert "#4" in area.hint(t, steer.is_message_box)
    assert area.hint(table(("field", "Search", 0, 0, 9, 9)), steer.is_message_box) == ""  # not on screen any more


def test_a_long_name_cut_short_is_still_found():
    name = "Báo VnExpress - Báo tiếng Việt nhiều người xem nhất - Part of tab group News"
    assert steer.find_named(table(("tab", name, 0, 0, 90, 20)), name[:60]) == (1, 1)


def test_work_for_another_ai_is_not_waited_for(monkeypatch):
    lines = ['type "find five news"', "press return", 'expect "Claude finished answer" 60', "press tab", 'expect "nothing"', ]
    began = asyncio.new_event_loop().time()
    b, pc, looks = scenario(monkeypatch, lines, {}, seen=("yes", ""), task="ask Claude to find news, then open LinkedIn")
    assert pc.ran[:3] == lines[:2] + ["press tab"] and "was sent" in looks[0] and b.handed_to == "Claude"
    assert asyncio.new_event_loop().time() - began < 5


def test_the_answer_is_waited_for_when_it_is_needed():
    for said in ("ask Claude to summarize this, then send it to Tào Lao", "nhờ Claude tóm tắt rồi gửi cho Mai", "ask Gemini and wait"):
        assert steer.needs_answer(said), said
    for said in ("ask Claude to summarize this page, then open LinkedIn", "use Claude to find five news", "no need to wait that, just open LinkedIn"):
        assert not steer.needs_answer(said), said


def test_closing_the_browser_for_a_page_is_refused(monkeypatch):
    b, pc, _ = scenario(monkeypatch, ['close "Edge"'], {}, task="Okay, close Facebook")
    assert pc.ran == [] and "is a tab" in b.feedback[-1]


def test_opening_is_logged_apart(tmp_path):
    log = TaskLog(tmp_path)
    log.begin("open x", "m")
    log._start -= 7
    log.event("spent", part="opening", s=3.0)
    log.event("run_done", status="done")
    assert "WORK   4.0s (opening 3.0s not counted, 7.0s in all)" in log.path.read_text()
