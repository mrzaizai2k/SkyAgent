"""One readable log file per task, on this PC only: what was planned, what ran,
what it was checked against and how long each part took.

No screenshots and no typed text (only its length). Written next to the brain
so a bad run can be read afterwards: logs/2026-12-22_161530_open-zalo.log
"""

from __future__ import annotations

import re
import time
from pathlib import Path

KEEP = 100
_TYPED = re.compile(r'(\btype(?:\s+#\d+)?\s+)"((?:[^"\\]|\\.)*)("?)')


def redact(text: str) -> str:
    return _TYPED.sub(lambda m: f"{m[1]}({len(m[2])} characters)", str(text))


class TaskLog:
    """Takes the brain's own events (Telemetry's interface) and writes lines."""

    def __init__(self, folder: str | Path):
        self.folder = Path(folder)
        self.path: Path | None = None
        self._start = 0.0

    def begin(self, title: str, model: str) -> None:
        self.folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        for old in sorted(self.folder.glob("*.log"))[: -KEEP + 1]:
            old.unlink(missing_ok=True)
        slug = re.sub(r"[^\w]+", "-", title.lower()).strip("-")[:40] or "task"
        self.path = self.folder / f"{time.strftime('%Y-%m-%d_%H%M%S')}_{slug}.log"
        self._start = time.monotonic()
        self.line(f"TASK   {title}")
        self.line(f"MODEL  {model}")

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

    def event(self, type_: str, **f) -> None:
        if type_ == "turn":
            self.line(f"LOOK   round {f['turn']}, picture #{f['frame_seq']}, {f['elements']} named items")
        elif type_ == "turn_done":
            ttft = f.get("ttft_ms")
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
            self.line(f"CHECK  {f['text']}")
        elif type_ == "task_start":
            if f.get("instant"):
                self.line(f"INSTANT {f['instant']} (no AI)")
        elif type_ == "run_done":
            self.line(f"END    {f['status']}: {f.get('error') or f.get('summary') or ''}")
        elif type_ in ("provider_error", "rejected", "turn_retry", "stream_diverged", "repeat_skipped", "done_check"):
            self.line(f"NOTE   {type_}: " + ", ".join(f"{k}={v}" for k, v in f.items()))

    def close(self) -> None:
        self.path = None
