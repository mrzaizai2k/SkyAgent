"""Which brain plans: ChatGPT or Claude, as picked in SkyAgent's tray menu.

The app writes "planner" in its config.json and passes the path in
SKYAGENT_CONFIG. It is read when a task starts, so a change needs no restart.
Nothing here ever switches by itself: the pick decides which company gets the
pictures of the screen.
"""

from __future__ import annotations

import json
import os
import re

CLAUDE = "claude-code:sonnet"
CLAUDE_STRONG = "claude-code:opus"
SWITCH = " To switch brains, right-click the SkyAgent icon near the clock."
_LIMIT = re.compile(r"\b(usage|session|weekly|rate|spending|opus|sonnet) limit|hit your .{0,20}limit|out of credits", re.I)


def choice(default: str) -> tuple[str, str | None]:
    """(planner, stronger planner). `default` is the ChatGPT one brain.sh names."""
    strong = os.environ.get("SKYAGENT_STRONG")
    path = os.environ.get("SKYAGENT_CONFIG")
    if not path:
        return default, strong
    try:
        with open(path, encoding="utf-8-sig") as fh:
            data = json.load(fh)
        picked = data.get("planner", "chatgpt")
    except FileNotFoundError:
        picked = "chatgpt"
    except (OSError, ValueError, AttributeError) as exc:
        raise ValueError("SkyAgent's config.json cannot be read, so no brain is picked") from exc
    if picked == "chatgpt":
        return default, strong
    if picked == "claude":
        return os.environ.get("SKYAGENT_CLAUDE") or CLAUDE, os.environ.get("SKYAGENT_CLAUDE_STRONG") or CLAUDE_STRONG
    raise ValueError('"planner" in SkyAgent\'s config.json must be "chatgpt" or "claude"')


def switch_hint(message: str) -> str:
    """What to do when the picked plan has run out."""
    return SWITCH if os.environ.get("SKYAGENT_CONFIG") and _LIMIT.search(message) else ""
