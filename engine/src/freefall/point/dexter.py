"""DexterPointer: a fast pointer lane backed by a dexter-server.

The planner hands over one short instruction (`Click the "Apply" button`).
This client streams the target app's frames and a virtual cursor to a
dexter-server (local MLX on a Mac, or a GPU box) at the server's control rate,
asks for a step every few frames, and turns each step into Freefall command
lines that the caller dispatches through the safety gate and the client.

Private frames are masked by the client. In owner Drive, only the foreground
rectangle can be negotiated and encoded. A configured guard still runs before encoding.

The cursor Dexter sees is virtual: the last point this lane commanded. In
background mode the real pointer never moves, so a small arrow is drawn at the
virtual point on each frame sent, like the cursor Dexter was trained to see.
"""

from __future__ import annotations

import asyncio
import ipaddress
import math
import time
import uuid
from collections import deque
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from io import BytesIO
from types import SimpleNamespace
from urllib.parse import urlsplit

from PIL import Image, ImageDraw

from ..config import ws_proxy
from . import wire
from .gestures import Lane, classify, presses_twice, to_px
from .wire import Rect

# Dexter's grids run from 800x608 to 960x512.
MIN_ASPECT, MAX_ASPECT = 1.32, 1.87
JPEG_QUALITY = 50  # what Dexter's own client sends
LIT = 24
WARMUP_TIMEOUT_S = 240.0  # first MLX forward pass compiles kernels
STEP_TIMEOUT_S = 10.0
OPEN_TIMEOUT_S = 10.0
CURSOR = [(0, 0), (0, 17), (4, 13), (7, 20), (10, 19), (7, 12), (12, 12)]
PRESSES = ("click", "double", "drag", "scroll", "hold")


class PointerError(ValueError):
    """Bad pointer config or a dexter-server this client cannot use."""


@dataclass
class PointResult:
    status: str  # done | pressed (dry-run) | impossible | timeout | stopped | error
    detail: str = ""
    steps: int = 0
    step_ms: list[float] = field(default_factory=list)  # request sent -> step received
    inference_ms: list[float] = field(default_factory=list)  # as the server reports it
    lines: list[str] = field(default_factory=list)
    setup_ms: float = 0.0  # connect + view + warmup + session
    first_press_ms: float | None = None  # instruction -> first click-like line
    capture: Rect | None = None
    changed: bool | None = None

    def summary(self) -> str:
        s = f"pointer {self.status}"
        if self.detail:
            s += f" ({self.detail})"
        if self.changed is not None:
            s += ", screen changed" if self.changed else ", screen unchanged"
        if self.step_ms:
            ordered = sorted(self.step_ms)
            s += f", {self.steps} steps, step median {ordered[len(ordered) // 2]:.0f} ms, max {ordered[-1]:.0f} ms"
        if self.inference_ms:
            ordered = sorted(self.inference_ms)
            s += f", inference median {ordered[len(ordered) // 2]:.0f} ms"
        s += f", setup {self.setup_ms:.0f} ms"
        if self.first_press_ms is not None:
            s += f", first press {self.first_press_ms:.0f} ms"
        return s


def check_url(url: str) -> str:
    """Validate a dexter-server URL. Errors never echo the URL: it may hold a secret."""
    try:
        parts = urlsplit(url)
        has_userinfo = parts.username is not None or parts.password is not None or "@" in parts.netloc
    except ValueError:
        raise PointerError("dexter url is not a valid URL") from None
    # First, so no later error can print a URL that carries a key.
    if has_userinfo or "@" in url.split("/ws", 1)[0]:
        raise PointerError("dexter url must not carry a user or password; set FREEFALL_DEXTER_KEY instead")
    if parts.scheme not in ("ws", "wss") or not parts.hostname:
        raise PointerError(f"dexter url must be ws:// or wss://host:port/ws (got scheme {parts.scheme or 'none'!r})")
    if parts.path != "/ws" or parts.query or parts.fragment:
        raise PointerError("dexter-server speaks on the /ws path only")
    return url


def is_loopback(host: str | None) -> bool:
    if not host:
        return False
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False  # any other name may resolve off this Mac


