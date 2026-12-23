"""The bar's microphone: sound in, words out, through Gemini's live transcription.

The bar connects on this computer and sends 16 kHz mono PCM for as long as its
mic is on. Only speech goes on to Gemini, so silence costs nothing and never
ends the session. Gemini's own sessions are short (it ended one after
9 minutes, warning 50 s before): one is opened
when someone speaks and closed after a quiet minute, or at a pause before it
gets too old. The API key stays in this process.
"""

from __future__ import annotations

import asyncio
import base64
import contextlib
import datetime
import hmac
import json
import os
import re
import sys
import time
from collections import deque
from pathlib import Path

import websockets

from .vad import EnergyVAD

PORT = 8767
URL = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
MODEL = "models/gemini-transcribe-live-1"
ORIGINS = ["http://tauri.localhost", "https://tauri.localhost", "tauri://localhost"]
BYTES_S = 32_000
PRE_ROLL = 5  # chunks of about 0.1 s sent from before the first word
MAX_NAMES = 100  # Google: best results up to 100
MAX_WAITING = 300  # chunks kept while the connection is away (30 s)
USD_PER_MIN = 0.0064  # Google's estimate: sound and text together
END = object()


class KeyProblem(RuntimeError):
    """The message is for the user and never holds the key."""


def read_key(path: str | None) -> str:
    try:
        text = Path(path or "").read_text(encoding="utf-8-sig").strip()
    except OSError:
        text = ""
    if not re.fullmatch(r"[\w.\-]{20,200}", text):
        raise KeyProblem("No Gemini key. Put it in gemini-key.txt, then turn the mic on again.")
    return text


def daily_limit_s(path: str | None) -> float:
    try:
        minutes = json.loads(Path(path or "").read_text(encoding="utf-8-sig")).get("speech_minutes", 120)
        return max(0.0, float(minutes)) * 60
    except (OSError, ValueError, TypeError, AttributeError):
        return 120 * 60.0


class Usage:
    """Seconds of sound sent today, kept over restarts."""

    def __init__(self, path: Path, limit_s: float):
        self.path, self.limit_s = path, limit_s
        self.day, self.seconds, self._saved = "", 0.0, 0.0
        self._today()

    def _today(self) -> None:
        day = datetime.date.today().isoformat()
        if day == self.day:
            return
        self.day, self.seconds = day, 0.0
        with contextlib.suppress(OSError, ValueError, TypeError, AttributeError):
            d = json.loads(self.path.read_text())
            if d.get("day") == day:
                self.seconds = float(d["seconds"])
        self._saved = self.seconds

    def add(self, seconds: float) -> None:
        self._today()
        self.seconds += seconds
        if self.seconds - self._saved >= 5:
            self.save()

    def save(self) -> None:
        self._saved = self.seconds
        with contextlib.suppress(OSError):
            self.path.parent.mkdir(parents=True, exist_ok=True)
            self.path.write_text(json.dumps({"day": self.day, "seconds": round(self.seconds, 1)}))

    @property
    def over(self) -> bool:
        self._today()
        return self.seconds >= self.limit_s

    def report(self) -> dict:
        m = self.seconds / 60
        return {"type": "usage", "minutes": round(m, 1), "usd": round(m * USD_PER_MIN, 3), "limit": round(self.limit_s / 60)}


