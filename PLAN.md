# SkyAgent: fix the last errors, then make it really fast

## Context

Your 17 new tasks (18:25 to 18:39, all on Claude) took 373 seconds in total. Direct opens are now fast: 0.5 to 1.3 s. No task crashed before typing. The rest are mostly right, but still slow.

**Where the time went**

| Part | Time | Count | Average |
|---|---|---|---|
| Claude planning, until its first step | 117 s | 57 rounds | 2.1 s |
| Claude looking at the picture to check a step | 69 s | 48 | 1.4 s |
| Safety checks, including waiting for your Allow | 37 s | 16 | 2.3 s |
| Everything else: later steps, clicks, Dexter, app loading, a 10 s pause | about 150 s | | |

**The main cause: in 34 of 64 rounds, the brain got no button names.** SkyAgent gives up on reading a window's names after 0.3 s. I timed your open windows: Teams needs 0.26 to 0.7 s, ChatGPT up to 0.2 s, VS Code more than 2 s. Pages that keep moving also throw the names away. Without names, SkyAgent guesses from the picture, uses Dexter, and pays for an AI check on almost every step. Fixing this helps both speed and accuracy.

**Changing language:** not worth it. The Windows part is already Rust, and the Python part only waits for the AI. A rewrite would save milliseconds, while the AI costs seconds. The speed comes from **asking the AI less often**.

**Who does what:** I plan and code everything, not Codex. ChatGPT becomes the brain for my tests.

## Build 2: errors, and far fewer AI checks

### 1. Always have the button names
- Give the read up to 1.5 s in the background instead of 0.3 s. Steps don't wait for it unless they need a name.
- Fetch text-field values in the same single read. Today each field is a separate, slow request to the app.
- Keep names while a page is animating, if the window is the same. Before clicking, check that the button is still there.
- Start reading when the bar opens. This stays on the PC until you press Enter.
- Keep up to 600 names for local matching; the brain still sees only 150.
- Files: `clients/windows/src/win/ax.rs`, `clients/core/src/session.rs` (`observe_front`, `tick_capture`), `elements.py` (`wait_for`), `privacy.rs`.

### 2. Check steps without AI
- Use facts Windows already gives: window title, selected item, chosen value in a list, and text in the focused box.
- The AI looks only when those can't answer.
- Add a long check for slow answers, such as `expect "summary" 60`, instead of `wait 10000`.
- File: `server/steer.py` (`_expect`).

### 3. Type in the right box, with fewer safety delays
- Before typing, ask Windows which box is selected. If none is, click the message box first. This is why "hi" never arrived in Tào Lao.
- After typing, check the text is really there.
- **Safety change:** today every Enter gets an AI check because SkyAgent doesn't know which box is selected. The AI check is skipped only when all of these are true: Windows confirms the box, it holds the text just typed, and the chat or page was checked first. Deletes, payments, passwords and commands still always ask.
- The safety check also sees your previous task, so "dots is new feature of chatgpt" no longer causes a needless question.
- Files: `server/dispatch.py` (`focus_ok`), `session.rs` (`ask_user`), `ax.rs` (`focus_takes_text`).

### 4. Errors from your logs

| What happened | Fix |
|---|---|
| Teams stopped when one button refused to be pressed | Click its position instead, or make a new plan |
| VOZ stopped after a pop-up closed or changed windows | Make a new plan; don't click the same extension icon again and again, because each click opens or closes it |
| "Tào Lao" opened a **bookmark folder**, twice | Prefer a match on the page over the browser's own toolbar, and never repeat a click that just failed |
| "fodler advance algo in D" took 10 s | Accept typos and look up to 3 folder levels down. Open it only when one match is clear |
| Blender opened the File menu instead of the Python console | Shift seems to get lost: SkyAgent sends keys without their hardware code. Add the code and test |
| "2 things are named Choose your mode" | Pick the one that can be clicked |
| Light and dark mode took 11 to 21 s | Switch the Windows theme directly, no AI |
| A task taken over by the brain ended as "stopped: open" | Report the real result once |

Files: `dispatch.py`, `steer.py`, `instant.py`, `win/open.rs`, `win/input.rs`, `keys.rs`, `session.py`.

### 5. ChatGPT as the brain
- First, run the same made-up tasks on ChatGPT and Claude: normal and Fast mode, and shorter instructions. Last time ChatGPT took about 2.2 s for a plan and Claude about 1.1 s, so ChatGPT may be slower per round.
- Keep the fastest ChatGPT setup that still plans correctly. Your tray menu still decides which brain is used.

**You try Build 2 before I start Build 3.**

## Build 3: repeat tasks almost instantly

- When a task succeeds, SkyAgent saves its steps by button name. Next time it runs them without planning, with the new words filled in: "say **hello** to **Mom**".
- Every step is still checked. If something looks different, the brain takes over from there.
- A message is sent only if the chat name matches.
- Passwords, payments and deletes are never saved. "wrong, …" removes the saved steps, and you can see them in **What I learned**.
- Files: new `engine/src/freefall/recipes.py`, building on `learned.py` (`steps_from`) and `server/routines.py`.

**Dexter:** I'm postponing the test against the bigger Holo model. Dexter was mostly called because names were missing. If it still misses after Build 2, I test Holo then.

## Goals

| Task | Now | Build 2 | Repeated, Build 3 |
|---|---|---|---|
| Folder in D, with typos | 10 s | under 1 s | under 1 s |
| Windows light or dark mode | 11 to 21 s | under 1 s | under 1 s |
| Add a To Do task | 27 s | under 6 s | under 3 s |
| Say hi in a group | failed at 26 s | under 7 s | under 3 s |
| Telegram theme | 10 s | under 6 s | under 3 s |
| Remove the last Facebook message | 41 s | under 20 s | still asks before deleting |
| Teams or VOZ with an extension | failed | finishes | faster, but the extension's own answer takes time |

These are goals, not promises. New, complicated tasks still need 1 to 2 s of AI per round, maybe more on ChatGPT.

## Checks

- Tests only for what changed: slow name reads, moving pages, a lost text box, one refused button, typo folders, Shift keys, and no message sent when the box or chat isn't confirmed.
- The pretend-PC run (`.tmp/pretend.py`) on ChatGPT and on Claude, comparing times.
- Name reading timed on your real windows again. It only reads and clicks nothing. Target: names in at least 9 of 10 rounds.
- Then you try it. Each log gets one new line: how many AI checks were used, and how many were avoided.
- Commits stay on your PC, and I update the progress doc after each build.
