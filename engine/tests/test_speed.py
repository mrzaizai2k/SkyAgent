"""Build "fast": fewer waits, no crash on an old picture, folders and follow-ups."""

import asyncio
from unittest.mock import AsyncMock

import pytest

from freefall import instant
from freefall.act.executor import ExecResult
from freefall.brain.loop import other_target
from freefall.config import Config
from freefall.open_links import link_error
from freefall.server import session as session_module
from freefall.server.dispatch import WireSink
from freefall.server.session import Session
from freefall.types import Frame
from test_steer import BUF, CHATS, scenario


@pytest.mark.parametrize(
    "said, opened",
    [
        ("open Fsoft folder in D", "D:\\Fsoft"),
        ("mở thư mục Ảnh ở ổ D", "D:\\Ảnh"),
        ('open "D:\\My Files\\2026"', "D:\\My Files\\2026"),
        ("open drive D", "D:\\"),
        ("open facebook on edge", "Edge https://www.facebook.com"),
        ("search for quy nhon on threads", "https://www.threads.com/search?q=quy%20nhon"),
        ("search cats & dogs on youtube in chrome", "Chrome https://www.youtube.com/results?search_query=cats%20%26%20dogs"),
    ],
)
def test_plain_opens_need_no_model(said, opened):
    found = instant.match(said, platform="windows")
    assert (found.kind, found.text) == ("open", opened)
    assert instant.plan(found, 100, 100)[0].startswith("open ")


@pytest.mark.parametrize("said", ["open facebook on edge and say hi", "search for quy nhon post here", "open telegram and say hi"])
def test_real_tasks_still_go_to_the_model(said):
    assert instant.match(said, platform="windows") is None


def test_only_plain_folder_paths_pass():
    assert link_error("D:\\Fsoft") is None
    for bad in ("D:\\..\\x", "\\\\pc\\share:x", "file:///c:/x", "ms-settings:about", "D:\\a|b"):
        assert link_error(bad) or not bad[1:2] == ":", bad


def picture(s, seq, front, at=None):
    f = Frame(BUF.getvalue(), 200, 100, s.clock.now() if at is None else at, seq=seq)
    f.meta["foreground"] = front
    return s.ring.push(f)


def test_keys_use_the_newest_picture_of_the_same_window():
    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        try:
            sink = WireSink(s)
            old = picture(s, 1, [1, [0, 0, 200, 100]])
            new = picture(s, 2, [1, [0, 0, 200, 100]])
            assert await sink.latest_of(old) is new
            picture(s, 3, [3, [0, 0, 200, 100]])  # another window, same place
            assert await sink.latest_of(old) is old
            s.allowed_t = s.clock.now()  # the user said yes: the app put the window back
            await asyncio.sleep(0.01)
            back = picture(s, 4, [4, [0, 0, 200, 100]])
            assert await sink.latest_of(old) is back
        finally:
            await s.close()

    asyncio.run(run())


def test_an_old_picture_means_a_new_plan_not_the_end(monkeypatch):
    from freefall.server.dispatch import SessionBrain

    async def retry(self, frame):
        self._refused_turn = True
        self.interrupt("target missed")
        self.retried = True

    monkeypatch.setattr(SessionBrain, "_retry_miss", retry)
    import test_steer

    async def refuse(self, cmd, frame):
        return ExecResult(cmd, error="no_frame_mapping")

    monkeypatch.setattr(test_steer.Pc, "execute", refuse)
    b, _, _ = scenario(monkeypatch, ['type "hi"', "press tab"], {})
    assert b.retried and not b.killswitch.stopped


def test_wait_ends_when_the_screen_rests(monkeypatch):
    b, _, _ = scenario(monkeypatch, ["wait 5000"], {})
    t = b.timings[-1]
    assert t.dispatched_t - t.line_done_t < 1.5


def test_a_chat_in_the_list_of_a_new_window_proves_nothing(monkeypatch):
    import test_steer

    show = test_steer.Pc.show

    def moved(self, names):
        show(self, names)
        self.s.ring.newest().meta["foreground"] = [self.seq, [0, 0, 200, 100]]

    monkeypatch.setattr(test_steer.Pc, "show", moved)
    screens = {'open "Telegram"': [*CHATS, ("AXWindow", "Telegram")]}
    _, _, looks = scenario(monkeypatch, ['open "Telegram"', 'expect "Telegram"'], screens, start=[("AXCell", "x")])
    assert looks == []
    _, _, looks = scenario(monkeypatch, ['open "Telegram"', 'expect "Saved Messages"'], screens, start=[("AXCell", "x")])
    assert looks


def test_dexter_never_clicks_a_different_name():
    button = {"role": "AXButton", "title": "Search the taskbar"}
    assert other_target('Click "Messenger"', button)
    assert not other_target('Click the "Search" box', button)
    assert not other_target("Click the dots beside the message", button)