async def probe(url: str, key: str | None = None, timeout: float = 3.0, connect: Callable | None = None) -> str:
    """One config handshake, no frames. Returns a plain status line."""
    pointer = DexterPointer(url, key=key, connect=connect)
    t0 = time.perf_counter()
    try:
        async with asyncio.timeout(timeout):
            ws = await pointer._open()
    except Exception as exc:
        raise PointerError(f"cannot reach {url} ({type(exc).__name__})") from exc
    try:
        await ws.send(wire.config(pointer.package_version))
        _, cfg = await pointer._expect(ws, {"server_config"}, timeout)
    except PointerError:
        raise
    except Exception as exc:
        raise PointerError(
            f"{url} answered but not as a dexter-server ({type(exc).__name__}: {str(exc)[:120]})"
        ) from exc
    finally:
        try:
            await ws.close()
        except Exception:
            pass
    ms = (time.perf_counter() - t0) * 1000
    return f"model {cfg.model or 'unnamed'}, {cfg.control_hz} Hz, handshake {ms:.0f} ms"


def cleartext_remote(url: str) -> bool:
    """ws:// to a host other than this Mac: frames would cross the network unencrypted."""
    parts = urlsplit(url)
    return parts.scheme == "ws" and not is_loopback(parts.hostname)


def lit_bbox(img: Image.Image) -> tuple[int, int, int, int] | None:
    return img.convert("L").point(lambda v: 255 if v > LIT else 0).getbbox()


@dataclass
class _Steps:
    """Request pacing, ported from Dexter's step player."""

    stride: int
    last_request: int | None = None
    awaiting: bool = False
    request_after: int = 0
    steps_end: int = 0
    rows: deque = field(default_factory=deque)  # (frame_id, row) to report as state

    def due(self, frame: int) -> bool:
        if self.last_request is None:
            return True
        return not self.awaiting and frame >= self.request_after and frame - self.last_request >= self.stride

    def requested(self, frame: int) -> None:
        self.last_request = frame
        self.awaiting = True

    def take(self, actions: wire.Actions, frame: int) -> None:
        start = max(frame, self.steps_end)
        end = start + len(actions.rows)
        self.steps_end = end
        self.awaiting = False
        offset = actions.first_frame_id - actions.read_frame_id
        self.request_after = end if presses_twice(actions.rows) else start + max(1, len(actions.rows) - offset)
        self.rows.extend((start + i, row) for i, row in enumerate(actions.rows))


