"""Backup request for a slow planner turn.

If the first request has sent nothing after `delay` seconds, the same request
is sent once more, and whichever answers first is used; the other is closed.
Lines are only ever taken from one request, so nothing runs twice. Set
SKYAGENT_HEDGE_S=0 to turn it off.
"""

from __future__ import annotations

import asyncio
import contextlib
import os
from typing import AsyncIterator, Callable

DEFAULT_DELAY_S = 3.0


def delay_s() -> float:
    try:
        return float(os.environ.get("SKYAGENT_HEDGE_S", DEFAULT_DELAY_S))
    except ValueError:
        return DEFAULT_DELAY_S


async def hedged(make: Callable[[], AsyncIterator[str]], delay: float) -> AsyncIterator[str]:
    if delay <= 0:
        async for chunk in make():
            yield chunk
        return
    queue: asyncio.Queue = asyncio.Queue()
    done = object()

    async def pump(i: int, gen: AsyncIterator[str]) -> None:
        try:
            async for chunk in gen:
                await queue.put((i, chunk))
            await queue.put((i, done))
        except Exception as exc:  # reported to the caller unless the other request wins
            await queue.put((i, exc))
        finally:
            with contextlib.suppress(Exception):
                await gen.aclose()

    tasks = [asyncio.create_task(pump(0, make()))]
    winner: int | None = None
    failed: dict[int, BaseException] = {}
    try:
        while True:
            try:
                if winner is None and len(tasks) == 1:
                    async with asyncio.timeout(delay):
                        i, item = await queue.get()
                else:
                    i, item = await queue.get()
            except TimeoutError:
                tasks.append(asyncio.create_task(pump(1, make())))
                continue
            if winner is not None and i != winner:
                continue
            if item is done or isinstance(item, BaseException):
                if winner is None and len(tasks) == 2 and not failed:
                    # This one ended without a line; wait for the other one.
                    failed[i] = item if isinstance(item, BaseException) else RuntimeError("empty reply")
                    continue
                if isinstance(item, BaseException):
                    raise item
                return
            if winner is None:
                winner = i
                for j, t in enumerate(tasks):
                    if j != i:
                        t.cancel()
            yield item
    finally:
        for t in tasks:
            t.cancel()
        for t in tasks:
            with contextlib.suppress(BaseException):
                await t
