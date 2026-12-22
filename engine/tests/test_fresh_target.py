"""A target is refused only when it really changed, and a refusal costs no wait."""

import asyncio
from io import BytesIO
from unittest.mock import AsyncMock

import pytest
from PIL import Image, ImageDraw

from freefall.commands import parse_line
from freefall.config import Config
from freefall.server.dispatch import stale
from freefall.server.session import Session
from freefall.types import Frame

FRONT = [1, [0, 0, 400, 300]]


def picture(seq, *, label="OK", back=(240, 240, 240), quality=85, front=FRONT, far=None):
    im = Image.new("RGB", (400, 300), "white")
    d = ImageDraw.Draw(im)
    d.rectangle((90, 80, 170, 110), fill=back)
    d.text((120, 90), label, fill="black")
    if far:
        d.rectangle((300, 200, 390, 290), fill=far)
    buf = BytesIO()
    im.save(buf, "JPEG", quality=quality)
    f = Frame(buf.getvalue(), 400, 300, float(seq), seq=seq)
    f.meta["foreground"] = front
    return f


CLICK = parse_line("click 126 95", width=400, height=300)


@pytest.mark.parametrize(
    "new",
    [
        dict(quality=80),  # compression noise
        dict(back=(225, 235, 245)),  # a highlight under the pointer
        dict(far="red"),  # something changed elsewhere
    ],
)
def test_the_same_target_is_clicked(new):
    assert not stale(CLICK, picture(1), picture(5, **new), 5.0)


@pytest.mark.parametrize(
    "new",
    [
        dict(label="Delete all"),
        dict(back=(200, 30, 30)),
        dict(back=(255, 255, 255), label=""),  # the button is gone
        dict(quality=80, front=[4, [0, 0, 400, 300]]),  # another window
    ],
)
def test_a_changed_target_is_refused(new):
    assert stale(CLICK, picture(1), picture(5, **new), 5.0)


def test_nothing_sent_means_nothing_to_wait_for():
    async def run():
        s = Session(Config(provider="fake", decider="fake"), AsyncMock())
        try:
            b = s.brain()
            b.cfg.dry_run = False
            s.ring.push(Frame(picture(1).jpeg, 400, 300, s.clock.now() - 1, seq=1))
            b._last_dispatch_t = s.clock.now()
            t = s.clock.now()
            b._nothing_sent = True
            assert not await b._settle()
            quick = s.clock.now() - t
            b._nothing_sent = False
            t = s.clock.now()
            await b._settle()
            return quick, s.clock.now() - t
        finally:
            await s.close()

    quick, waited = asyncio.run(run())
    assert quick < 0.5 < waited