class Relay:
    """One microphone session of the bar."""

    idle_s = 60.0  # quiet this long: the Gemini session is closed
    old_s = 420.0  # from this age it is replaced at the next pause
    max_s = 480.0  # and at this age even while someone speaks
    final_s = 2.0  # wait this long for the last words of a session

    def __init__(self, emit, key: str, usage: Usage, names: list[str], url: str = URL):
        self.emit, self.key, self.usage, self.names, self.url = emit, key, usage, names, url
        # A pause inside a sentence stays inside it; Gemini cuts sentences itself.
        self.vad = EnergyVAD(hangover_ms=800, max_utterance_s=120)
        self.pre: deque[bytes] = deque(maxlen=PRE_ROLL)
        self.queue: asyncio.Queue = asyncio.Queue()
        self.speaking = False
        self.up = None
        self.reader: asyncio.Task | None = None
        self.opened = 0.0
        self.unheard: list[bytes] = []  # sent, and no final words for it yet
        self.settled = asyncio.Event()
        self.settled.set()

    async def hear(self, pcm: bytes) -> None:
        kinds = [e.kind for e in self.vad.feed(pcm, emit_speech=False)]
        if "start" in kinds and not self.speaking:
            self.speaking = True
            await self.emit({"type": "voice", "on": True})
            for chunk in self.pre:
                self.queue.put_nowait(chunk)
            self.pre.clear()
        if self.speaking:
            self.queue.put_nowait(pcm)
        else:
            self.pre.append(pcm)
        if "end" in kinds and self.speaking:
            self.speaking = False
            self.queue.put_nowait(END)
            await self.emit({"type": "voice", "on": False})
        while self.queue.qsize() > MAX_WAITING:
            self.queue.get_nowait()

    async def run(self) -> None:
        try:
            while True:
                try:
                    item = await asyncio.wait_for(self.queue.get(), self.idle_s)
                except asyncio.TimeoutError:
                    await self.close()
                    continue
                if item is END:
                    await self.finish()
                    if self.up is not None and time.monotonic() - self.opened > self.old_s:
                        await self.close()
                    continue
                if self.usage.over:
                    await self.close()
                    await self.emit({"type": "stop", "why": f"The mic is off: today's limit of {self.usage.limit_s / 60:.0f} minutes is used up."})
                    return
                if self.up is not None and time.monotonic() - self.opened > self.max_s:
                    await self.finish()
                    await self.close()
                await self.send(item)
        finally:
            await self.close()
            self.usage.save()

    async def send(self, pcm: bytes) -> None:
        self.unheard.append(pcm)
        del self.unheard[:-MAX_WAITING]
        self.settled.clear()
        if self.up is None or self.reader is None or self.reader.done():
            await self.open()  # sends everything unheard, this chunk too
            return
        try:
            await self._send(pcm)
        except websockets.ConnectionClosed:
            await self.open()

    async def _send(self, pcm: bytes) -> None:
        audio = {"data": base64.b64encode(pcm).decode(), "mimeType": f"audio/pcm;rate={BYTES_S // 2}"}
        await self.up.send(json.dumps({"realtimeInput": {"audio": audio}}))
        self.usage.add(len(pcm) / BYTES_S)

    async def open(self) -> None:
        await self.close(keep=True)
        wait, told = 0.5, False
        while True:
            try:
                self.up = await websockets.connect(
                    self.url, additional_headers={"x-goog-api-key": self.key}, open_timeout=8, close_timeout=0.5
                )
                heard = {"languageCodes": []}
                if self.names:
                    heard["customVocabulary"] = self.names
                await self.up.send(json.dumps({"setup": {
                    "model": MODEL, "generationConfig": {"responseModalities": ["TEXT"]}, "inputAudioTranscription": heard,
                }}))
                await asyncio.wait_for(self.up.recv(), 8)
                self.opened = time.monotonic()
                self.reader = asyncio.create_task(self.read(self.up))
                for pcm in list(self.unheard):
                    await self._send(pcm)
                if told:
                    await self.emit({"type": "state", "state": "ready"})
                return
            except (OSError, asyncio.TimeoutError, websockets.WebSocketException) as exc:
                if refused(exc):
                    raise KeyProblem("Gemini refused the key. Check gemini-key.txt and that billing is on.") from None
                log("Gemini connection", type(exc).__name__)
                if not told:
                    told = True
                    await self.emit({"type": "state", "state": "reconnecting"})
                await self.close(keep=True)
                await asyncio.sleep(wait)
                wait = min(wait * 2, 8)

    async def read(self, up) -> None:
        with contextlib.suppress(websockets.ConnectionClosed):
            async for raw in up:
                m = json.loads(raw)
                if "goAway" in m:
                    self.opened = -1e9  # as old as can be: replaced with the next sound or pause
                c = m.get("serverContent") or {}
                if text := (c.get("interimInputTranscription") or {}).get("text"):
                    await self.emit({"type": "interim", "text": text.strip()})
                if text := (c.get("inputTranscription") or {}).get("text"):
                    self.unheard.clear()
                    self.settled.set()
                    await self.emit({"type": "final", "text": text.strip()})
                    await self.emit(self.usage.report())

    async def finish(self) -> None:
        """The speaker paused: ask for the final words and wait for them a moment."""
        if self.up is None:
            return
        with contextlib.suppress(websockets.ConnectionClosed):
            await self.up.send(json.dumps({"realtimeInput": {"audioStreamEnd": True}}))
        with contextlib.suppress(asyncio.TimeoutError):
            await asyncio.wait_for(self.settled.wait(), self.final_s)
        self.unheard.clear()  # a noise without words
        self.settled.set()
        await self.emit({"type": "quiet"})

    async def close(self, keep: bool = False) -> None:
        if self.reader is not None:
            self.reader.cancel()
            self.reader = None
        if self.up is not None:
            with contextlib.suppress(Exception):
                await self.up.close()
            self.up = None
        if not keep:
            self.unheard.clear()


