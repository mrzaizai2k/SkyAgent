"""Checks answered by Windows and OCR, and what still needs the model or the user."""

import asyncio
from io import BytesIO
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from PIL import Image, ImageDraw

from freefall.elements import parse_table
from freefall.safety.gate import Verdict
from freefall.server import fastcheck, ocr, steer
from freefall.server.dispatch import WireGate
from freefall.commands import parse_line
from test_steer import scenario

LIST = [("link", "Nhóm chat: Tào Lao"), ("link", "Tào Lao"), ("link", "Văn Tới")]
TAP = 'tap "Tào Lao"'
LINES = [TAP, 'expect "Tào Lao"', 'type "hi"']


@pytest.fixture
def fast(monkeypatch):
    monkeypatch.setenv("SKYAGENT_FAST_CHECK", "1")


def ran(monkeypatch, after, seen=("no", "the chat list")):
    _, pc, looks = scenario(monkeypatch, LINES, {TAP: [*LIST, *after]} if after else {}, start=LIST, seen=seen)
    return pc.ran, looks


def test_a_new_message_box_shows_the_chat_opened(monkeypatch, fast):
    done, _ = ran(monkeypatch, [("field", "Viết cho Tào Lao")])
    assert [d for d in done if not d.startswith("click")] == [TAP, 'type "hi"']  # its own box is clicked first


def test_a_new_close_button_shows_it_too(monkeypatch, fast):
    done, _ = ran(monkeypatch, [("button", "Đóng đoạn chat Tào Lao")])
    assert done == [TAP, 'type "hi"']


@pytest.mark.parametrize("after", [
    [("link", "Tào Lao 2 tin nhắn mới")],  # a row or a search result
    [("field", "Viết cho Văn Tới")],  # another chat
    [("field", "Viết cho Tào Laoo")],
    [("button", "Gọi cho Tào Lao")],
    [],  # nothing changed
])
def test_anything_else_is_left_to_the_model(monkeypatch, fast, after):
    done, looks = ran(monkeypatch, after)
    assert done == [TAP] and looks == ["Tào Lao"]


def test_a_chat_that_was_open_already_is_open(monkeypatch, fast):
    start = [*LIST, ("field", "Viết cho Tào Lao")]
    _, pc, _ = scenario(monkeypatch, LINES, {TAP: [*start, ("text", "x")]}, start=start)
    assert [d for d in pc.ran if not d.startswith("click")] == [TAP, 'type "hi"']


def test_with_two_chats_open_the_model_looks(monkeypatch, fast):
    start = [*LIST, ("field", "Viết cho Tào Lao"), ("field", "Viết cho Văn Tới")]
    _, pc, looks = scenario(monkeypatch, LINES, {TAP: [*start, ("text", "x")]}, start=start)
    assert pc.ran == [TAP] and looks


def table(*els):
    return parse_table(dict(table="t", frame_seq=1, frame=[1280, 720], elements=[
        dict(n=i, role=r, title=t, x=x, y=y, w=80, h=20) for i, (r, t, x, y) in enumerate(els, 1)]))


PANEL_OF_CHATS = [("text", "Đoạn chat", 1000, 50), ("text", "Tào Lao", 1050, 120), ("link", "Gia Đình", 1050, 170)]


def test_only_the_title_of_a_new_panel_counts():
    before = {"đóng đoạn chat", "messenger"}
    assert fastcheck.opened(table(*PANEL_OF_CHATS), "đoạn chat", before) == "đoạn chat"
    assert fastcheck.opened(table(*PANEL_OF_CHATS), "tào lao", before) is None  # a row in it
    assert fastcheck.opened(table(*PANEL_OF_CHATS), "đoạn chat", before, clicked=False) is None
    assert fastcheck.opened(table(*PANEL_OF_CHATS), "đoạn chat", {"đoạn chat"}) is None


def test_a_dialog_is_gone_when_windows_stops_naming_it():
    ask, rest = "bạn muốn thu hồi tin nhắn này?", [("button", "a", 0, 0), ("button", "b", 0, 40), ("text", "c", 0, 80)]
    assert fastcheck.gone(table(*rest), ask, {ask, "gỡ"})
    assert not fastcheck.gone(table(*rest, ("text", ask, 0, 90)), ask, {ask})
    assert not fastcheck.gone(table(*rest), ask, {"gỡ"})  # never seen: no proof
    assert not fastcheck.gone(None, ask, {ask}) and not fastcheck.gone(table(), ask, {ask})


