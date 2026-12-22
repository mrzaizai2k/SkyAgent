# SkyAgent: fix the errors and make it really fast

## Context

In your 11 tasks on Claude, 4 crashed and the good ones were still slow. You want it clearly faster than normal computer use, and better Dexter weights if Dexter is the problem.

**Where the 207 seconds went**

| Part | Time | What it means |
|---|---|---|
| Checking the screen (`expect`) | 73 s | One AI check takes about 0.9 s. The rest is mostly SkyAgent waiting 2–6 s before it asks |
| Claude thinking | 65 s | About 1–3 s per round; one task needed 14 rounds |
| Fixed pauses (`wait`) | 14 s | Mostly unnecessary |
| Everything else | 55 s | Clicking, Dexter, safety checks, reading the screen, writing later steps |

**One bug explains several errors.** When a task starts, SkyAgent gives focus to the next window behind its bar, and its code doesn't skip the **Windows taskbar**. That fits what the logs show:
- Dexter's clicks were blocked because they landed outside the "front window".
- "Search" on Threads pressed the taskbar's Search button.
- Claude got the taskbar's buttons instead of your app's.

**Dexter's weights:** you already have the newest version. The other copies on Hugging Face are re-uploads or format conversions, not better training. So I fix the focus bug first, then test Dexter against a bigger model (part 6).

## Build 1: errors and waiting

### 1. No more crashes before typing
- Before a key press, use the newest picture of the window that was just checked, not the old one. Keep 64 picture positions instead of 16; they're tiny.
- If a picture is still missing, or the window changed, make a new plan instead of ending the task.
- Files: `_key_frame` and `recoverable` in `server/dispatch.py`, `KEEP_FRAMES` in `clients/core/src/session.rs`.

### 2. The right window from the start
- Skip the taskbar and desktop when giving focus back, using the existing `is_shell_window`. If no app is open, tell Claude it's looking at the desktop.
- Files: `yield_focus` in `app/src/main.rs`, `foreground()` in `clients/windows/src/win/ax.rs`.

### 3. Stop after a failed click
- If a click fails or hits nothing, the rest of that plan is cancelled and never types. This is what nearly typed in Mai TiểuNgân's chat.
- Before Dexter clicks, compare the name under the pointer with the name asked for. If they clearly differ, don't click.
- Files: `server/steer.py`, `brain/loop.py` (`_point`).

### 4. Much less waiting
- **Check at once:** look at the window title and button names first, with no AI. If that isn't enough, ask Claude as soon as the screen settles, or after 0.4 s if it keeps moving. While a page loads, ask again until the time limit.
- **Pauses end early:** `wait` stops when the screen settles.
- **"Open …" starts instantly:** for a task like "open Telegram and say hi", Telegram opens while Claude is still thinking. Opening an app is harmless, and 8 of your 11 tasks began this way.
- **Claude is started when the bar opens,** which saves about 0.5 s on the first round. Nothing is sent until you press Enter.
- **Folders open directly:** `open "D:\Fsoft"`, and "open Fsoft folder in D" needs no AI. Existing folders on local drives only: never a file, program or network path.
- Files: `server/steer.py`, `server/session.py`, `instant.py`, `open_links.py` and its Rust copy `links.rs`, `win/open.rs`, `providers/claude_code.py`.

### 5. Follow-ups work
- Each task currently starts with an empty memory. Keep your last 6 tasks and their results for 30 minutes, until you quit, so "I mean on Facebook, not Zalo" repeats the same edit in the right app.
- Also fix the app's record of who gets your screenshots: it still assumes OpenAI when Claude is picked.
- Files: `server/session.py`, `app/src/main.rs`.

**You try Build 1 before I start Build 2.**

## Build 2: the real speed jump

### 6. Repeat tasks without AI planning
This is the main difference from normal computer use, which thinks again every time.
- When a task succeeds, SkyAgent saves its steps by **button name**, not position.
- Next time, "say **hello** to **Mom** on Telegram" reuses the steps from "say hi to myself on Telegram" with the new words filled in.
- Every step is still checked. If anything looks different, Claude takes over from there.
- All safety questions stay the same. Before sending, the chat name must match, or it doesn't send.
- Saved on your PC only, in a file you can open from **What I learned**. Passwords, payments and deletes are never saved. "wrong, …" removes the saved steps.
- Files: new `engine/src/freefall/recipes.py`, building on `learned.py` (`steps_from`) and the replay idea in `server/routines.py`.

### 7. Dexter or something better
- Test Dexter again after the focus fix, on about 30 targets on made-up screens: small icons, "..." menus, sliders, narrow windows.
- Compare with **Holo-3.1-4B** from Hugging Face. It's from the same family Dexter was built on, but about 5 times bigger, with a free Apache licence. It must be compressed to fit your 12 GB card.
- Keep whichever hits more, if a click takes under about 0.7 s. Holo only finds positions, so Dexter would still do drags, sliders and hovering.
- For buttons without a name, use the position Claude sees in the current picture first. That worked well in your tasks.

## Goals

| Task | Now | Build 1 | Repeated, Build 2 |
|---|---|---|---|
| Open Fsoft folder in D | 17.6 s | under 1 s | under 1 s |
| Open Facebook on Edge | 12.5 s | under 4 s | under 3 s |
| Say hi to myself on Telegram | crashed | under 7 s | under 3 s |
| Add a To Do task | 9.9 s | under 6 s | under 3 s |
| Search posts on Threads | 26.2 s | under 8 s | under 5 s |
| Edit a message on Facebook | 60.2 s | under 30 s | depends on the message |

These are goals, not promises. Slow pages still take their own time, and a **new, complicated** task still needs Claude for about 1–2 s per round. I'm dropping the "smaller pictures" idea: in my test, they didn't make Claude faster.

## Checks

- Tests only for what changed: a key press after a slow check, taskbar skipped, nothing typed after a failed click, folder rules, follow-ups, saved steps handing over to Claude when the screen differs, and no message sent to a chat with the wrong name.
- One simulated run per build. You quit SkyAgent from the tray first.
- You repeat the same 6 tasks. Each log gets one new line with checking, thinking, waiting and acting time, so we can compare.
- Commits stay on your PC, and I update the progress doc after each build.
