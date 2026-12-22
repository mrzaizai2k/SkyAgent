"""providers/claude_code.py with a stand-in `claude`, and planner_choice.py."""

import asyncio
import json
import os
import sys
from types import SimpleNamespace

import pytest

from freefall import planner_choice
from freefall.providers import claude_code, get_provider
from freefall.providers.base import Message, ProviderError

FAKE = """#!{python}
import json, os, sys, time
open({log!r}, "a").write(json.dumps({{"argv": sys.argv[1:], "env": dict(os.environ), "pid": os.getpid()}}) + "\\n")
line = sys.stdin.readline()
if not line:
    sys.exit()
def out(**m): print(json.dumps(m), flush=True)
def ev(**e): out(type="stream_event", event=e)
def text(t): ev(type="content_block_delta", delta={{"type": "text_delta", "text": t}})
{body}
"""


@pytest.fixture
def fake(tmp_path, monkeypatch):
    log = tmp_path / "log"

    def make(body):
        path = tmp_path / "claude"
        path.write_text(FAKE.format(python=sys.executable, log=str(log), body=body))
        path.chmod(0o700)
        claude_code.SPARES = claude_code.Spares()
        return claude_code.ClaudeCodeProvider("sonnet", binary=str(path), workdir=str(tmp_path / "w"), turn_timeout_s=5)

    make.runs = lambda: [json.loads(x) for x in log.read_text().splitlines()]
    return make


async def collect(p):
    out = []
    try:
        async for d in p.stream([Message("system", "SYS"), Message("user", "hi")]):
            out.append(d)
    finally:
        await asyncio.sleep(0.05)
        for key in list(claude_code.SPARES.ready):
            claude_code.SPARES.drop(key)
    return out


def test_streams_lines_without_tools_or_keys(fake, monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "secret")
    p = fake('ev(type="message_start", message={"usage": {"input_tokens": 3}}); text("open "); text("Zalo\\n"); ev(type="message_stop"); time.sleep(9)')
    assert "".join(asyncio.run(collect(p))) == "open Zalo\n"
    run = fake.runs()[0]
    assert "ANTHROPIC_API_KEY" not in run["env"]
    argv = run["argv"]
    assert argv[argv.index("--tools") + 1] == ""
    assert {"--safe-mode", "--strict-mcp-config", "--no-session-persistence"} <= set(argv)
    assert argv[-1].endswith("SYS")


def test_a_retried_reply_is_a_new_attempt(fake):
    p = fake('ev(type="message_start"); text("click 1 2\\ncl"); ev(type="message_start"); text("click 1 2\\nclick 3 4\\n"); ev(type="message_stop")')
    chunks = asyncio.run(collect(p))
    assert [(c.attempt, c.offset) for c in chunks] == [(0, 0), (1, 0)]


@pytest.mark.parametrize(
    "said, shown",
    [("You've hit your session limit · resets 9pm", "session limit"), ("Not logged in · Please run /login", "auth login")],
)
def test_errors_in_plain_words(fake, said, shown):
    p = fake(f'out(type="result", is_error=True, result={said!r})')
    with pytest.raises(ProviderError, match=shown):
        asyncio.run(collect(p))


def test_a_tool_call_stops_the_reply(fake):
    p = fake('ev(type="message_start"); ev(type="content_block_start", content_block={"type": "tool_use"})')
    with pytest.raises(ProviderError, match="tool"):
        asyncio.run(collect(p))


def test_stop_kills_the_process(fake):
    p = fake('ev(type="message_start"); text("open"); time.sleep(30)')

    async def go():
        stream = p.stream([Message("user", "hi")])
        await anext(stream)
        await stream.aclose()
        await asyncio.sleep(0.2)
        for key in list(claude_code.SPARES.ready):
            claude_code.SPARES.drop(key)
        with pytest.raises(OSError):
            os.kill(fake.runs()[0]["pid"], 0)

    asyncio.run(go())


def test_the_next_process_is_ready_ahead(fake):
    p = fake('ev(type="message_start"); text("done"); ev(type="message_stop")')

    async def go():
        async for _ in p.stream([Message("user", "hi")]):
            pass
        await asyncio.sleep(0.3)
        assert len(claude_code.SPARES.ready) == 1
        ready = next(iter(claude_code.SPARES.ready.values()))[0].pid
        async for _ in p.stream([Message("user", "again")]):
            pass
        assert ready in [r["pid"] for r in fake.runs()]
        await asyncio.sleep(0.1)
        for key in list(claude_code.SPARES.ready):
            claude_code.SPARES.drop(key)

    asyncio.run(go())


def test_the_choice_is_read_each_time(tmp_path, monkeypatch):
    path = tmp_path / "config.json"
    monkeypatch.setenv("SKYAGENT_CONFIG", str(path))
    monkeypatch.setenv("SKYAGENT_STRONG", "chatgpt:big")
    assert planner_choice.choice("chatgpt:small") == ("chatgpt:small", "chatgpt:big")
    path.write_text('\ufeff{"planner": "claude", "distro": "x"}', encoding="utf-8")
    assert planner_choice.choice("chatgpt:small") == ("claude-code:sonnet", "claude-code:opus")
    path.write_text('{"planner": "chatgpt"}')
    assert planner_choice.choice("chatgpt:small")[0] == "chatgpt:small"
    path.write_text('{"planner": "gemini"}')
    with pytest.raises(ValueError):
        planner_choice.choice("chatgpt:small")


def test_only_a_limit_suggests_the_other_brain(monkeypatch):
    monkeypatch.setenv("SKYAGENT_CONFIG", "x")
    assert planner_choice.switch_hint("Codex error: You’ve hit your usage limit.")
    assert planner_choice.switch_hint("Claude Code: You've hit your session limit · resets 9pm")
    assert not planner_choice.switch_hint("Task exceeded its time limit")


def test_the_spec_builds_the_provider(tmp_path):
    p = get_provider("claude-code:opus", SimpleNamespace(data_dir=str(tmp_path)))
    assert p.name == "claude-code:opus" and p.effort == "low"


@pytest.mark.parametrize("front", [[100, 0, 500, 1000], [1400, 0, 1920, 1032], [0, 0, 960, 1032], [600, 20, 1300, 120]])
def test_dexter_gets_a_shape_it_serves_around_the_window(front):
    from freefall.point.dexter import DexterPointer

    p = DexterPointer("ws://127.0.0.1:1/ws")
    p.foreground_only = True
    x, y, r, b = p._view_bounds(SimpleNamespace(width=1920, height=1080, meta={"foreground": [1, front]}))
    assert 0 <= x <= front[0] and 0 <= y <= front[1] and front[2] <= r <= 1920 and front[3] <= b <= 1080
    assert 1.31 < (r - x) / (b - y) < 1.88