class DexterPointer:
    name = "dexter"

    def __init__(
        self,
        url: str,
        *,
        key: str | None = None,
        max_seconds: float = 20.0,
        guard: Callable[[bytes], None] | None = None,
        draw_cursor: bool = True,
        package_version: str = "freefall",
        connect: Callable | None = None,
        max_presses: int = 2,
        max_scrolls: int = 32,
    ):
        self.url = check_url(url)
        self.key = key
        self.max_seconds = max_seconds
        self.max_presses = max_presses  # clicks, double clicks, right clicks, drags per instruction
        self.max_scrolls = max_scrolls
        self.foreground_only = False
        self.guard = guard
        self.draw_cursor = draw_cursor
        self.package_version = package_version
        self._connect = connect
        self.keep_open = False
        self._idle = None

    async def close(self):
        if self._idle is not None:
            (ws, _), self._idle = self._idle, None
            await ws.close()

    # ------------------------------------------------------------ frames
    def _bounds(self, frame):
        if not self.foreground_only:
            return (0, 0, frame.width, frame.height)
        front = frame.meta.get("foreground")
        if isinstance(front, list) and len(front) == 2 and isinstance(front[1], list) and len(front[1]) == 4:
            x, y, r, b = front[1]
            if all(type(v) is int for v in front[1]) and 0 <= x < r <= frame.width and 0 <= y < b <= frame.height:
                return x, y, r, b
        if front is None and frame.width > 0 and frame.height > 0:
            # Nothing is in front (every window closed): the desktop and the
            # taskbar are the whole screen.
            return (0, 0, frame.width, frame.height)
        raise PointerError("missing foreground window")

    def _view_bounds(self, frame):
        """The front window, widened to a shape Dexter serves: it refuses a
        narrow window and cuts the top and bottom off a tall one. The client
        still refuses a click outside the front window."""
        x, y, r, b = self._bounds(frame)
        w, h = r - x, b - y
        if self.foreground_only:
            if w < h * MIN_ASPECT:
                w = min(frame.width, math.ceil(h * MIN_ASPECT))
            elif w > h * MAX_ASPECT:
                h = min(frame.height, math.ceil(w / MAX_ASPECT))
            x = max(0, min((x + r - w) // 2, frame.width - w))
            y = max(0, min((y + b - h) // 2, frame.height - h))
        return x, y, x + w, y + h

    def _source(self, frame) -> Image.Image:
        """Decode one ring frame after the guard passed it."""
        if self.guard is not None:
            self.guard(frame.jpeg)
        with Image.open(BytesIO(frame.jpeg), formats=["JPEG"]) as im:
            im.load()
            return im.convert("RGB")

    def _encode(self, img: Image.Image, capture: Rect, cursor: tuple[int, int] | None) -> bytes:
        crop = img.crop((capture.x, capture.y, capture.x + capture.w, capture.y + capture.h))
        if self.draw_cursor and cursor is not None:
            cx, cy = cursor[0] - capture.x, cursor[1] - capture.y
            pts = [(cx + dx, cy + dy) for dx, dy in CURSOR]
            ImageDraw.Draw(crop).polygon(pts, fill=(255, 255, 255), outline=(0, 0, 0))
        buf = BytesIO()
        crop.save(buf, "JPEG", quality=JPEG_QUALITY)
        return buf.getvalue()

    # ------------------------------------------------------------ socket
    async def _open(self):
        if self._connect is not None:
            return await self._connect(self.url)
        from websockets.asyncio.client import connect

        headers = {"Authorization": f"Bearer {self.key}"} if self.key else None
        return await connect(
            self.url,
            additional_headers=headers,
            compression=None,
            max_size=1 << 20,
            open_timeout=OPEN_TIMEOUT_S,
            # Direct on loopback; a remote server goes through the system
            # proxy, as the other WebSocket lanes do.
            proxy=ws_proxy(self.url),
        )

    @staticmethod
    async def _expect(ws, kinds: set[str], timeout: float):
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise PointerError(f"no {'/'.join(sorted(kinds))} from dexter-server in {timeout:.0f} s")
            async with asyncio.timeout(left):
                raw = await ws.recv()
            kind, value = wire.decode(raw)
            if kind in kinds:
                return kind, value
            if kind not in ("obs_ack", "keepalive", "actions"):
                raise PointerError(f"unexpected {kind} from dexter-server")

    # ------------------------------------------------------------ run
    async def warm(self) -> None:
        """Compile the model and open a session using a generated JPEG."""
        buf = BytesIO()
        Image.new("RGB", (1280, 720), (64, 64, 64)).save(buf, "JPEG")
        frame = SimpleNamespace(jpeg=buf.getvalue(), width=1280, height=720, seq=0)

        async def refuse(_line):
            return False

        result = await self.point(
            "Warm-up", frames=SimpleNamespace(newest=lambda: frame),
            dispatch=refuse, _warmup=True,
        )
        if result.status != "warmed":
            raise PointerError(f"Dexter warm-up failed: {result.summary()}")

    async def point(
        self,
        instruction: str,
        *,
        frames,
        dispatch: Callable[[str], Awaitable[bool]],
        should_stop: Callable[[], bool] = lambda: False,
        stop_after_press: bool = False,
        _warmup: bool = False,
    ) -> PointResult:
        """Run one instruction to done, impossible, timeout or a stop.

        stop_after_press: end with status "pressed" once the first click,
        double click, right click, drag or scroll line ran. Dry-run uses it:
        nothing changes on screen there, so Dexter would never see "done".
        """
        self._stop_after_press = stop_after_press
        if not instruction.strip():
            return PointResult("error", "empty instruction")
        t_start = time.perf_counter()
        frame = frames.newest()
        if frame is None:
            return PointResult("error", "no frame")
        try:
            self._bounds(frame)
            img = self._source(frame)
        except Exception as exc:
            return PointResult("error", f"frame guard: {exc}")
        # Ignore hover effects and setup-time animations before the first press.
        before = frame
        pressed = False

        async def run_line(line):
            nonlocal before, pressed
            if line.split()[0] in PRESSES and not pressed:
                pressed = True
                latest = frames.newest()
                if latest and (not self.foreground_only or latest.meta.get("foreground") == frame.meta.get("foreground")):
                    before = latest
            return await dispatch(line)

        cached, self._idle = self._idle, None
        try:
            ws, cfg = cached if cached else (await self._open(), None)
        except Exception as exc:
            return PointResult("error", f"cannot reach dexter-server at {self.url}: {type(exc).__name__}")
        try:
            result = await self._session(ws, cfg, instruction, frames, frame, img, run_line, should_stop, t_start, _warmup)
            if not _warmup and not stop_after_press and not should_stop():
                await self._verify(result, instruction, frames, before)
            return result
        except (PointerError, wire.WireError) as exc:
            return PointResult("error", str(exc)[:300])
        except (OSError, TimeoutError) as exc:
            return PointResult("error", f"dexter-server connection: {type(exc).__name__}")
        except Exception as exc:  # websockets.ConnectionClosed and friends
            return PointResult("error", f"dexter-server: {type(exc).__name__}: {str(exc)[:200]}")
        finally:
            if self._idle is None:
                try:
                    await ws.close()
                except Exception:
                    pass

    async def _verify(self, result, instruction, frames, before):
        if result.status not in ("done", "timeout", "impossible", "limit"):
            return
        # Require an observation AFTER the session, including a fresh heartbeat.
        seq = frames.seq
        fresh = await frames.wait_for(
            lambda f: f.seq > seq and (not self.foreground_only or "foreground" in f.meta), 1.25
        )
        if fresh is None:
            if result.status == "done":
                result.status = "unchecked"
            result.detail = (result.detail + " no fresh frame, inspect before repeating").strip()
            return
        if (fresh.width, fresh.height) != (before.width, before.height):
            result.status, result.detail = "unchecked", "frame size changed"
            return
        if self.foreground_only and fresh.meta.get("foreground") != before.meta.get("foreground"):
            result.status, result.detail = "unchecked", "foreground changed, inspect the new window"
            return
        changed = fresh.jpeg != before.jpeg
        if changed and self.foreground_only:
            bounds = self._bounds(before)
            changed = self._source(before).crop(bounds).tobytes() != self._source(fresh).crop(bounds).tobytes()
        result.changed = changed
        hover = instruction.lstrip().lower().startswith(("hover", "move "))
        if result.status == "done":
            if not hover and result.first_press_ms is None:
                result.status, result.detail = "miss", "no acknowledged press or scroll"
            elif not changed and not hover:
                result.status, result.detail = "miss", "screen unchanged, inspect before retrying"
            else:
                result.detail = "verify the target on the new frame"

    async def _session(self, ws, cfg, instruction, frames, frame, img, dispatch, should_stop, t_start, warmup):
        if cfg is None:
            await ws.send(wire.config(self.package_version))
            _, cfg = await self._expect(ws, {"server_config"}, OPEN_TIMEOUT_S)
        if not cfg.image_on_every_capture or cfg.combine != "play_steps":
            raise PointerError("this dexter-server does not serve a step model")
        x, y, right, bottom = self._view_bounds(frame)
        size = (right - x, bottom - y)
        display = Rect(0, 0, *size)
        box = None if self.foreground_only else lit_bbox(img)
        wanted = Rect(box[0], box[1], box[2] - box[0], box[3] - box[1]) if box else display
        await ws.send(wire.view(display, wanted))
        kind, value = await self._expect(ws, {"view_set", "view_refused"}, OPEN_TIMEOUT_S)
        if kind == "view_refused" and wanted != display:
            await ws.send(wire.view(display, display))
            kind, value = await self._expect(ws, {"view_set", "view_refused"}, OPEN_TIMEOUT_S)
        if kind == "view_refused" and self.foreground_only and size != (frame.width, frame.height):
            # Too small or an odd shape: the whole screen.
            x, y, size = 0, 0, (frame.width, frame.height)
            display = Rect(0, 0, *size)
            await ws.send(wire.view(display, display))
            kind, value = await self._expect(ws, {"view_set", "view_refused"}, OPEN_TIMEOUT_S)
        if kind == "view_refused":
            raise PointerError(f"dexter-server refused the {size[0]}x{size[1]} frame: {value}")
        capture: Rect = value
        if capture.x < 0 or capture.y < 0 or capture.x + capture.w > size[0] or capture.y + capture.h > size[1]:
            raise PointerError(f"dexter-server set a view {capture} outside the {size[0]}x{size[1]} frame")
        # Dexter negotiates a window-local view. Lane and _encode use frame pixels.
        capture = Rect(x + capture.x, y + capture.y, capture.w, capture.h)
        lane = Lane(capture, cursor=(capture.x + capture.w // 2, capture.y + capture.h // 2))
        await ws.send(wire.warmup(self._encode(img, capture, lane.cursor)))
        await self._expect(ws, {"warmup_done"}, WARMUP_TIMEOUT_S)
        sid = "ff_" + uuid.uuid4().hex[:20]
        await ws.send(wire.session("session_begin", sid))
        await self._expect(ws, {"session_ready"}, OPEN_TIMEOUT_S)
        result = PointResult("timeout", capture=capture)
        result.setup_ms = (time.perf_counter() - t_start) * 1000
        try:
            await self._play(ws, sid, cfg, instruction, frames, frame, img, lane, dispatch, should_stop, result, warmup)
        finally:
            result.lines = list(lane.sent)
            try:
                await ws.send(wire.session("session_end", sid))
                await self._expect(ws, {"session_ended"}, 2.0)
                if self.keep_open and not should_stop() and result.status not in ("error", "stopped"):
                    self._idle = ws, cfg
            except Exception:
                pass
        return result

    async def _play(self, ws, sid, cfg, instruction, frames, frame, img, lane, dispatch, should_stop, result, warmup):
        hz = cfg.control_hz
        steps = _Steps(cfg.request_stride)
        queue: asyncio.Queue = asyncio.Queue()
        failed: list[str] = []
        requested_at: dict[int, float] = {}
        state = [0.5, 0.5, 0.0, 0.0, 0.0]
        cx, cy = lane.cursor
        state[0], state[1] = (cx - lane.capture.x) / lane.capture.w, (cy - lane.capture.y) / lane.capture.h
        t0 = time.perf_counter()
        ending: list[str] = []
        verb_hint = instruction.strip().lower()
        scrolling = verb_hint.startswith("scroll")
        hovering = verb_hint.startswith(("hover", "move "))
        holding = verb_hint.startswith("hold")
        used = {False: 0, True: 0}  # click-like presses, scrolls
        dropped: list[str] = []

        def drop(reason: str) -> None:
            """End with an error and send none of the lines still queued."""
            dropped.append(reason)
            result.status, result.detail = "error", reason
            while not queue.empty():
                queue.get_nowait()

        def frame_now() -> int:
            return int((time.perf_counter() - t0) * hz)

        async def sender() -> None:
            # In order, one at a time: each line waits for the gate and the client.
            while True:
                line = await queue.get()
                if line is None or dropped or should_stop():
                    return
                try:
                    ok = await dispatch(line)
                    if ok and line == "hold mouse left":
                        result.first_press_ms = (time.perf_counter() - t0) * 1000
                        try:
                            for _ in range(15):
                                if should_stop():
                                    break
                                await asyncio.sleep(0.05)
                        finally:
                            ok = await dispatch("release mouse")
                        if ok:
                            ending.append("stopped" if should_stop() else "pressed" if self._stop_after_press else "done")
                            return
                except Exception as exc:
                    ok = False
                    failed.append(f"{line}: {type(exc).__name__}")
                if not ok:
                    failed.append(line)
                    return
                if result.first_press_ms is None and line.split()[0] in PRESSES:
                    result.first_press_ms = (time.perf_counter() - t0) * 1000
                    if self._stop_after_press or (self.foreground_only and not scrolling):
                        ending.append("pressed" if self._stop_after_press else "done")
                        return

        async def receiver() -> None:
            while True:
                kind, value = wire.decode(await ws.recv())
                if kind != "actions":
                    if kind in ("obs_ack", "keepalive"):
                        continue
                    raise PointerError(f"unexpected {kind} during a session")
                if value.session_id != sid:
                    raise PointerError("actions for another session")
                sent = requested_at.pop(value.read_frame_id, None)
                if sent is not None:
                    result.step_ms.append((time.perf_counter() - sent) * 1000)
                result.inference_ms.append(value.inference_ms)
                result.steps += 1
                if warmup:
                    ending.append("warmed")
                    return
                steps.take(value, frame_now())
                if value.step_status in ("complete", "impossible"):
                    ending.append("done" if value.step_status == "complete" else "impossible")
                    return
                g = classify(value.rows, lane.held, cfg.button_threshold, cfg.scroll_threshold, cfg.scroll_gain)
                if hovering and g.kind != "move":
                    ending.append("impossible")
                    return
                if scrolling and g.kind not in ("scroll", "move"):
                    ending.append("impossible")
                    return
                if holding and g.kind not in ("move", "click", "hold"):
                    ending.append("impossible")
                    return
                if holding and g.kind in ("click", "hold"):
                    x, y = to_px(g.x, g.y, lane.capture)
                    lines = [f"move {x} {y}", "hold mouse left"]
                    lane.sent.extend([*lines, "release mouse"])
                    for line in lines:
                        queue.put_nowait(line)
                    # The sender owns the bounded hold and its release.
                    await asyncio.shield(send_task)
                    return
                for line in lane.lines(g):
                    verb = line.split()[0]
                    used[verb == "scroll"] += verb in PRESSES
                    if used[False] > self.max_presses or used[True] > self.max_scrolls:
                        # The screen did not show the effect Dexter wanted, so it
                        # presses again. Never repeat a click without limit.
                        result.detail = f"press limit ({self.max_presses} clicks, {self.max_scrolls} scrolls) reached"
                        ending.append("limit" if scrolling else "stopped")
                        return
                    queue.put_nowait(line)

        await ws.send(wire.instruction(sid, instruction, 0))
        send_task = asyncio.create_task(sender())
        recv_task = asyncio.create_task(receiver())
        seq = frame.seq
        cached: tuple = (None, b"")
        last_frame_id = -1
        try:
            while True:
                if ending:
                    result.status = ending[0]
                    break
                if recv_task.done():
                    recv_task.result()  # raises what broke the stream
                    result.status = ending[0] if ending else "error"
                    break
                if failed or send_task.done():
                    result.status, result.detail = "stopped", f"command not run: {failed[0] if failed else '?'}"
                    break
                await asyncio.sleep(0)  # let the sender and receiver run between ticks
                if should_stop():
                    result.status, result.detail = "stopped", "interrupted"
                    break
                if time.perf_counter() - t0 > self.max_seconds:
                    result.status, result.detail = "timeout", f"no done after {self.max_seconds:.0f} s"
                    break
                fid = frame_now()
                if fid <= last_frame_id:
                    await asyncio.sleep((last_frame_id + 1) / hz - (time.perf_counter() - t0))
                    continue
                last_frame_id = fid
                newest = frames.newest()
                if newest is not None and newest.seq != seq:
                    if self.foreground_only and "foreground" not in newest.meta:
                        await frames.wait_for(lambda f: f is newest and "foreground" in f.meta, 0.05)
                    if self.foreground_only and newest.meta.get("foreground") != frame.meta.get("foreground"):
                        drop("foreground changed")
                        break
                    if (newest.width, newest.height) != (frame.width, frame.height):
                        # The app crop changed (window resized or moved to
                        # another display): pending points are in the old frame.
                        drop("frame size changed")
                        break
                    try:
                        img = self._source(newest)  # guard every new frame
                    except Exception as exc:
                        drop(f"frame guard refused a frame mid-run: {str(exc)[:200]}")
                        break
                    seq = newest.seq
                while steps.rows and steps.rows[0][0] <= fid:
                    _, row = steps.rows.popleft()
                    state = [
                        row[0],
                        row[1],
                        float(row[2] > cfg.button_threshold),
                        float(row[3] > cfg.button_threshold),
                        row[4] if abs(row[4]) >= cfg.scroll_threshold else 0.0,
                    ]
                request = steps.due(fid)
                if request:
                    steps.requested(fid)
                    requested_at[fid] = time.perf_counter()
                key = (seq, _cursor_px(state, lane.capture))
                if key != cached[0]:
                    cached = (key, self._encode(img, lane.capture, key[1]))
                jpeg = cached[1]
                await ws.send(wire.obs(sid, jpeg, tuple(state), fid, fid / hz, request))
                state[4] = 0.0  # a scroll is reported once
        finally:
            cancelled = should_stop() or asyncio.current_task().cancelling()
            if cancelled:
                send_task.cancel()
            recv_task.cancel()
            queue.put_nowait(None)
            await asyncio.gather(recv_task, return_exceptions=True)
            # Let lines already decided finish: they are short and gated.
            try:
                async with asyncio.timeout(STEP_TIMEOUT_S):
                    if cancelled:
                        await asyncio.gather(send_task, return_exceptions=True)
                    else:
                        await send_task
            except TimeoutError:
                send_task.cancel()
                if result.status == "done":
                    result.status, result.detail = "timeout", "waiting for command acknowledgement"
            if failed and result.status not in ("stopped", "error"):
                result.status, result.detail = "stopped", f"command not run: {failed[0]}"


def _cursor_px(state, capture: Rect) -> tuple[int, int]:
    return to_px(state[0], state[1], capture)
