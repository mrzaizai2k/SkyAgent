"""The bar's microphone against a made-up Gemini."""

import asyncio
import contextlib
import json
import struct

import pytest
import websockets

from freefall.audio import live_relay as lr

LOUD, QUIET = struct.pack("<h", 6000) * 1600, b"\0" * 3200
KEY = "k" * 32


class Gemini:
    """Answers every end of speech with how many loud chunks it got."""

    def __init__(self):
        self.sessions, self.chunks, self.ends, self.drop_at, self.leave_at = 0, [], 0, None, None

    async def __call__(self, ws):
        assert ws.request.headers["x-goog-api-key"] == KEY
        self.sessions += 1
        await ws.recv()
        await ws.send(json.dumps({"setupComplete": {}}).encode())
        n = 0
        async for m in ws:
            m = json.loads(m)["realtimeInput"]
            if "audio" in m:
                self.chunks.append(m["audio"]["data"])
                n += 1
                if self.drop_at == n:
                    self.drop_at = None
                    await ws.close(1011)
                    return
                if self.leave_at == n:
                    self.leave_at = None
                    await ws.send(json.dumps({"goAway": {"timeLeft": "50s"}}))
                await ws.send(json.dumps({"serverContent": {"interimInputTranscription": {"text": f" {n}"}}}))
            else:
                self.ends += 1
                await ws.send(json.dumps({"serverContent": {"inputTranscription": {"text": f"heard {n}"}}}))
                n = 0


@contextlib.asynccontextmanager
async def bar(tmp_path, limit=120, key=KEY, token="t" * 32, **times):
    (tmp_path / "key").write_text(key)
    (tmp_path / "config.json").write_text(json.dumps({"speech_minutes": limit}))
    env = {"FREEFALL_DATA_DIR": str(tmp_path), "SKYAGENT_CONFIG": str(tmp_path / "config.json"), "SKYAGENT_GEMINI_KEY": str(tmp_path / "key")}
    gemini = Gemini()
    old = {k: getattr(lr.Relay, k) for k in times}
    for k, v in times.items():
        setattr(lr.Relay, k, v)
    try:
        async with websockets.serve(gemini, "127.0.0.1", 0) as up:
            url = f"ws://127.0.0.1:{up.sockets[0].getsockname()[1]}"
            async with websockets.serve(lambda ws: lr.serve_bar(ws, "t" * 32, url, env), "127.0.0.1", 0) as down:
                async with websockets.connect(f"ws://127.0.0.1:{down.sockets[0].getsockname()[1]}") as ws:
                    await ws.send(json.dumps({"token": token, "names": ["Zalo"]}))
                    yield ws, gemini
    finally:
        for k, v in old.items():
            setattr(lr.Relay, k, v)


async def say(ws, loud, quiet=9):
    for chunk in [LOUD] * loud + [QUIET] * quiet:
        await ws.send(chunk)


async def until(ws, kind):
    seen = []
    async with asyncio.timeout(5):
        while True:
            m = json.loads(await ws.recv())
            seen.append(m)
            if m["type"] == kind:
                return m, seen


def test_silence_sends_nothing_and_the_mic_stays_on(tmp_path):
    async def go():
        async with bar(tmp_path) as (ws, gemini):
            await say(ws, 0, 600)  # a minute
            await say(ws, 5)
            m, seen = await until(ws, "final")
            assert gemini.sessions == 1 and m["text"].startswith("heard")
            assert len(gemini.chunks) <= 5 + lr.PRE_ROLL + 9
            assert not [s for s in seen if s["type"] == "stop"]

    asyncio.run(go())


def test_an_old_session_is_replaced_and_every_sentence_comes_once(tmp_path):
    async def go():
        async with bar(tmp_path, old_s=0.0) as (ws, gemini):
            for _ in range(3):
                await say(ws, 5)
                await until(ws, "final")
                await until(ws, "quiet")
            assert gemini.sessions == 3 and gemini.ends == 3

    asyncio.run(go())


def test_a_session_that_gets_too_old_while_speaking_loses_no_sound(tmp_path):
    async def go():
        async with bar(tmp_path, max_s=0.15) as (ws, gemini):
            for _ in range(20):
                await ws.send(LOUD)
                await asyncio.sleep(0.02)
            await say(ws, 0)
            await until(ws, "final")
            await asyncio.sleep(0.4)
            assert gemini.sessions > 1
            loud = [c for c in gemini.chunks if not c.startswith("AAAA")]
            assert len(loud) == 20  # each once

    asyncio.run(go())


def test_a_warning_from_gemini_moves_on_to_a_new_session(tmp_path):
    async def go():
        async with bar(tmp_path) as (ws, gemini):
            gemini.leave_at = 4
            for _ in range(20):
                await ws.send(LOUD)
                await asyncio.sleep(0.02)
            await say(ws, 0)
            await until(ws, "final")
            await asyncio.sleep(0.4)
            assert gemini.sessions == 2
            assert len([c for c in gemini.chunks if not c.startswith("AAAA")]) == 20

    asyncio.run(go())


def test_a_lost_connection_comes_back_with_the_unheard_words(tmp_path):
    async def go():
        async with bar(tmp_path) as (ws, gemini):
            gemini.drop_at = 4
            for _ in range(8):
                await ws.send(LOUD)
                await asyncio.sleep(0.02)
            await say(ws, 0)
            m, _ = await until(ws, "final")
            assert gemini.sessions == 2 and int(m["text"].split()[1]) >= 8

    asyncio.run(go())


def test_the_daily_limit_turns_the_mic_off(tmp_path):
    async def go():
        async with bar(tmp_path, limit=0.01) as (ws, _):  # 0.6 s
            await say(ws, 30)
            m, _ = await until(ws, "stop")
            assert "limit" in m["why"]
        assert json.loads((tmp_path / "speech-usage.json").read_text())["seconds"] >= 0.6

    asyncio.run(go())


def test_a_wrong_token_or_no_key_gets_nothing(tmp_path, capfd):
    async def go():
        async with bar(tmp_path, token="wrong") as (ws, gemini):
            with pytest.raises(websockets.ConnectionClosed):
                await until(ws, "state")
            assert gemini.sessions == 0
        async with bar(tmp_path, key="") as (ws, _):
            m, _ = await until(ws, "stop")
            assert "gemini-key.txt" in m["why"]

    asyncio.run(go())
    assert KEY not in "".join(capfd.readouterr())
