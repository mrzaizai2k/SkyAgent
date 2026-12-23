"""Did the last step work? Answered from Windows' names and from OCR.

Both only ever say yes. No answer means the model looks, as before.
A test: SKYAGENT_FAST_CHECK=0 turns it off, SKYAGENT_SAFETY=0 turns the model's
safety look off (deleting and paying still ask).
"""

from __future__ import annotations

import asyncio
import os
import re
from difflib import SequenceMatcher
from io import BytesIO

from PIL import Image, ImageChops

from ..commands import element_name
from ..elements import TEXT_FIELDS
from .ocr import READER, changed_box

LONG = 12  # letters: from here on OCR may get a few of them wrong
LIKE = 0.85
LOOSE = 0.7
SENT = 0.75  # the draft must have left the box too
PANELS = 3
STRIP_SCALE = 3
HEAD = 48  # pixels below the edge of a new panel: its title, not a row further down
MOVED = 20
EDGE = 6  # shades: a dark panel on a dark page
PANEL_W = 160
_LISTED = {"link", "row", "cell", "menuitem", "AXLink", "AXRow", "AXCell", "AXMenuItem", *TEXT_FIELDS}
_WRITE = re.compile(r"\b(message|reply|comment|write|viết|nhắn|tin nhắn|trả lời|bình luận)\b", re.I)
_CLOSES = re.compile(r"\b(close|đóng)\b", re.I)


def fast_on() -> bool:
    return os.environ.get("SKYAGENT_FAST_CHECK", "0") == "1"


def safety_off() -> bool:
    return os.environ.get("SKYAGENT_SAFETY", "1") == "0"


def _name(el) -> str:
    return " ".join(element_name(el).casefold().split())


def opened(table, place: str, before: set[str], *, clicked: bool = True, tapped: str = "") -> str | None:
    """What shows that the place is open: its own message box or close button,
    or its title on a panel that just appeared. Rows, links and results never
    count: a listed chat is not open."""
    if table is None or len(place) < 3:
        return None
    whole = re.compile(rf"(?<!\w){re.escape(place)}(?!\w)")
    els = [(el, _name(el)) for el in table.elements.values()]
    boxes = [n for el, n in els if el["role"] in TEXT_FIELDS and el.get("enabled") is not False and _WRITE.search(n)]
    for el, name in els:
        if name == place or not whole.search(name):
            continue
        if el["role"] in TEXT_FIELDS and el.get("enabled") is not False:
            # There before: open already. Certain when it is the only such box, or the one just clicked.
            if name not in before or boxes == [name] or tapped == name:
                return name
        elif el["role"] in ("button", "AXButton") and _CLOSES.search(name) and name not in before:
            return name
    if clicked:
        new = [(el, n) for el, n in els if n and n not in before and el["role"] not in ("window", "document", "AXWindow")]
        for el, name in new:
            if name == place and el["role"] not in _LISTED and len(new) >= 3 and not any(
                other["y"] < el["y"] - 4 and other["x"] < el["x"] + PANEL_W and el["x"] < other["x"] + other["w"] + PANEL_W
                for other, _ in new
            ):
                return name
    return None


def gone(table, text: str, before: set[str]) -> bool:
    """A box or message Windows named before the step and names no more."""
    if table is None or table.truncated or len(text) < 3 or len(table) < 3:
        return False
    return any(text in name for name in before) and not any(
        text in _name(el) or text in " ".join(str(el.get("value") or "").casefold().split()) for el in table.elements.values()
    )


def _letters(text: str) -> str:
    from .steer import _plain

    return "".join(_plain(text))


def same_text(want: str, read: str, like: float = LIKE) -> bool:
    a, b = _letters(want), _letters(read)
    if len(a) < 2:
        return False
    return a == b or (len(a) >= LONG and SequenceMatcher(None, a, b, autojunk=False).ratio() >= like)


def _edges(im) -> dict[int, list[tuple[int, int]]]:
    """Rows where the shade changes along a long level line: the edges of panels."""
    up = im.crop((0, 0, im.width, im.height - 2))
    down = im.crop((0, 2, im.width, im.height))
    rows, w = ImageChops.difference(up, down).point(lambda v: 1 if v > EDGE else 0).tobytes(), im.width
    out = {}
    for y in range(im.height - 2):
        x, runs = 0, []
        for run in rows[y * w:(y + 1) * w].split(b"\0"):
            if len(run) >= PANEL_W:
                runs.append((x, x + len(run)))
            x += len(run) + 1
        if runs:
            out[y] = runs
    return out


def new_panels(before: bytes, after: bytes) -> list[tuple[int, int, int]]:
    """(left, right, top) of the panels that were not there before: the
    topmost new edge in its columns. A message or a row further down is not one."""
    a, b = (Image.open(BytesIO(j)).convert("L") for j in (before, after))
    if a.size != b.size:
        return []
    old, out = _edges(a), []

    def was_there(y, l, r):
        return any(min(r, r2) - max(l, l2) > (r - l) * 0.6 for d in range(-3, 4) for l2, r2 in old.get(y + d, ()))

    for y, runs in _edges(b).items():
        for l, r in runs:
            if not was_there(y, l, r) and not any(min(r, r2) > max(l, l2) for l2, r2, _ in out):
                out.append((l, r, y))
    return out


async def ocr_shows(want: str, before, after, *, sent: bool) -> bool:
    """`sent`: the text left the message box and stands elsewhere now.
    Otherwise the name is the title of a panel or page that just appeared."""
    if sent:
        return await _left_the_box(want, before, after)
    for left, right, top in (await asyncio.to_thread(new_panels, before.jpeg, after.jpeg))[:PANELS]:
        strip = (left, top + 3, right, top + HEAD)
        now = [p for p in await READER.read(after.jpeg, strip, STRIP_SCALE) or () if same_text(want, p[0])]
        if not now:
            continue
        old = await READER.read(before.jpeg, strip, STRIP_SCALE)
        if old is None:
            return False
        if any(not _near(p, [o for o in old if same_text(want, o[0], LOOSE)]) for p in now):
            return True
    return False


def _near(p, others) -> bool:
    return any(abs(p[1] - o[1]) <= MOVED and abs(p[2] - o[2]) <= MOVED for o in others)


async def _left_the_box(want: str, before, after) -> bool:
    if len(_letters(want)) < 2 or (box := await asyncio.to_thread(changed_box, before.jpeg, after.jpeg)) is None:
        return False
    now = await READER.read(after.jpeg, box) or []
    found = [p for p in now if same_text(want, p[0], SENT)]
    if not found:
        return False
    # Read loosely: a draft that is still there must never be missed.
    draft = [p for p in await READER.read(before.jpeg, box) or [] if same_text(want, p[0], LOOSE)]
    if not draft or any(same_text(want, p[0], LOOSE) and _near(p, draft) for p in now):
        return False
    return any(not _near(p, draft) for p in found)
