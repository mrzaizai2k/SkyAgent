"""A plain sentence and a page that is known already: which thing to click.

"open the second chat", "open chat Tào Lao", "change to Facebook". Anything
that sends, deletes or pays, asks for two things, or could mean more than one
thing on the page returns None and goes to the planner as before.
"""

from __future__ import annotations

import re

from ..commands import element_name
from .pages import Look, Pages, Thing
from .steer import _plain

LOOSE = 0.6  # a name may be used on a page that scrolled: its own place is compared as well
_FILLER = re.compile(
    r"^(?:(?:okay|ok|please|now|hey|yeah|good|great|cool|no|i mean|can you|could you|just|giúp tôi|làm ơn)[\s,.]+)+"
    r"|(?:[\s,]+(?:please|for me|now|đi|giúp tôi|cho tôi|nhé))+$", re.I,
)
_VERB = re.compile(
    r"^(?:open|click(?: on)?|press|tap(?: on)?|show(?: me)?|go(?: back)? to|(?:switch|change)(?: back)? to|watch|"
    r"mở|bấm(?: vào)?|nhấn(?: vào)?|vào|chuyển(?: sang| qua| về)?)\s+(.+)$", re.I,
)
_MANY = re.compile(r"\b(?:and|then|after|before|but|or|if|rồi|sau đó)\b|[,;:?]", re.I)
_RISKY = re.compile(
    r"\b(?:send|delete|remove|pay|buy|order|post|submit|share|publish|block|report|unfriend|leave|log ?out|sign ?out|"
    r"uninstall|call|like|follow|comment|gửi|xóa|xoá|thanh toán|mua|đặt hàng|đăng|chia sẻ|chặn|báo cáo|rời|gọi|thích|bình luận)\b", re.I,
)
_NTH = {
    "first": 0, "1st": 0, "top": 0, "second": 1, "2nd": 1, "third": 2, "3rd": 2, "fourth": 3, "4th": 3, "fifth": 4, "5th": 4,
    "last": -1, "đầu tiên": 0, "thứ nhất": 0, "đầu": 0, "thứ hai": 1, "thứ 2": 1, "thứ ba": 2, "thứ 3": 2, "thứ tư": 3,
    "thứ 4": 3, "thứ năm": 4, "thứ 5": 4, "cuối": -1, "cuối cùng": -1,
}
_KINDS = {
    "chat": "chat", "conversation": "chat", "message": "chat", "đoạn chat": "chat", "tin nhắn": "chat", "cuộc trò chuyện": "chat",
    "tab": "tab", "link": "link", "result": "link", "liên kết": "link", "video": "video", "post": "post", "bài viết": "post", "bài": "post",
}
_nth, _kinds = ("|".join(sorted(map(re.escape, d), key=len, reverse=True)) for d in (_NTH, _KINDS))
_ORDER_EN = re.compile(rf"^(?:the\s+|my\s+)?({_nth})\s+({_kinds})$", re.I)
_ORDER_VI = re.compile(rf"^({_kinds})\s+({_nth})$", re.I)
_CHAT = re.compile(r"^(?:the\s+|my\s+)?(?:(?:group\s+)?(?:chat|conversation)(?:\s+(?:with|of|named|called))?|đoạn chat(?:\s+với)?)\s+(.+)$", re.I)
_CHAT_END = re.compile(r"^(?:the\s+)?(.+?)\s+(?:group\s+)?(?:chat|conversation)$", re.I)
_TAB_END = re.compile(r"^(?:the\s+)?(.+?)\s+(?:tab|page|website|site)$|^(?:tab|trang)\s+(.+)$", re.I)
_SOME_CHAT = re.compile(r"^(?:the|that|this)\s+(?:chat|conversation|message|link)$", re.I)
_SWITCH = re.compile(r"^(?:switch|change|go|chuyển)\b", re.I)


def by_order(text: str) -> bool:
    """\"open the second chat\", "open the chat": never the name of an app."""
    m = _VERB.match(_bare(text))
    return bool(m and (_ORDER_EN.match(m[1]) or _ORDER_VI.match(m[1]) or _SOME_CHAT.match(m[1])))


