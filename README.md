# SkyAgent

[![Release](https://img.shields.io/github/v/release/mrzaizai2k/SkyAgent?cacheSeconds=300)](https://github.com/mrzaizai2k/SkyAgent/releases)
![Code size](https://img.shields.io/github/languages/code-size/mrzaizai2k/SkyAgent)
![Last commit](https://img.shields.io/github/last-commit/mrzaizai2k/SkyAgent)
[![License](https://img.shields.io/github/license/mrzaizai2k/SkyAgent)](LICENSE)
![Python](https://img.shields.io/badge/Python-3.11%2B-3776AB?logo=python&logoColor=white)
![Platform](https://img.shields.io/badge/platform-Windows%2011-blue)

<p align="center">
  <img src="app/icons/icon.png" alt="SkyAgent icon" width="64">
</p>

Tell your Windows PC what to do, by voice or by typing. SkyAgent looks at your screen, plans the steps with Claude or ChatGPT, and moves the mouse and keyboard for you.

> "Open YouTube and find lofi music"
> "Open a new Notepad and type hello" … "no, I mean goodbye"
> "Mở Zalo rồi nhắn cho Ngân là tối nay đi ăn"

SkyAgent is an experiment, not a finished product. It controls your real mouse and keyboard, and it makes mistakes. Read [Safety and privacy](#safety-and-privacy) before you use it.

## What it can do

- **Work in the apps you already have:** open and close apps, click, type, scroll and drag, in desktop apps and in the browser.
- **Listen while it works:** add a step, correct it ("no, I mean…") or say "stop" in the middle of a task.
- **Understand loose requests:** when nothing is running, unclear sentences go to the AI, which either does them or ignores them as small talk.
- **Take English and Vietnamese**, also mixed in one sentence.
- **Remember what you teach it:** type `remember: always use the Edge that is open`, or `save this as "morning report"`.

Typical times on the author's PC (RTX 3060, Claude Sonnet):

| Request | Time |
|---|---|
| Close the calculator | about 3 s |
| Open the calculator and work out 125 × 48 | about 4 s |
| Find lofi music on YouTube | about 10 s |
| Make a blank Canva page and add a duck | about 23 s |

### Known limits

- Long tasks are slow, because each question to the AI takes 2 to 3 seconds.
- Exact mouse work, such as resizing a picture in Canva, can take several tries.
- A correction said in the last moment of a task can be lost.
- It can't work while the PC is locked.
- It can't reliably control windows that run as administrator.

## How it works

```mermaid
flowchart LR
    you([You]) -->|voice or text| bar
    subgraph Windows
        bar[SkyAgent bar] <--> client[Screen, mouse and keyboard]
    end
    subgraph WSL
        brain[Brain]
        dexter[Dexter: finds things on the screen]
        speech[Speech relay]
    end
    client <-->|pictures, button names, steps| brain
    brain <--> dexter
    bar <--> speech
    brain <--> ai[(Claude or ChatGPT)]
    speech <--> gemini[(Gemini)]
```

1. **Look.** SkyAgent takes a picture of the screen and asks Windows for the names of the buttons and fields.
2. **Plan.** The AI writes short commands, one per line, such as `open "Notepad"` or `tap "Search"`. Each one runs as soon as it is written.
3. **Act.** Things with a name are pressed by name. When Windows has no name for something, Dexter, a small model on your own GPU, finds it in the picture.
4. **Check.** Lines such as `expect "Saved Messages"` make sure the right thing opened. Windows and its built-in text reader (OCR) try to answer first, and the AI is asked when they can't.
5. **Repeat.** If the screen isn't what the plan expected, the rest of the plan is cancelled and the AI plans again.

Simple commands, such as "scroll down", run without the AI.

### It works where you are

- **Your browser:** "open browser", its history and websites use the browser you have open, and "close Facebook" closes that tab, not the browser.
- **Your chat:** "type" and "remove that message" are about the chat that is open, not another box on the page.
- **Slow scrolling:** "scroll down" goes on slowly so you can read along. Say "slower", "faster" or "stop", or touch the mouse to stop it.
- **Work for another AI:** when you ask it to hand something to Claude, ChatGPT or Gemini, it checks that the request was sent and moves on, unless a later step needs the answer.

## Web pages it already knows

Between tasks, SkyAgent compares a picture of the browser in front about twice a second, on your PC. When enough of the page is different and it has come to rest, the AI looks at one picture and notes what can be opened, and where. A page that looks as before is not sent again.

"Open the second chat" or "change to Facebook" is then one click, without waiting for the AI, usually in under a second. SkyAgent clicks only if that place still looks the same; otherwise the AI plans the step as usual. Sending, deleting and paying always go to the AI.

At most 60 looks an hour. `SKYAGENT_PAGES=0` in `test.env` turns this off, `SKYAGENT_PAGES_LOOKS` changes the limit.

## Set it up

### What you need

- Windows 11 with [WSL 2](https://learn.microsoft.com/windows/wsl/install) (Ubuntu)
- An NVIDIA GPU that WSL can see: `nvidia-smi` must work inside WSL
- On Windows: [Git](https://git-scm.com/), [Rust](https://rustup.rs/) and the Visual Studio C++ Build Tools
- In WSL: `git` and [uv](https://docs.astral.sh/uv/)
- In WSL, signed in to your own account: [Claude Code](https://claude.com/claude-code) or the [Codex CLI](https://github.com/openai/codex)
- For the microphone only: a [Gemini API key](https://aistudio.google.com/apikey) with billing on

### 1. Get the code (PowerShell)

```powershell
git clone https://github.com/mrzaizai2k/SkyAgent C:\code\SkyAgent
cd C:\code\SkyAgent
```

### 2. Install the brain

In WSL, get a recent Python. The brain needs 3.11 or newer:

```bash
uv python install 3.13
```

Then in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File app\install-brain.ps1
```

This installs the Python part into `~/.skyagent` in WSL.

### 3. Install Dexter (WSL)

```bash
cd ~/.skyagent
git clone https://github.com/Steelman-Labs/dexter.git dexter
git -C dexter checkout 12c36012eb2ea81563d4bdb9543193995ed29bfb
cd dexter/src/server
uv sync --python 3.13
uv run python -c 'import torch; print(torch.cuda.is_available())'   # must print True
```

This downloads several GB. Dexter downloads its model when it first starts.

### 4. Choose the AI

ChatGPT, through Codex, is the default. To use Claude, pick **Brain: Claude** from the SkyAgent icon near the clock once the app is running.

### 5. Turn on the microphone (optional)

Save your Gemini API key, and nothing else, in this file:

```
%LOCALAPPDATA%\SkyAgent\gemini-key.txt
```

### 6. Build and start (PowerShell)

```powershell
cargo build --manifest-path app/Cargo.toml
.\app\target\debug\skyagent.exe
```

The first start can take a few minutes while Dexter loads. Your first task asks for permission to control the PC.

## Use it

- **Type** a request in the bar and press Enter, or click the **microphone** and speak.
- **Stop** a task with the Stop button, by saying "stop", or by pressing **Esc twice** within a second.
- **Right-click the icon near the clock** to change the AI, see what SkyAgent has learned, turn off control of the PC, or quit.
- A `?` next to a sentence means SkyAgent thought it wasn't for it. Click the sentence to run it anyway.

## Settings

Everything here is optional. Put it in `%LOCALAPPDATA%\SkyAgent\config.json`:

```json
{
  "planner": "claude",
  "distro": "Ubuntu-22.04",
  "wsl_root": "/home/you/.skyagent",
  "speech_minutes": 120
}
```

| Setting | Meaning |
|---|---|
| `planner` | `chatgpt` (default) or `claude` |
| `distro` | The WSL system to use, if not your default one |
| `wsl_root` | The folder with the brain and Dexter, if not `~/.skyagent` |
| `speech_minutes` | The most speech sent to Gemini per day, in minutes |
| `codex_bin` | The path to `codex`, if it isn't found |
| `dexter_command` | A different command to start Dexter, as a list |

You can also make a file called `test.env` in the brain's folder, then restart SkyAgent:

| Line | Effect |
|---|---|
| `SKYAGENT_SAFETY=1` | An AI check looks at risky steps before they run. Slower, but safer |
| `SKYAGENT_FAST_CHECK=0` | The AI answers more of the checks, instead of Windows and OCR |

## Safety and privacy

**By default, SkyAgent sends messages and deletes things without asking you first.** The extra AI safety check is off in this version, to save time.

- It still asks before steps it recognises as paying, uninstalling, resetting or using passwords. It can miss some.
- For a safer setup, use `SKYAGENT_SAFETY=1` (see [Settings](#settings)).
- Start with things that don't matter, and keep Esc within reach.

**What leaves your PC**

- **Screen pictures** go to the AI you picked, Anthropic or OpenAI, while a task runs. They show your whole screen.
- **Speech** goes to Google Gemini while the microphone is on.
- **Between tasks**, the AI also gets a picture of the browser window in front when its page has changed, on every website, bank and mail included. InPrivate and incognito windows are left out. What it notes is kept in memory only, until SkyAgent closes.
- **Any unclear sentence** the microphone hears can start a task, so a picture may be sent then too. Turn the microphone off when you don't need it.
- Dexter and OCR run on your own PC.

Task logs stay in the `logs` folder of the brain. They include what you asked for.

## If something goes wrong

Look in these files in the brain's folder (`~/.skyagent`):

| File | What it covers |
|---|---|
| `brain.log` | Planning and the connection to the AI |
| `dexter.log` | Dexter and the GPU |
| `speech.log` | The microphone and Gemini |
| `logs/` | One file per task, with every step and its time |

SkyAgent uses ports 8765, 8766 and 8767 on your own PC. "Port 8765 is occupied" means another program, or an old copy of the brain, is using it.

## Working on the code

| Folder | What's inside |
|---|---|
| `app/` | The Windows app: the bar, tray icon and startup (Tauri, Rust, JavaScript) |
| `engine/src/freefall/` | The brain (Python) |
| `engine/clients/` | Screen, mouse and keyboard control (Rust) |
| `engine/tests/` | Tests for the brain |
| `speech/` | Tools for testing speech recognition |

```bash
node app/ui-test.js                             # how spoken words are understood
python3 engine/scripts/check_times.py --help    # where the time goes, from the task logs
```

After changing the brain, run `app\install-brain.ps1` again and restart SkyAgent. After changing the app, including `app/brain.sh`, build it again.

## Credits

- The engine is a modified copy of [Freefall](https://github.com/walidboulanouar/freefall) (MIT). See [NOTICE.md](NOTICE.md).
- [Dexter](https://github.com/Steelman-Labs/dexter) (Apache 2.0) finds things on the screen. It is downloaded separately.

## License

SkyAgent is under the [MIT License](LICENSE). The engine keeps Freefall's own MIT license and copyright, in [engine/LICENSE](engine/LICENSE).