def refused(exc: BaseException) -> bool:
    status = getattr(getattr(exc, "response", None), "status_code", None)
    reason = str(getattr(getattr(exc, "rcvd", None), "reason", "")).lower()
    return status in (400, 401, 403) or "api key" in reason or "permission" in reason


def log(*parts) -> None:
    print("speech:", *parts, file=sys.stderr, flush=True)


async def serve_bar(ws, token: str, url: str = URL, env=os.environ) -> None:
    async def emit(message: dict) -> None:
        with contextlib.suppress(websockets.ConnectionClosed):
            await ws.send(json.dumps(message, ensure_ascii=False))

    try:
        hello = json.loads(await asyncio.wait_for(ws.recv(), 5))
        given = hello.get("token") if isinstance(hello, dict) else None
        names = hello.get("names", []) if isinstance(hello, dict) else []
    except (ValueError, asyncio.TimeoutError, websockets.ConnectionClosed):
        given, names = None, []
    if not isinstance(given, str) or not hmac.compare_digest(given.encode(), token.encode()):
        await ws.close(1008, "refused")
        return
    names = [n for n in names if isinstance(n, str) and 0 < len(n) <= 60][:MAX_NAMES] if isinstance(names, list) else []
    usage = Usage(Path(env.get("FREEFALL_DATA_DIR", ".")) / "speech-usage.json", daily_limit_s(env.get("SKYAGENT_CONFIG")))
    try:
        relay = Relay(emit, read_key(env.get("SKYAGENT_GEMINI_KEY")), usage, names, url)
    except KeyProblem as exc:
        await emit({"type": "stop", "why": str(exc)})
        return
    await emit({"type": "state", "state": "ready"})
    await emit(usage.report())

    async def listen() -> None:
        async for m in ws:
            if isinstance(m, bytes) and 0 < len(m) <= BYTES_S and len(m) % 2 == 0:
                await relay.hear(m)

    jobs = [asyncio.create_task(listen()), asyncio.create_task(relay.run())]
    try:
        done, _ = await asyncio.wait(jobs, return_when=asyncio.FIRST_COMPLETED)
        for job in done:
            job.result()
    except KeyProblem as exc:
        await emit({"type": "stop", "why": str(exc)})
    except websockets.ConnectionClosed:
        pass
    finally:
        for job in jobs:
            job.cancel()
        await asyncio.gather(*jobs, return_exceptions=True)


async def main() -> None:
    token = os.environ.pop("FREEFALL_OWNER_TOKEN")
    async with websockets.serve(lambda ws: serve_bar(ws, token), "127.0.0.1", PORT, origins=ORIGINS, max_size=1 << 16):
        log("listening on port", PORT)
        await asyncio.Future()


if __name__ == "__main__":
    asyncio.run(main())
