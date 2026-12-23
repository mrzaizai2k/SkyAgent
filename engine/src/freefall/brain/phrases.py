"""What the user said for one task, phrase by phrase, in order.

A phrase added while the task runs waits for the ones before it. Only a
correction ("no, ...", "wait, ...") stops the steps that are running, and even
then nothing is dropped by itself: the planner says which phrase it replaces.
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
MARK = {"done": "done", "now": "DOING NOW", "waiting": "waiting", "skipped": "skipped"}


def is_correction(text: str) -> bool:
    return bool(_CORRECTION.match(text.strip()))


@dataclass
class Phrase:
    text: str
    state: str = "waiting"  # waiting, now, done, skipped


class Phrases:
    def __init__(self, first: str = "", done: Sequence[str] = ()):
        """done: what the bar already did while the user was still speaking."""
        self.items = [*(Phrase(text, "done") for text in done), Phrase(first, "now")]

    def add(self, text: str) -> int:
        self.items.append(Phrase(text))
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
        if self.items[n - 1].state in ("done", "skipped"):
            return f"part {n} is already {self.items[n - 1].state}"
        if left := [i for i in self.waiting() if i < n]:
            return f"part {left[0]} ({self.items[left[0] - 1].text!r}) comes first and is not done"
        for p in self.items[: n - 1]:
            if p.state == "now":
                p.state = "done"
        self.items[n - 1].state = "now"
        return None

    def skip(self, n: int) -> str | None:
        if not 1 <= n <= len(self.items):
            return f"there is no part {n}"
        if self.items[n - 1].state == "done":
            return f"part {n} is already done"
        if n == len(self.items):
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
