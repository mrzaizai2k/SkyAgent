"""What the user said for one task, phrase by phrase, in order.

A phrase added while the task runs waits for the ones before it when it plainly
adds something ("and then open ..."). A correction, or words that could be one,
stop the steps that are running, and even then nothing is dropped by itself: the
planner says which phrase it replaces, or that it was not said to SkyAgent.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from dataclasses import dataclass

_FILLER = r"(?:(?:uh+|um+|hm+|er+|oh|ah|okay|ok|so|well|ờ|à|ừ|ơ)[\s,.…]+)*"
_CORRECTION = re.compile(
    rf"^{_FILLER}(?:no|nope|wait|hold on|cancel|never ?mind|actually|not that|"
    r"không|khoan|thôi|đừng|dừng lại|nhầm)\b|"
    rf"^{_FILLER}(?:stop|dừng)\s*[.!,]*$",
    re.I,
)
# A change of mind can also come later in the sentence.
_CHANGE = re.compile(
    r"\b(?:i mean|i meant|instead|rather than|not that|no wait|"
    r"ý (?:tôi|mình|em|anh) là|thay vì|thay vào đó|đổi lại|không phải|à không|khoan|nhầm)\b",
    re.I,
)
# The same command words as VERB in app/ui/hear.js.
_ADDS = re.compile(
    r"^(?:[\s,.…!?]*(?:uh+|um+|hm+|er+|oh|ah|ok|okay|so|well|now|please|and|then|also|ờ|à|ừ|ơ|rồi|và|sau đó|"
    r"(?:can|could|would|will) you|i (?:want|need) (?:you )?to|you should|hãy|giúp (?:tôi|mình|em|anh))\b)*[\s,.…!?]*"
    r"(?:open|mở|launch|search|look up|find|tìm|close|đóng|tắt|bật|turn|play|phát|pause|stop|click|bấm|nhấn|press|"
    r"type|gõ|write|viết|send|gửi|nhắn|reply|trả lời|say|text|message|call|gọi|copy|paste|move|delete|xóa|xoá|remove|"
    r"create|tạo|make|add|thêm|scroll|cuộn|go|vào|show|check|xem|read|đọc|download|tải|upload|save|lưu|change|đổi|set|"
    r"switch|chuyển|rename|import|zoom|comment|like (?:this|that|it|the|his|her)|share|split|cut|bình luận|chia|cắt|duplicate|undo|redo|select|chọn|drag|resize|rotate|put|sửa)\b",
    re.I,
)
SAME = re.compile(r"\b(?:same|repeat(?:s|ed)?|already|duplicate|again)\b", re.I)
NOT_FOR_ME = re.compile(r"\bnot (?:for|to) (?:me|skyagent)\b", re.I)
MARK = {"done": "done", "now": "DOING NOW", "waiting": "waiting", "skipped": "skipped", "ignored": "not for you"}


def is_correction(text: str) -> bool:
    return bool(_CORRECTION.match(text.strip()))


def adds(text: str) -> bool:
    """One more thing to do, after the others. Anything else may change them."""
    return bool(_ADDS.match(text.strip())) and not is_correction(text) and not _CHANGE.search(text)


def overheard(text: str, n: int) -> str:
    return (
        f"The microphone is always on, so {text!r} may have been said to somebody else. Decide first. If it asks "
        "for anything, also indirectly or with misheard words, do it: that is the normal case. Only if it asks you "
        f'for nothing (small talk, a remark, talk with other people), write skip {n} "not for me" and nothing else.'
    )


@dataclass
class Phrase:
    text: str
    state: str = "waiting"  # waiting, now, done, skipped, ignored
    sure: bool = False  # the user clicked it: it is meant for SkyAgent
    maybe: bool = False  # overheard with no task running: it may be for nobody


class Phrases:
    def __init__(self, first: str = "", done: Sequence[str] = (), maybe: bool = False):
        """done: what the bar already did while the user was still speaking."""
        self.items = [*(Phrase(text, "done") for text in done), Phrase(first, "now", maybe=maybe)]

    def add(self, text: str) -> int:
        again = any(p.state == "ignored" and p.text == text for p in self.items)
        self.items = [p for p in self.items if not (p.state == "ignored" and p.text == text)] if again else self.items
        self.items.append(Phrase(text, sure=again))
        return len(self.items)

    @property
    def many(self) -> bool:
        return len(self.items) > 1

    def waiting(self) -> list[int]:
        return [n for n, p in enumerate(self.items, 1) if p.state == "waiting"]

    def start(self, n: int) -> str | None:
        """`part 3`: the ones before are finished. Why not, or None."""
        if not 1 <= n <= len(self.items):
            return f"there is no part {n}"
        if self.items[n - 1].state == "now":
            return None
        if self.items[n - 1].state in ("done", "skipped", "ignored"):
            return f"part {n} is already {self.items[n - 1].state}"
        if left := [i for i in self.waiting() if i < n]:
            return f"part {left[0]} ({self.items[left[0] - 1].text!r}) comes first and is not done"
        for p in self.items[: n - 1]:
            if p.state == "now":
                p.state = "done"
        self.items[n - 1].state = "now"
        return None

    def skip(self, n: int, reason: str = "") -> str | None:
        if not 1 <= n <= len(self.items):
            return f"there is no part {n}"
        if self.items[n - 1].state == "done":
            return f"part {n} is already done"
        if NOT_FOR_ME.search(reason):
            if not self.items[n - 1].maybe and (n == 1 or self.items[n - 1].state == "now"):
                return f"part {n} is what you are doing"
            if self.items[n - 1].sure:
                return f"the user clicked part {n}: it is meant for you"
            self.items[n - 1].state = "ignored"
            return None
        if n == len(self.items) and (n == 1 or not SAME.search(reason)):
            return "that is the last thing the user said, so nothing replaced it"
        self.items[n - 1].state = "skipped"
        return None

    def finish(self) -> None:
        for p in self.items:
            if p.state == "now":
                p.state = "done"

    def prompt(self) -> str:
        """The task as the planner, the checks and the judge read it."""
        if not self.many:
            return self.items[0].text
        return "The user said, in this order:\n" + "\n".join(
            f"part {n} [{MARK[p.state]}]: {p.text}" for n, p in enumerate(self.items, 1)
        )

    def rows(self) -> list[dict[str, str]]:
        return [{"t": p.text[:120], "s": p.state} for p in self.items[-8:]]