def test_switched_off_the_model_answers(monkeypatch):
    done, looks = ran(monkeypatch, [("field", "Viết cho Tào Lao")])
    assert done == [TAP] and looks == ["Tào Lao"]


# ------------------------------------------------------------------- OCR
def picture(*texts, panel=None):
    im = Image.new("RGB", (640, 480), "white")
    d = ImageDraw.Draw(im)
    if panel:
        d.rectangle(panel, fill="black")
    for x, y, t in texts:
        d.text((x, y), t, fill="gray")
    b = BytesIO()
    im.save(b, "JPEG", quality=90)
    return SimpleNamespace(jpeg=b.getvalue())


PANEL = (300, 100, 630, 470)
EMPTY, CHAT = picture((20, 20, "x")), picture((20, 20, "x"), panel=PANEL)


def shows(monkeypatch, want, now, old, sent=False):
    async def read(jpeg, box, scale=2):
        rows = now if jpeg == CHAT.jpeg else old
        return None if rows is None else [r for r in rows if box[0] <= r[1] < box[2] and box[1] <= r[2] < box[3]]

    monkeypatch.setattr(ocr.READER, "read", read)
    return asyncio.run(fastcheck.ocr_shows(want, EMPTY, CHAT, sent=sent))


def test_ocr_takes_a_new_title_with_wrong_accents(monkeypatch):
    assert shows(monkeypatch, "tào lao", [("Täo Lao", 320, 115)], [])


@pytest.mark.parametrize("now, old", [
    ([("Tào Lao", 320, 300)], []),  # a row far below the top
    ([("Tào Lao Shop", 320, 115)], []),
    ([("Tào Lao", 320, 115)], [("Tào Lao", 322, 113)]),  # was there before
    ([("Tào Lao", 320, 115)], None),  # the picture before could not be read
    (None, None),
])
def test_ocr_says_nothing_when_it_is_not_clear(monkeypatch, now, old):
    assert not shows(monkeypatch, "tào lao", now, old)


def test_ocr_sent_text_must_have_left_the_box(monkeypatch):
    said, draft = "thừa sức luôn bạn ơi", ("Thua suc luon ban oi", 320, 450)
    assert shows(monkeypatch, said, [("Thda suc luon ban oi", 330, 300)], [draft], sent=True)
    assert not shows(monkeypatch, said, [draft], [draft], sent=True)
    assert not shows(monkeypatch, said, [("Thua suc luon ban oi", 330, 300), draft], [draft], sent=True)


def test_a_reader_that_cannot_start_is_no_answer(monkeypatch):
    r = ocr.Reader()
    monkeypatch.setattr(ocr.asyncio, "create_subprocess_exec", AsyncMock(side_effect=OSError))
    assert asyncio.run(r.read(CHAT.jpeg, (0, 0, 640, 480))) is None and r.broken


# ---------------------------------------------------------------- safety
@pytest.mark.parametrize("line, reason, asks", [
    ("press return", "the focused element is field \"Aa\", where Return may send", False),
    ("press ctrl+v", "risk 1.00 >= 0.6", False),
    ("click 5 5", 'target is button "Delete"', False),
    ("click 5 5", 'target is button "Thanh toán"', True),
    ("press delete", "deletes: delete", False),
    ('type "rm -rf x"', "deletes: typed line", True),
    ("click 5 5", 'target is button "Uninstall"', True),
    ("click 5 5", 'target is row "He said delete the old one please now"', False),
])
def test_only_serious_steps_still_ask(monkeypatch, line, reason, asks):
    monkeypatch.setenv("SKYAGENT_SAFETY", "0")
    asked = []
    s = SimpleNamespace(label=AsyncMock(), telemetry=None, cmd_id="c", clock=SimpleNamespace(now=lambda: 0.0))

    async def request(*a, **k):
        asked.append(k["summary"])
        return False

    s.request = request
    gate = WireGate.__new__(WireGate)
    gate.s, gate.held, gate.judge_provider = s, set(), None
    ok = asyncio.run(gate.ask(parse_line(line, width=100, height=100), Verdict("confirm", reason)))
    assert (bool(asked), ok) == (asks, not asks)


