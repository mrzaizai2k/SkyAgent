"""Plan with the user's own Claude Code, signed in with their own Claude plan.

`claude-code:sonnet` runs the unmodified `claude` program that is already on
this computer, once per reply (`claude -p`), and reads the reply as it is
written. This is for one person's own use on their own computer: Anthropic does
not let an app route other people's requests through a Claude plan, so a copy
of SkyAgent given to others needs `anthropic:` with their own API key instead.

- Claude Code gets no tools, no MCP servers and none of the user's CLAUDE.md,
  skills, hooks or plugins. It can only write text; each line of it goes
  through the same parser and safety gate as any other planner's.
- SkyAgent never reads or copies Claude Code's sign-in. The environment is
  trimmed as for Codex, so no API key reaches it.
- Nothing is saved: no session file, and pictures go in on stdin, not to disk.
- A process answers one request and ends, so old screenshots never pile up. The
  next one is started ahead and waits for its input, which saves about 0.5 s.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import os
from collections import OrderedDict
from pathlib import Path
from typing import Any, AsyncIterator, Sequence

from . import chatgpt
from .base import Delta, Frame, Message, ProviderError, StreamTiming, ToolSpec

DEFAULT_MODEL = "sonnet"
MAX_SPARES = 3  # the planner with and without a button list, and the safety check
SPARE_LIFE_S = 900.0  # about 160 MB each: not kept while SkyAgent sits unused
LINE_LIMIT = 16 << 20
INSTALL_HINT = "Claude Code was not found. Install it in WSL and run: claude auth login"
SIGN_IN_HINT = "Claude Code is not signed in. In WSL, run: claude auth login"


def find_claude() -> str | None:
    from .. import accounts

    return accounts.find(next(c for c in accounts.CLIS if c.id == "claude"))


def command(binary: str, model: str, effort: str, system: str) -> list[str]:
    return [
        binary,
        "--print",
        "--model",
        model,
        "--effort",
        effort or "low",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--verbose",
        "--tools",
        "",
        "--strict-mcp-config",
        "--safe-mode",
        "--no-session-persistence",
        "--system-prompt",
        system,
    ]


def child_env(binary: str) -> dict[str, str]:
    env = chatgpt.child_env(binary)
    if value := os.environ.get("CLAUDE_CONFIG_DIR"):
        env["CLAUDE_CONFIG_DIR"] = value
    env["DISABLE_AUTOUPDATER"] = "1"
    return env


async def _spawn(argv: list[str], cwd: str | None) -> asyncio.subprocess.Process:
    try:
        return await asyncio.create_subprocess_exec(
            *argv,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
            cwd=cwd,
            env=child_env(argv[0]),
            limit=LINE_LIMIT,
        )
    except OSError as exc:
        raise ProviderError(f"Claude Code could not start: {type(exc).__name__}") from exc


def _kill(proc) -> None:
    if proc.returncode is None:
        with contextlib.suppress(ProcessLookupError):
            proc.kill()


class Spares:
    """Started processes that have been sent nothing yet, by command line."""

    def __init__(self) -> None:
        self.ready: OrderedDict[tuple, tuple[Any, asyncio.TimerHandle]] = OrderedDict()
        self.loop: asyncio.AbstractEventLoop | None = None
        self.tasks: set[asyncio.Task] = set()

    def _here(self) -> None:
        loop = asyncio.get_running_loop()
        if self.loop is not loop:  # a new event loop (tests): the old handles are dead
            self.ready.clear()
            self.tasks.clear()
            self.loop = loop

    async def take(self, argv: list[str], cwd: str | None):
        self._here()
        found = self.ready.pop((*argv, cwd), None)
        if found:
            found[1].cancel()
            if found[0].returncode is None:
                return found[0]
        return await _spawn(argv, cwd)

    def refill(self, argv: list[str], cwd: str | None) -> None:
        self._here()
        task = asyncio.create_task(self._add(argv, cwd))
        self.tasks.add(task)
        task.add_done_callback(self.tasks.discard)

    async def _add(self, argv: list[str], cwd: str | None) -> None:
        key = (*argv, cwd)
        if key in self.ready:
            return
        try:
            proc = await _spawn(argv, cwd)
        except ProviderError:
            return  # the next request reports it
        self.drop(key)
        timer = asyncio.get_running_loop().call_later(SPARE_LIFE_S, self.drop, key)
        self.ready[key] = proc, timer
        while len(self.ready) > MAX_SPARES:
            self.drop(next(iter(self.ready)))

    def drop(self, key: tuple) -> None:
        if found := self.ready.pop(key, None):
            found[1].cancel()
            _kill(found[0])


SPARES = Spares()
_USED: list[list[str]] = []


def build_input(messages: Sequence[Message], images: Sequence[Frame]) -> tuple[str, dict]:
    """(system prompt, the one user message)."""
    instructions, items = chatgpt.build_input(messages, images)
    content: list[dict] = [
        {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
    ]
    content.append({"type": "text", "text": items[-1]["text"]})
    return (
        instructions.removeprefix(chatgpt.TOOL_PREAMBLE),
        {"type": "user", "message": {"role": "user", "content": content}},
    )


def failure(text: str) -> str:
    text = " ".join(text.split())[:200]
    if "/login" in text or "not logged in" in text.lower():
        return SIGN_IN_HINT
    return f"Claude Code: {text or 'the reply failed'}"


class ClaudeCodeProvider:
    supports_images = True
    supports_audio_in = False
    coordinate_space = "pixels"

    def __init__(
        self,
        model: str = "",
        *,
        binary: str | None = None,
        workdir: str | None = None,
        effort: str = "low",
        turn_timeout_s: float = 20.0,
    ):
        self.model = model if model not in ("", "default") else DEFAULT_MODEL
        self.name = f"claude-code:{self.model}"
        self.binary = binary
        self.workdir = workdir
        self.effort = effort
        self.turn_timeout_s = turn_timeout_s
        self.answer_only = False  # a question answered in text, not command lines
        self.timing = StreamTiming()

    async def _binary(self) -> str:
        if not self.binary:
            self.binary = await asyncio.to_thread(find_claude)
        if not self.binary:
            raise ProviderError(INSTALL_HINT)
        if self.workdir:
            Path(self.workdir).mkdir(mode=0o700, parents=True, exist_ok=True)
        return self.binary

    def _recent(self) -> Path | None:
        return Path(self.workdir) / "recent.json" if self.workdir else None

    async def warm(self) -> None:
        """Start the processes the last tasks used, waiting for their input.
        Nothing is sent. The file holds SkyAgent's own fixed instructions and
        options only, never a task or anything from the screen."""
        binary, path = await self._binary(), self._recent()
        try:
            rows = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError, AttributeError):
            return
        for model, effort, system in rows[-MAX_SPARES:]:
            SPARES.refill(command(binary, model, effort, system), self.workdir)

    def _note_used(self, system: str) -> None:
        path, row = self._recent(), [self.model, self.effort, system]
        if path is None or row in _USED:
            return
        _USED.append(row)
        del _USED[:-MAX_SPARES]
        with contextlib.suppress(OSError):
            path.write_text(json.dumps(_USED), encoding="utf-8")

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = StreamTiming()
        system, message = build_input(messages, images)
        if not self.answer_only:
            system = chatgpt.TEXT_PREAMBLE + system
        argv = command(await self._binary(), self.model, self.effort, system)
        self._note_used(system)
        proc = await SPARES.take(argv, self.workdir)
        SPARES.refill(argv, self.workdir)
        deadline = asyncio.get_running_loop().time() + self.turn_timeout_s
        # Claude Code tries again after a dropped connection and then writes
        # the reply from its start: a new attempt, so no line runs twice
        # (brain/stream_guard.py).
        attempt, sent = 0, 0
        try:
            try:
                async with asyncio.timeout_at(deadline):
                    proc.stdin.write(json.dumps(message).encode() + b"\n")
                    await proc.stdin.drain()
            except (ConnectionError, OSError) as exc:
                if isinstance(exc, TimeoutError):
                    raise
                raise ProviderError("Claude Code stopped before it could answer") from exc
            while True:
                if deadline <= asyncio.get_running_loop().time():
                    raise TimeoutError
                async with asyncio.timeout_at(deadline):
                    raw = await proc.stdout.readline()
                if not raw:
                    raise ProviderError("Claude Code stopped in the middle of its reply")
                try:
                    msg = json.loads(raw)
                except ValueError:
                    continue
                if not isinstance(msg, dict):
                    continue
                if msg.get("type") == "result":
                    if msg.get("is_error") or not sent:
                        raise ProviderError(failure(str(msg.get("result") or msg.get("subtype") or "")))
                    return
                if msg.get("type") != "stream_event":
                    continue
                event = msg.get("event") or {}
                kind = event.get("type")
                if kind == "message_start":
                    self.timing.mark_headers()
                    usage = (event.get("message") or {}).get("usage") or {}
                    self.timing.input_tokens = sum(
                        usage.get(k) or 0
                        for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
                    )
                    if sent:
                        attempt, sent = attempt + 1, 0
                elif kind == "content_block_start" and (event.get("content_block") or {}).get("type") == "tool_use":
                    raise ProviderError("Claude Code tried to use a tool, which SkyAgent does not allow")
                elif kind == "content_block_delta":
                    delta = event.get("delta") or {}
                    text = delta.get("text") if delta.get("type") == "text_delta" else None
                    if text:
                        self.timing.mark_token()
                        yield Delta(text, sent, attempt)
                        sent += len(text)
                elif kind == "message_delta":
                    self.timing.output_tokens = (event.get("usage") or {}).get("output_tokens")
                    if (event.get("delta") or {}).get("stop_reason") == "max_tokens":
                        self.timing.truncated = True
                elif kind == "message_stop" and sent:
                    return  # the whole reply is here; the summary line after it is not needed
        except TimeoutError as exc:
            raise ProviderError(f"Claude Code took longer than {self.turn_timeout_s:.0f} s", status=504) from exc
        finally:
            _kill(proc)  # also when stopped: nothing more is written or billed
            self.timing.mark_done()


def create(model: str, config: Any) -> ClaudeCodeProvider:
    data_dir = Path(getattr(config, "data_dir", "") or Path.home() / ".freefall").expanduser()
    return ClaudeCodeProvider(model, workdir=str(data_dir / "claude-workdir"))