def test_follow_ups_outlive_a_connection(monkeypatch):
    monkeypatch.setenv("SKYAGENT_CONFIG", "/nowhere/config.json")
    monkeypatch.setattr(session_module, "_OWNER_HISTORY", [])

    async def run():
        first, second, stranger = (Session(Config(provider="fake", decider="fake"), AsyncMock()) for _ in range(3))
        first.owner = second.owner = True
        t = first.tasks.add("edit the last message to Mom")
        first.user_tasks.add(t.id)
        first.remember(t, "went to Zalo")
        assert second.history == [("edit the last message to Mom", "went to Zalo", True)]
        assert stranger.history == []
        for s in (first, second, stranger):
            await s.close()

    asyncio.run(run())


# ------------------------------------------------------- names, checks, sending
def rows(*els):
    from freefall.elements import parse_table

    out = [dict(n=i, x=10, y=10 * i, w=50, h=8) | el for i, el in enumerate(els, 1)]
    return parse_table(dict(table="t", frame_seq=1, frame=[1000, 1000], elements=out))


def test_a_message_goes_out_unasked_only_to_the_chat_the_user_named():
    from freefall.server.steer import named_by_user, place_of

    assert named_by_user("tào lao", "say hi in tao lao group")
    assert named_by_user("saved messages", "say hi to myself")
    assert not named_by_user("2. sach noi", "say hi to myself")
    assert not named_by_user("telegram", "say hi to mom")
    assert not named_by_user("message", "message mom hi")
    assert place_of("FA AI chat open, name at the top") == "fa ai"


def test_the_page_wins_over_a_bookmark_and_a_vain_press_is_not_repeated():
    from freefall.server.steer import find_named

    bookmark = dict(role="button", title="Tào Lao", x=486, y=90)
    chat = dict(role="link", title="Tào Lao, 14:02 hi", x=50, y=400)
    page = dict(role="document", title="Messenger", x=0, y=130, w=1000, h=800)
    assert find_named(rows(bookmark, page, chat), "Tào Lao") == (3, 1)
    two = rows(dict(role="button", title="Go", x=10, y=10), dict(role="button", title="Go", x=500, y=10))
    assert find_named(two, "Go") == (None, 2)
    assert find_named(two, "Go", frozenset({(10, 10)})) == (2, 1)
    label = dict(role="text", title="Choose your mode")
    assert find_named(rows(label, dict(role="combobox", title="Choose your mode", y=300)), "Choose your mode") == (2, 1)


def test_window_titles_and_chosen_items_say_what_is_open():
    from freefall.server.steer import message_box, open_now

    t = rows(
        dict(role="window", title="Mom | Messenger"), dict(role="row", title="Dad"),
        dict(role="row", title="FA AI", selected=True), dict(role="combobox", title="Mode", value="Dark"),
        dict(role="field", title="Search"), dict(role="field", title="Tin nhắn"),
    )
    assert open_now(t) == {"mom | messenger", "fa ai", "dark"}
    assert open_now(t, titles_only=True) == {"mom | messenger"}
    assert message_box(t)["title"] == "Tin nhắn"


def test_names_of_a_moving_page_still_count_but_never_another_windows():
    from freefall.elements import ElementStore

    async def run():
        store = ElementStore()
        store.exact = True
        t = rows(dict(role="button", title="Go"))
        t.frame_seq = 7
        store.put(t)
        assert await store.wait_for(9, 1000, 1000, 0.01) is None
        assert await store.wait_for(9, 1000, 1000, 0.01, since=5) is t
        assert await store.wait_for(9, 1000, 1000, 0.01, since=8) is None

    asyncio.run(run())


def test_long_waits_and_the_windows_theme():
    from freefall.commands import Command, parse_line

    c = parse_line('expect "summary" 60', width=100, height=100)
    assert isinstance(c, Command) and c.args == {"text": "summary", "s": 60}
    for said in ("change windows theme to light", "switch the pc to light mode"):
        assert instant.match(said, platform="windows").text == "Windows light mode"
    for said in ("chaneg window background to light version", "revert the theme", "open tele and change theme to light"):
        assert (m := instant.match(said, platform="windows")) is None or "mode" not in m.text


def test_a_chat_is_open_when_its_name_stands_at_the_top_too():
    from freefall.server.steer import in_header

    row = dict(role="row", title="Mom", x=20, y=400)
    assert in_header(rows(row, dict(role="text", title="Mom", x=500, y=20)), "mom", (20, 400, "Mom"), 1000)
    for other in (dict(role="text", title="Mom", x=30, y=430), dict(role="text", title="Dad", x=500, y=20)):
        assert not in_header(rows(row, other), "mom", (20, 400, "Mom"), 1000)
