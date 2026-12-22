# SkyAgent: choose ChatGPT or Claude as the brain

## Context

Your ChatGPT plan ran out mid-task, so SkyAgent can only do instant commands until 6:05 PM. You want the same thing through your Claude Code login, and a setting to choose between them. I write this myself; Codex isn't used.

I timed Claude Code on your PC with a tiny text-only task, twice per model:

| Model | First words | Full reply |
|---|---|---|
| Haiku | 0.6 s | 1.0 s |
| Sonnet | 0.65 s | 1.2–1.4 s |
| Opus | 0.9 s | 1.6 s |
| Now: ChatGPT terra, in real tasks with a screenshot | 2.2–3.0 s | |

These aren't a fair race: a real task adds a screenshot and a much longer prompt, so Claude will be slower than this.

## Know before you approve

- **You're on Claude Pro, and SkyAgent would use the same limit as this Claude Code chat.** Many tasks could use up your coding time too.
- **Anthropic's rules:** `claude -p` with your own login is supported and counts toward your plan. Their pages don't name a personal app like this one, but I read it as normal personal use. An app **for other people** can't run on your plan or offer Claude login as its own feature. So this is for your PC only, and we recheck it before sharing SkyAgent or pushing it to GitHub.
- With Claude chosen, screenshots go to Anthropic instead of OpenAI.

## What you get

- Right-click the SkyAgent icon near the clock: **Brain: ChatGPT** / **Brain: Claude**, with a tick on the current one.
- It's saved as `"planner": "claude"` in `%LOCALAPPDATA%\SkyAgent\config.json`. A change applies from the next task, with no restart.
- I'll set yours to Claude, so you can test right away.
- It never switches by itself. When a limit is reached, the message says so and tells you to pick the other brain.

| | Main | Stronger, for hard tasks |
|---|---|---|
| ChatGPT | gpt-6.1-terra | gpt-6.2-sol |
| Claude | Sonnet, low effort | Opus, medium effort |

The safety check and "What I learned" use the chosen brain too. Which steps ask you first stays the same.

## Changes

### 1. Claude provider
New file `engine/src/freefall/providers/claude_code.py`, registered as `claude-code:` in `providers/__init__.py`.
- Runs the official, unmodified `claude` program with streaming on and **all its tools off**, no saved sessions, and none of your CLAUDE.md, skills or plugins. It can only write text; every line still goes through SkyAgent's safety gate.
- Never reads or copies your login. Removes API keys from its environment, so it can't bill an API account.
- Same interface as `ChatGPTProvider`: `text_lines`, `answer_only`, `effort`, `warm()`, timing, 20 s limit. Reuses `TEXT_PREAMBLE`, `trusted_executable` and `accounts.find`.
- Each round gets a fresh process, so old screenshots don't pile up. One is started ahead and waits, so you don't pay the start-up time. Stop kills it at once.
- Clear messages for "limit reached" and "not signed in".

### 2. The choice
- `app/src/services.rs`: add `planner` to `Config`, and pass the config path to the brain.
- `app/src/main.rs`: the two tray items, which save the choice and keep the other settings.
- `server/session.py`, `server/dispatch.py`: read the choice at the start of each task for the planner, stronger model, safety check and learning.
- `app/brain.sh`: model names for both brains, and don't fail when Codex is missing.
- `accounts.py`: correct the note that says a Claude login can't be used, with the personal-use limit above.

### 3. Dexter
It failed both times in your real tasks. It connects, then stops before looking at the screen, and the log doesn't say why. The common window sizes I tried were all accepted, so size isn't the obvious cause. I'll write the reason into the task log, reproduce it and fix it. If it isn't quick, you get the Claude version first.

## Checks

1. Tests for the new parts only: streaming, Stop, limit message, no tools, no API key passed on, choice read for each task.
2. A few live Claude calls on made-up screens: time with a screenshot, a correct plan, and the delete check still asking you. This uses a little of your Claude limit.
3. Install the brain, build, one simulated run. You quit SkyAgent from the tray first.
4. You try: "open Facebook on Edge", "send hi to myself on Telegram", "change the background to black", "delete test.txt on the desktop" (must ask).

Then I commit on your PC, with no push, and update the progress doc.

**Not in this plan:** the slow 4–6 s checks after a click, and smaller pictures. The checks use the same brain, so they may already get faster with Claude.
