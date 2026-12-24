"""One readable log file per task, on this PC only: what was planned, what ran,
what it was checked against and how long each part took.

No screenshots and no typed text (only its length). Written next to the brain
so a bad run can be read afterwards: logs/2026-12-22_161530_open-zalo.log
"""

from __future__ import annotations

import contextlib
import os
import re
import time
from pathlib import Path

KEEP = 100
_TYPED = re.compile(r'(\btype(?:\s+#\d+)?\s+)"((?:[^"\\]|\\.)*)("?)')


# Phone, card and account numbers.
_NUMBER = re.compile(r"(?<![\w.])\+?(?:\d{8,}|\d{2,4}(?:[.-]\d{3,4}){2,4}|0\d{2,3} \d{3} \d{3,4})(?![\w.])")


def redact(text: str) -> str:
    text = _TYPED.sub(lambda m: f"{m[1]}({len(m[2])} characters)", str(text))
    return _NUMBER.sub("(number)", text)


class TaskLog:
    """Takes the brain's own events (Telemetry's interface) and writes lines."""

    def __init__(self, folder: str | Path):
        self.folder = Path(folder)
        self.path: Path | None = None
        self._start = 0.0
        self._spent = {}
        self._checks = [0, 0]

    def begin(self, title: str, model: str) -> None:
        self.folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        for old in sorted(self.folder.glob("*.log"))[: -KEEP + 1]:
            old.unlink(missing_ok=True)
        slug = re.sub(r"[^\w]+", "-", redact(title).lower()).strip("-")[:40] or "task"
        self.path = self.folder / f"{time.strftime('%Y-%m-%d_%H%M%S')}_{slug}.log"
        self._start = time.monotonic()
        self._spent: dict[str, float] = {}
        self._checks = [0, 0]
        self.line(f"TASK   {title}")
        self.line(f"MODEL  {model}")
        setup = {k: os.environ.get(f"SKYAGENT_{k}") for k in ("FAST_CHECK", "SAFETY")}
        if any(setup.values()):
            self.line("SETUP  " + ", ".join(f"{k.lower()}={v}" for k, v in setup.items()))

    def line(self, text: str) -> None:
        if self.path is None:
            return
        at = time.monotonic() - self._start
        text = redact(text).replace("\r", " ").replace("\n", "\n" + " " * 16)
        try:
            with self.path.open("a", encoding="utf-8") as fh:
                fh.write(f"{at:7.2f}s  {text}\n")
        except OSError:
            self.path = None  # a full disk never stops a task

    def later(self):
        """A writer for this task's file that still works after the task ended."""
        path, start = self.path, self._start
        if path is None:
            return None

        def write(text: str) -> None:
            with contextlib.suppress(OSError), path.open("a", encoding="utf-8") as fh:
                fh.write(f"{time.monotonic() - start:7.2f}s  GRADE  {redact(text)}\n")

        return write

    def _add(self, part: str, s: float) -> None:
        self._spent[part] = self._spent.get(part, 0.0) + s

    def event(self, type_: str, **f) -> None:
        if type_ == "turn":
            self.line(f"LOOK   round {f['turn']}, picture #{f['frame_seq']}, {f['elements']} named items")
        elif type_ == "spent":
            self._add(f["part"], f["s"])
        elif type_ == "turn_done":
            ttft = f.get("ttft_ms")
            self._add("thinking", (ttft or 0) / 1000)
            first = f"{ttft / 1000:.1f}s to first line" if ttft is not None else "no reply"
            self.line(f"PLAN   {first}, tokens {f.get('input_tokens')}/{f.get('output_tokens')}\n{f['text'].strip()}")
        elif type_ == "step":
            took = f.get("took")
            what = f.get("error") or f.get("verdict") or "ok"
            self.line(f"STEP   {f['command']}  -> {what}" + (f"  ({took:.2f}s)" if took is not None else ""))
        elif type_ == "point":
            # Not what it was asked for: the STEP line has that already.
            self.line(
                f"DEXTER {f['status']}: {f['detail']}".rstrip(": ")
                + f"  ({f['steps']} looks, first press {f['first_press_ms'] or 0:.0f} ms)"
            )
        elif type_ == "check":
            text = f["text"]
            if "seen in the picture" in text or "CANCELLED: expected" in text or (text.startswith("safety:")):
                self._checks[0] += 1
            elif "seen in the window" in text or "read by OCR" in text or "says Windows" in text or "-> safe:" in text:
                self._checks[1] += 1
            self.line(f"CHECK  {text}")
        elif type_ == "grade":
            self.line(f"GRADE  {f['text']}")
        elif type_ == "message":
            self.line(f"SAID   part {f['part']}: {f['text']}  ({f.get('how', '')})")
        elif type_ == "task_start":
            if f.get("instant"):
                self.line(f"INSTANT {f['instant']} (no AI)")
        elif type_ == "run_done":
            total = time.monotonic() - self._start
            parts = self._spent | {"the rest": max(0.0, total - sum(self._spent.values()))}
            self.line("TIME   " + ", ".join(f"{k} {v:.1f}s" for k, v in parts.items()))
            # Opening an app or a page is up to the PC and the site, so speed is
            # compared without it.
            opening = self._spent.get("opening", 0.0)
            self.line(f"WORK   {max(0.0, total - opening):.1f}s (opening {opening:.1f}s not counted, {total:.1f}s in all)")
            self.line(f"CHECKS {self._checks[0]} by the AI, {self._checks[1]} by Windows")
            self.line(f"END    {f['status']}: {f.get('error') or f.get('summary') or ''}")
        elif type_ in ("provider_error", "rejected", "turn_retry", "stream_diverged", "repeat_skipped", "done_check"):
            self.line(f"NOTE   {type_}: " + ", ".join(f"{k}={v}" for k, v in f.items()))

    def close(self) -> None:
        self.path = None