def test_a_tap_on_pay_asks_even_without_a_known_target(monkeypatch):
    monkeypatch.setenv("SKYAGENT_SAFETY", "0")
    s = SimpleNamespace(label=AsyncMock(), telemetry=None, cmd_id="c", request=AsyncMock(return_value=False))
    gate = WireGate.__new__(WireGate)
    gate.s, gate.held, gate.judge_provider = s, set(), None
    cmd = parse_line("click 5 5", width=100, height=100)
    cmd.source = 'tap "Pay now"'
    assert not asyncio.run(gate.ask(cmd, Verdict("confirm", "risk 1.00 >= 0.6")))
    s.request.assert_awaited_once()
    cmd.source = 'tap "Nhóm chat: Tào Lao Bạn đã xóa một tin nhắn 54 phút trước"'
    assert asyncio.run(gate.ask(cmd, Verdict("confirm", "risk 1.00 >= 0.6")))
    s.request.assert_awaited_once()


def test_a_fast_yes_is_graded_without_holding_up_the_task(monkeypatch, fast, tmp_path):
    from freefall.tasklog import TaskLog

    log = TaskLog(tmp_path)
    log.begin("open the chat", "m")
    path = log.path

    async def look(provider, **asked):
        await asyncio.sleep(0.05)
        return "no", "the chat list"

    monkeypatch.setattr(steer, "look", look)

    async def run():
        me = SimpleNamespace(
            gate=SimpleNamespace(judge_provider=object()), task="t", _last_did="tap", telemetry=log,
            clock=SimpleNamespace(now=asyncio.get_running_loop().time), ring=SimpleNamespace(frames=lambda: []),
        )
        me._note_grade = lambda *a, **k: steer.Steering._note_grade(me, *a, **k)
        steer.Steering._grade(me, parse_line('expect "Tào Lao"'), "windows", {"windows": 0.4}, SimpleNamespace(meta={}), me.clock.now())
        log.close()  # the task is over before the model answers
        assert "GRADE" not in path.read_text(encoding="utf-8")
        await asyncio.sleep(0.6)

    asyncio.run(run())
    line = path.read_text(encoding="utf-8").splitlines()[-1]
    assert 'expect "Tào Lao" by windows: windows yes 0.40s, ai no 0.' in line and line.endswith("| the chat list")


NAMES = [
    ("Thu hồi tin nhắn", False), ("Gỡ", False), ("Delete", False), ("Uninstall", True), ("Thanh toán", True), ("Gửi", False),
    ("Nhóm chat: Tào Lao Bạn đã xóa một tin nhắn 54 phút trước", False),
]


@pytest.mark.parametrize("name, asks", NAMES)
@pytest.mark.parametrize("line", ["press #1", "click 15 15", "dexter"])
def test_the_name_of_what_is_pressed_decides(monkeypatch, name, asks, line):
    """Paying and uninstalling ask; deleting is left to the app's own question."""
    monkeypatch.setenv("SKYAGENT_SAFETY", "0")
    table = parse_table(dict(table="t", frame_seq=1, frame=[100, 100], elements=[
        dict(n=1, role="menuitem", title=name, x=10, y=10, w=20, h=20)]))
    known = SimpleNamespace(latest=None if line == "dexter" else table)
    s = SimpleNamespace(
        label=AsyncMock(), telemetry=None, cmd_id="c", elements=known, request=AsyncMock(return_value=False))
    gate = WireGate.__new__(WireGate)
    gate.s, gate.held = s, set()
    gate.judge_provider = object()  # must not be asked
    cmd = parse_line("click 15 15" if line == "dexter" else line, width=100, height=100, elements=table)
    if line == "dexter":
        if len(name.split()) > 6:
            pytest.skip("Dexter gets short instructions")
        cmd.args["asked_for"] = f'Click the "{name}" button'
    assert asyncio.run(gate.ask(cmd, Verdict("confirm", "risk 1.00 >= 0.6"))) is (not asks)
    assert s.request.await_count == (1 if asks else 0)
