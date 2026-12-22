# SkyAgent: our own fork of Freefall, with Dexter built in

## Context

You want to open one app, type what you need, and have it done quickly and accurately. The current build can't do that. It wraps an unmodified Freefall, and I had told Codex not to edit Freefall. That was the wrong rule, because the limits are inside Freefall:

| Problem | Cause in the code |
|---|---|
| Dexter is never used on the full screen | `pointer()` in `server/session.py` returns nothing unless the session is tied to one app |
| ChatGPT guesses click positions | The exact list of buttons (`elements`) is also only sent for a tied app |
| Can't open apps directly | `open()` in `clients/core/src/session.rs` always fails on Windows: "cannot open apps yet" |
| One failed step ends the whole task | In Drive mode the brain treats every refusal as a stop |
| It planned a click on its own Run button | SkyAgent's window is in the picture sent to ChatGPT |
| Slow start on every task | The app starts the brain and Codex again for each task |
| Risky steps always refused | Freefall's client answers "no" itself; there is no question on screen |

**Your choices:** keep the ChatGPT login, start on Enter and ask only for risky steps, Codex builds and I test.

**Speed, honestly:** a ChatGPT planning turn takes about 3–5 s here, and we can't change that. The gain comes from needing fewer turns. Targets, still to be proven:

- Simple commands ("open Notepad", "scroll down"): under 1 s, no ChatGPT.
- "Change the background to black": 10 s or less, in at most 2 planning turns.
- I can't promise it beats Skydive on long tasks with the ChatGPT login. The planner stays a setting, so a faster API key can be added later.

## How it will work

```
Type a task + Enter
 → simple command?  run it at once, no model
 → otherwise ChatGPT plans several steps in one turn
      each step uses the fastest exact method available:
        1. open an app or Settings page directly
        2. press a button from Windows' own list of controls (exact, no model)
        3. Dexter finds it on screen (about 0.2–0.5 s of model time)
      → check the screen after each step; on a miss, try the next method, then re-plan
```

## Work, in order

One repo at `C:\code\SkyAgent`: Freefall imported at commit `67d3757` into `engine/` (MIT licence and credit kept), our app in `app/`. Each stage must pass its tests before the next.

**1. Fork, stay ready, get out of the way**
- Point `app/Cargo.toml` at `engine/clients/*`; install `engine/` into the WSL `brain-venv`.
- Start Dexter and the brain once when the app opens and keep them warm. Reuse `provider.warm()`, already called in `session.py`. Send Dexter one dummy step to finish its ~29 s warm-up early.
- During a task, shrink SkyAgent to a small "Working · Stop" pill, hidden from screen capture (`WDA_EXCLUDEFROMCAPTURE`) and never a click target.

**2. Open things directly** (`clients/core/src/session.rs`, new `clients/windows/src/win/open.rs`)
- Support `open "Notepad"`, folders, web links, and an allowlist of `ms-settings:` pages. No arbitrary commands or arguments.
- Tell the planner about it: `brain/prompt.py` currently offers `open` on macOS only.

**3. Exact controls and Dexter on the full desktop** (the core change)
- Follow the window in front: send its control list and use its window as Dexter's picture, updating when the front window changes. Files: `clients/core/src/{session,privacy}.rs`, `clients/windows/src/win/{ax,probe,capture}.rs`, `server/session.py`, `brain/loop.py`.
- Reuse `winlist::owner()`, which already maps Store apps such as Settings to their real process, and `DexterPointer` in `point/dexter.py`.
- Keep these checks: password fields are never read, and a click is refused if another window covers the target.

**4. Fewer turns, better recovery** (`brain/prompt.py`, `brain/loop.py`, `server/dispatch.py`)
- Plan several named steps per turn (`point "Click Solid color"`), each found on a fresh picture.
- Dexter reporting "done" without clicking counts as a miss, as we saw in Settings.
- A missed or stale target goes to the next method, then a re-plan, limited to 2 retries per step. Safety refusals and your Stop still end the task.
- Verify the result before showing "Done".

**5. The app you see** (`app/ui`, `app/src/main.rs`)
- One text box and Enter; `Ctrl+Space` opens it; tray icon; plain step names ("Opened Settings") with times. Dry-run moves to Settings.
- First-run screen: you turn on full control once and can turn it off in Settings.
- Risky steps (delete, send, pay) show Allow / Cancel. No answer means no.
- Release build and a Start menu/desktop shortcut, so nothing needs to be started by hand.

**6. Later, not now:** voice, floating companion, installer.

## Who does what

- **Codex** (Windows, full access as you approved, only inside `C:\code\SkyAgent` and the SkyAgent folders): stages 3 and 4 with `gpt-6.3-astra` medium, the rest with `gpt-6.2-sol` low. It uses simulated input only and never clicks approvals. I'll replace "don't edit Freefall" in `REMAKE_PLAN.md` with this plan. A failed test means fix and retry, not stop; it stops only if a safety check would have to be weakened.
- **Me:** brief each stage, review the changes (especially approval, stop and `open`), run the tests, and do the real runs.
- **You:** click "turn on full control" once, and keep off the mouse during real runs. I'll tell you before each batch.

**GitHub:** `origin` moves to this one repo, replacing the empty git setup in the WSL folder. I'll remove personal paths and logs, then ask you before the first push.

## Verification

1. **Automatic:** Freefall's own Python and Rust tests still pass, plus new ones for: Dexter on the full desktop, front-window changes, `open` allowlist, miss → next method, Allow / Cancel, Stop, and releasing held keys.
2. **Real desktop:** I run each task 5 times through the app and record success, time, planning turns and which method each step used. Your wallpaper is saved first and restored.

| Task | Pass |
|---|---|
| Open Notepad | 5/5, under 1 s |
| Change background to solid black, then white | at least 9/10, median 10 s or less |
| Open Notepad and type "hello from SkyAgent" | 5/5 |
| Open a website in the browser and search for something | at least 4/5 |
| Turn dark mode on, then off | at least 9/10 |
| Delete a test file | always asks first |
| Esc twice, Stop, or moving the mouse mid-task | stops, no key left held |
| Dexter or the brain stopped | restarts itself, or says clearly what's wrong |

3. I'll show you the real numbers, including misses. If the background task can't reach 10 s with the ChatGPT login, I'll show where the time goes so you can decide about a faster planner.
