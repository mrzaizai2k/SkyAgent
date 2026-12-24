"""Background page memory: when the AI looks again, and what a sentence clicks."""

import asyncio
from io import BytesIO
from types import SimpleNamespace

import pytest
from PIL import Image, ImageDraw

from freefall.providers.base import Frame
from freefall.server import pages as P, quick
from freefall.server.pages import Look, Page, Pages, Thing, parse

W, H = 1280, 720


def frame(rows=("Mai", "Tào Lao", "Nam"), extra=None, seq=1, front=(1, [0, 0, W, H])):
    im = Image.new("RGB", (W, H), (30, 30, 30))
    d = ImageDraw.Draw(im)
    for i, r in enumerate(rows):
        d.text((40, 100 + i * 60), r * 3, fill="white")
    if extra:
        d.rectangle(extra, fill=(200, 200, 200))
    out = BytesIO()
    im.save(out, "JPEG", quality=90)
    return Frame(jpeg=out.getvalue(), width=W, height=H, t=0.0, seq=seq, meta={"foreground": list(front)})


def thing(kind, name, x, y, *words):
    return Thing(kind, name, words, x / W, y / H)


CHATS = [thing("chat", "Mai", 60, 106), thing("chat", "Tào Lao", 60, 166), thing("chat", "Nam", 60, 226)]
OTHERS = [
    thing("tab", "Facebook", 300, 10, "facebook tab"), thing("tab", "Lofi - YouTube", 500, 10, "youtube"),
    thing("button", "Messenger", 900, 40, "tin nhắn", "messages"), thing("button", "Gửi", 900, 700, "send"),
    thing("link", "Nhóm", 40, 400, "groups"), thing("button", "Nhóm", 700, 40, "groups"),
]


@pytest.mark.parametrize("said, name", [
    ("open the first chat", "Mai"), ("Open the second chat.", "Tào Lao"), ("okay, open the last chat please", "Nam"),
    ("mở chat thứ hai", "Tào Lao"), ("open chat tao lao", "Tào Lao"), ("open the Tào Lao chat", "Tào Lao"),
    ("change to Facebook", "Facebook"), ("switch back to youtube", "Lofi - YouTube"), ("open messages", "Messenger"),
    ("open the second tab", "Lofi - YouTube"),
])
def test_understood(said, name):
    assert quick.choose(said, CHATS + OTHERS)[0].name == name


@pytest.mark.parametrize("said", [
    "open the fifth chat", "open the second chat and say hi", "send hi to Mai", "click send", "click Gửi", "delete the first chat",
    "open groups", "open Zalo", "I opened the second chat yesterday", "what is 125 times 48", "open", "",
])
def test_left_to_the_planner(said):
    assert quick.choose(said, CHATS + OTHERS)[0] is None


def known(*, rows=("Mai", "Tào Lao", "Nam")):
    pages = Pages()
    pages.keep(Page(Look.of(frame(rows)), CHATS + OTHERS))
    return pages


def test_clicks_only_what_still_looks_the_same():
    pages = known()
    assert quick.answer(pages, "open the second chat", frame())[1:] == (60, 166)
    # The order changed: another chat stands there now.
    assert quick.answer(pages, "open the second chat", frame(("Tào Lao", "Mai", "Nam"))) is None
    # Another window size: nothing is known about it.
    assert quick.answer(pages, "open the second chat", frame(front=(1, [0, 0, W - 200, H]))) is None
    # Much of the page changed: the name is fine, the order is not certain.
    big = (640, 60, 1279, 600)
    assert quick.answer(pages, "open chat tao lao", frame(extra=big)) and quick.answer(pages, "open the second chat", frame(extra=big)) is None


def test_lines_from_the_ai():
    text = "Here:\nchat | Tào Lao | group, nhóm tào lao | 100,50\nbutton | A | B | x | 5,5\nchat | far | | 5000,5\nbad | x | y | 1,1\n"
    got = parse(text, 200, 100)
    assert got[0] == Thing("chat", "Tào Lao", ("group", "nhóm tào lao"), 0.5, 0.5) and len(got) == 2


def watch(monkeypatch, *shown, most="60"):
    """Show pictures one after another; how often the AI was asked."""
    for name, value in (("TICK_S", 0.01), ("REST_S", 0.05), ("GAP_S", 0.0)):
        monkeypatch.setattr(P, name, value)
    monkeypatch.setenv("SKYAGENT_PAGES_LOOKS", most)
    asked = []

    async def ask(picture, cfg):
        asked.append(picture)
        return "chat | Mai | | 10,10"

    async def run():
        box = {"f": None}
        pages = Pages(ask)
        job = asyncio.create_task(pages.follow(SimpleNamespace(ring=SimpleNamespace(newest=lambda: box["f"]), cfg=None)))
        counts = []
        for f in shown:
            box["f"] = f
            await asyncio.sleep(0.35)
            counts.append(len(asked))
        assert not job.done()
        job.cancel()
        return counts

    return asyncio.run(run())


def test_the_ai_looks_only_at_what_is_new(monkeypatch):
    facebook, message, threads = frame(), frame(("Mai", "Tào Lao", "Nam!")), frame((), extra=(0, 0, 800, 700))
    assert watch(monkeypatch, facebook, message, threads, facebook, threads) == [1, 1, 2, 2, 2]


def test_a_limit_for_an_hour(monkeypatch):
    assert watch(monkeypatch, frame(), frame((), extra=(0, 0, 800, 700)), most="1") == [1, 1]


def test_a_playing_video_is_not_a_new_page():
    history = [(0, bytes([1, 0, 0])), *((i, bytes([1, 0, 0])) for i in range(1, 6))]
    moving = Pages.moving(history)
    assert moving == {0} and P.share(bytes([1, 0, 1]), moving) == 0.5