def _bare(text: str) -> str:
    said = " ".join(text.split()).strip(" .!")
    while (shorter := _FILLER.sub("", said).strip(" .!")) != said:
        said = shorter
    return said


def tab_named(text: str) -> str:
    """"go back to the Gemini Live page": the tab's name, or ""."""
    said = _bare(text)
    m = _VERB.match(said)
    if not m or len(said) > 80 or _MANY.search(said) or _ORDER_EN.match(m[1]) or _ORDER_VI.match(m[1]):
        return ""
    if c := _TAB_END.match(m[1]):
        return re.sub(r"^my\s+", "", c[1] or c[2], flags=re.I)
    return re.sub(r"^(?:the|my)\s+", "", m[1], flags=re.I) if _SWITCH.match(said) else ""


def _one(things: list[Thing], said: str) -> Thing | None:
    """The only thing called that. Its own name counts before other words for it."""
    want = _plain(said)
    if not want or len("".join(want)) < 2:
        return None
    for names in (lambda t: (t.name,), lambda t: t.words):
        found = [t for t in things if any(_plain(n) == want for n in names(t))]
        if found:
            return found[0] if len(found) == 1 else None
    return None


def choose(text: str, things: list[Thing]) -> tuple[Thing | None, list[Thing]]:
    """(the thing meant, the rows its place in the order depends on)."""
    said = _bare(text)
    m = _VERB.match(said)
    if not m or len(said) > 80 or _MANY.search(said):
        return None, []
    what = m[1]
    order = _ORDER_EN.match(what)
    n, kind = (order[1], order[2]) if order else (None, None)
    if not order and (order := _ORDER_VI.match(what)):
        n, kind = order[2], order[1]
    if order:
        kind = _KINDS[kind.lower()]
        rows = sorted((t for t in things if t.kind == kind), key=lambda t: t.x if kind == "tab" else t.y)
        i = _NTH[n.lower()]
        if not rows or i >= len(rows):
            return None, []
        return rows[i], rows if i < 0 else rows[:i]
    if _RISKY.search(what):
        return None, []
    chats, tabs = [t for t in things if t.kind == "chat"], [t for t in things if t.kind == "tab"]
    if c := (_CHAT.match(what) or _CHAT_END.match(what)):
        return _one(chats, c[1]), []
    if c := _TAB_END.match(what):
        return _one(tabs, c[1] or c[2]), []
    if re.match(r"(?:switch|change|go|chuyển)", said, re.I) and (t := _one(tabs, what)):
        return t, []
    found = _one([t for t in things if t.kind != "field"], re.sub(r"^(?:the|my)\s+", "", what, flags=re.I))
    if found is not None and _RISKY.search(" ".join((found.name, *found.words))):
        return None, []
    return found, []


def exact(table, thing: Thing, x: int, y: int, height: int) -> tuple[int, int] | None:
    """The middle of what Windows itself names so, on the same line of the
    page. None: Windows has no such name, or has it only somewhere else."""
    want = " ".join(_plain(thing.name))
    near = [
        el for el in (table.elements.values() if table else ())
        if el["role"] not in ("window", "document") and el["h"] < height * 0.25
        and re.search(rf"(?<!\w){re.escape(want)}(?!\w)", " ".join(_plain(element_name(el))))
        and el["y"] - 12 <= y <= el["y"] + el["h"] + 12
    ]
    if not want or not near:
        return None
    el = min(near, key=lambda el: (abs(el["x"] + el["w"] // 2 - x), el["w"] * el["h"]))
    return el["x"] + el["w"] // 2, el["y"] + el["h"] // 2


def answer(pages: Pages, text: str, frame) -> tuple[Thing, int, int] | None:
    """What to click in this picture, or None when it is not certain."""
    if frame is None or not pages.pages:
        return None
    now = Look.of(frame)
    if now is None:
        return None
    left, top, right, bottom = now.box
    # A tab opened a moment ago may be known from another page only.
    for page in pages.like(now, LOOSE):
        thing, before = choose(text, page.things)
        # "The second chat": the rows above it have to be the same as well.
        if thing is not None and all(page.look.still_there(now, t.x, t.y) for t in (thing, *before)):
            return thing, round(left + thing.x * (right - left)), round(top + thing.y * (bottom - top))
    return None
