# SkyAgent: ask less, hit the right place, remember corrections

## Context

You tried the new bar. It's fast enough, but four things are wrong:

| What you saw | Cause in the code |
|---|---|
| "hey see u later" went to the group **2. Sách Nói**, but SkyAgent said it went to you | ChatGPT guesses positions from a picture, and nothing checks the open chat before sending or the result before "Done" |
| It asks "Allow this step? click 1000 532" for simple clicks | The risk check is a word list, not AI. If the task contains a word like "send", every click in it can ask |
| It opens a new Edge when Edge is already open | `open "Name"` always launches; it never looks for a running window |
| It doesn't get better with use | No lessons are saved. Freefall can store notes per app, but only uses them when tied to one app |

**Do now, by hand:** that message is still in the Sách Nói group. Delete it in Telegram if you don't want it there.

Result wanted: simple tasks run without questions, clicks and messages go to the right place, and a correction you give once is remembered.

## Changes, in this order

### 1. Ask only for harmful actions, decided by AI

- Keep the instant word check as a first filter. Whatever it lets through runs at once, with no delay.
- When it would ask you, ChatGPT judges first. It gets your task, the exact step and the current screen, and answers `ok`, `wrong_target` or `harmful`.
  - **ok:** runs, no question.
  - **wrong_target:** the step is not run; the planner gets the reason and tries again (2 times at most, then it stops and tells you).
  - **harmful:** you get Allow / Cancel, with a plain sentence such as "Delete Report.docx?" instead of "click 1000 532".
- **Harmful means:** delete or remove, reset or uninstall, change system or security settings, run a command, pay, or enter a password. An ordinary setting you asked for, such as the wallpaper or dark mode, is fine.
- **Sending a message you asked for:** no question when the open chat matches the person you named. If it doesn't match, it isn't sent. If the AI can't tell, it asks you.
- Rules that already block a step stay. Delete shortcuts, commands and passwords always ask you, whatever the AI says. If the AI fails or takes over 8 s, it asks you.
- Cost: about 2–4 s, only on steps that would have interrupted you.

Files: `engine/src/freefall/server/dispatch.py` (`WireGate.ask`), new `engine/src/freefall/safety/judge.py`, reusing the ChatGPT provider and the JSON reading in `decide/structured.py`; `allow_step` in `app/src/main.rs` for the clearer text.

### 2. Use the window that is already open

- `open "Edge"` brings the running Edge window forward, and only launches when there is none. The same goes for every app. `open "new Edge window"` still opens a new one.
- A web address opens as a tab in the browser you named, or in your default browser.
- The planner is told which apps are open (names only, not window titles).

Files: `engine/clients/windows/src/win/open.rs`, reusing `probe::raw_windows` and `winlist::owner`; `engine/src/freefall/brain/prompt.py`.

### 3. Click the right thing (stage 3)

- For the window in front, send Windows' own list of buttons and fields with each picture. The planner then writes `press #12 "Saved Messages"` instead of guessing X and Y.
- Refresh the list when another window comes to the front, and re-check the button just before pressing it. Password fields are never read.
- Apps that give Windows no useful list (Telegram may be one) use Dexter on that window: `point "Saved Messages in the chat list"`.
- Before sending, the planner must see the right chat name at the top. Before "Done", it must check that the result is visible in the right place.

Files: `engine/clients/core/src/{session,privacy}.rs`, `engine/clients/windows/src/win/{ax,capture}.rs`, `engine/src/freefall/server/session.py` (`elements`, `pointer()`), `engine/src/freefall/brain/loop.py`.

### 4. Learn from you

- After a task, type a correction in the bar, for example `wrong, "myself" means Saved Messages in Telegram`, or `remember: always use the Edge that is open`. SkyAgent turns it into one short rule and shows "Learned: …".
- Rules are saved on your PC, per app or for everything, and go to ChatGPT with later tasks. This is saved notes, not training of the model.
- **Skills:** `save this as "morning report"` stores the steps that worked. Typing that name later gives them to the planner as a guide. It still checks the screen, so it copes when windows move.
- Only your own typed words create rules, never text on the screen. Rules can't switch off the harmful-action question.
- The tray menu gets **What I learned**, which opens the list so you can edit or delete it.

Files: `engine/src/freefall/app_notes.py` (reuse its storage, add an "everything" group), new `engine/src/freefall/skills.py`, `engine/src/freefall/server/session.py`, `app/src/main.rs`, `app/ui/app.js`.

## Who does what

- **Claude:** parts 1, 2 and 4, which are small and in code I've just worked on.
- **Codex** (`gpt-6.3-astra`, medium): part 3, the hard one. It uses simulated input only and never clicks Allow. I review it before you get it.
- You get a build after parts 1 and 2, then one after part 3, then one after part 4. I ask you to quit SkyAgent from the tray before each new build.
- Commits stay on your PC; nothing is pushed.

## Checks

One build, only the tests for what changed, then you try it.

| Try this | Pass |
|---|---|
| "send hi to myself on Telegram" | goes to Saved Messages, no question |
| The same with another chat open | never sent to that chat |
| "open Facebook on Edge" with Edge open | uses that Edge, no question |
| "change the background to black" | no question |
| "delete test.txt on the desktop" | asks first, in plain words |
| Correct it once, repeat the task | does it right the second time |

Automatic tests cover: AI says ok / wrong target / harmful, AI fails or is slow (asks you), delete and command steps always ask, screen text can't create a rule, and `open` picks a running window.

**Limit:** apps with no button list still depend on Dexter or ChatGPT reading the picture, so a miss is possible. The check before sending is there to catch it.
