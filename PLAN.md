# SkyAgent: faster, more accurate brain

## Context

SkyAgent feels fast on simple tasks and bad on others. You want a fast model that decides easy or hard first, steps that run as they're written, a stronger model for hard tasks, Dexter used as much as possible, and no questions for plain clicks. We stay on your ChatGPT login.

What I found:

| Finding | Effect |
|---|---|
| **The app sends one screen picture per second** | After each action, the brain can wait up to about 1 s to see the result. Dexter is built for pictures about 0.2 s apart, so it would work badly |
| Commands reach us only when ChatGPT has finished writing all of them | Nothing runs while it writes |
| Every task uses `gpt-6-luna` | Hard tasks get the light model. Your login also offers `gpt-6.1-terra` ("excels at visual understanding and computer use") and a 1.5× "Fast" option |
| Dexter isn't used in full-screen tasks | ChatGPT guesses X and Y from a picture |
| **Why it asks about `click x y`:** the safety check can't see what is at x y, so it looks for words like "send" in your task | Harmless clicks get flagged. Dexter clicking wouldn't fix this by itself, because it doesn't know whether a button is "Search" or "Delete". Knowing the button's name does |

**Dexter:** left, right and double clicks, drags, sliders, hover, holding and scrolling to a named text. It's best with one short instruction such as `Click the "Search" button at the top`. It can't type or plan, and it's unreliable at knowing when it's finished. Its makers pair it with `gpt-6.2-sol` as planner, and that pair scored 98.9% on a test of screen controls.

## How a task will run

1. **No AI for obvious commands.** "open Zalo" and "scroll down" run at once.
2. **The fast model starts.** It either writes the steps or answers `hard`. This does your easy/hard check without a separate call that would slow every task.
3. **Easy:** each line runs as soon as it's written.
4. **Hard, harmful or unclear:** the stronger model takes over, writes a short plan with a visible check for each step, then does it.
5. **When the screen isn't what the plan expected:** drop the rest of that plan and make a new one from the current screen (next section).

## When a plan stops matching the screen

Example: "send hi to myself on Telegram"

| Plan 1 | Expected | What happened |
|---|---|---|
| 1. Open Telegram | Telegram in front | ✓ |
| 2. Open Saved Messages | "Saved Messages" at the top | ✗ a group is open |
| 3. Type "hi" | | cancelled, never runs |
| 4. Press Enter | | cancelled, never runs |

Plan 2 starts from the group screen: search "Saved Messages", open it, check the name, type, send.

- **Each important step says what should appear**, with a new line such as `expect "Saved Messages"`. The next step waits for it, 2 s at most (longer when an app or page is loading).
- **Checking is quick:** first Windows' own list of names and the window title, with no AI. If that can't tell, the fast model looks at the picture.
- **Kill first, then plan.** Plan 1 is cancelled completely, including lines ChatGPT is still writing and any Dexter move, and held keys are released. Only then can Plan 2 act, so two plans never run together.
- **Plan 2 knows what happened:** your task, the steps already done, what was expected and what is there now. It continues from there and doesn't repeat finished steps, so a message isn't sent twice.
- **Who plans:** a small surprise, such as a popup, goes to the fast model. A second mismatch on the same step goes to the stronger one.
- **Before sending, deleting or paying, the check must pass.** Unclear counts as no.
- **Limit:** 3 new plans per task. After that it stops and tells you where it got stuck. A new plan can't undo steps that already ran.
- Unrelated changes, such as a notification or a playing video, don't cancel a plan.

## Changes, in this order

### 1. Merge Codex's button-list and Dexter work
- Review the `stage3` branch and merge it. Order for every click: the button's name from Windows, then Dexter, then coordinates last.

### 2. Faster eyes
- During a task, send a new picture right after each action and about every 150 ms while something is moving or Dexter is working. Otherwise, slow down. Skip pictures that didn't change.
- These go to the local brain only. ChatGPT still gets one per round.
- Files: `run_task` in `app/src/main.rs`, `capture_once` in `engine/clients/core/src/session.rs`.

### 3. Run steps as they arrive
- Ask ChatGPT for plain text lines instead of a tool call, and pass on each piece as it arrives. The planner loop and `brain/stream_guard.py` already handle this, including repeated text after a reconnect.
- The safety check still sees every complete line before it runs. If a step fails, the remaining lines are dropped.
- File: `engine/src/freefall/providers/chatgpt.py`.

### 4. Two brains
- Time `luna`, `terra` and `sol` on the same few made-up screenshots, with and without "Fast". Choose the fast and strong models from the results. My starting guess is `luna` and `terra`.
- "Fast" can use more of your plan's limit, so I'd use it only if the gain is clear.
- Add `hard "reason"` to the fast model's commands, and switch to the strong model when the same step fails twice. The bar shows "Thinking harder…".
- Files: `brain/loop.py`, `brain/prompt.py`, `server/session.py`, and `app/brain.sh` for the model names.

### 5. Replan when the screen differs
- Add `expect "text"`, the check, the cancel and the handover to Plan 2, as described above. The bar shows "Changing plan…".
- Reuse `interrupt()`, which already drops a turn's remaining lines. The existing `_replan_watch` needs a safety model with an API key, which we don't have, so our check replaces its question.
- Files: `commands.py`, `brain/loop.py`, `brain/prompt.py`, `server/dispatch.py`.

### 6. Use Dexter fully
- Add the prompting rules from Dexter's own guide: start with the action, quote the visible text, say where it is, one target per line.
- Use it for drags, sliders, maps, canvases, and "scroll until X is visible".
- Look at the screen after it finishes, never trust its own "done". One retry with a clearer instruction, then another way.
- Warm it up when the app starts, and keep the connection open between clicks if setup proves slow.
- Files: `point/dexter.py`, `brain/prompt.py`.

### 7. Stop asking about clicks
- **Name known and harmless:** runs, no question and no AI check.
- **Name says delete, pay, reset, uninstall and similar:** asks you.
- **Send buttons:** checked against the chat name, as now.
- **Name unknown:** runs, unless your task itself is about deleting, paying, resetting, sending or similar. Then the AI looks first, as now.
- Delete shortcuts, commands and passwords still always ask.
- File: `engine/src/freefall/safety/gate.py` (`risk`, `assess`).

### 8. Other gains
- **Several steps per round:** when the path is known, write all its steps at once. Stop only where the screen must be read.
- **Keyboard first:** shortcuts such as Ctrl+K or Ctrl+F to find a chat are quicker and safer than clicking through a list.
- **Smaller pictures:** try sending ChatGPT the front window instead of the whole screen. Keep it only if it's faster and no less accurate.
- **Timing log:** record thinking, acting and waiting time for each step, on your PC only, without screenshots or typed text. Then "it was slow" has a clear cause.

## Who does what

- **Claude:** reviews part 1, and does parts 3, 4, 5, 7 and 8.
- **Codex** (`gpt-6.3-astra`, medium): parts 2 and 6, in its separate copy, with simulated input only.
- **Build A:** parts 1, 2, 3, 5 and 7: faster, right place, new plan when needed. **Build B:** parts 4, 6 and 8. Until Build B, the same model makes both plans.
- I ask you to quit SkyAgent before each build. Commits stay on your PC.

## Checks

Only the tests for what changed, then you try it.

| Try | Now | Goal |
|---|---|---|
| "open Zalo" | 7.2 s | under 2 s |
| "send hi to myself on Telegram" | 22.1 s, wrong chat | under 12 s, right chat, no question |
| "change the background to black" | not timed | under 12 s, no question |
| "delete test.txt on the desktop" | not tried | asks first |
| The same, with another Telegram chat open first | not tried | drops the old plan, reaches Saved Messages, sends once |
| Drag a slider, such as volume | not tried | works through Dexter |

Automatic tests cover: a line runs before the reply ends, no step runs twice after a reconnect, `hard` switches models, a failed `expect` cancels every later step, Plan 1 can't act after Plan 2 starts, finished steps aren't repeated, a harmless named click never asks, and Delete always asks.

**Not certain yet:** the times are goals, not promises. Dexter's makers recommend a 4090-class graphics card and yours is a 3060, so I'll measure its real speed in part 6. If it's too slow, it's used only where the button list has no match.
