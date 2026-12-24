"""Per-run bridge from the streaming planner to an acknowledging client."""

import asyncio
import base64
import json
import math
import os
import re
import uuid
from collections import Counter
from contextlib import suppress
from io import BytesIO
from statistics import fmean, median

from PIL import Image
from .. import draw
from ..act.quartz import DryRunBackend
from ..act.executor import Executor, ExecResult
from ..brain.loop import NOTHING_DONE, STOPPED_BEFORE_SEND, Brain
from ..clock import ActionTiming
from ..commands import COORD_VERBS, ELEMENT_REF_VERBS, GUIDE_VERBS, MUTATING, Command, describe_command, element_name, parse_line, quote
from ..elements import TEXT_FIELDS, _clean_text
from ..platforms import resolve_platform
from ..act.keys import normalize_key
from ..safety.gate import MODIFIER_KEYS, SafetyGate, _unside, Verdict
from ..safety.judge import ALWAYS_ASK, DELETES, judge
from ..tasks.routines import Recording
from ..tasklog import TaskLog
from ..instant import is_browser
from . import area, fastcheck
from .steer import STEER_VERBS, Steering, is_message_box, message_box


def target(cmd, frame):
    if cmd.verb in ELEMENT_REF_VERBS:
        el = cmd.args["element"]
        return dict(x=el["x"] + el["w"] // 2, y=el["y"] + el["h"] // 2, display=frame.meta.get("display", 0))
    if cmd.verb not in COORD_VERBS:
        return None
    a = cmd.args
    return dict(
        x=a.get("x", a.get("x1")),
        y=a.get("y", a.get("y1")),
        display=frame.meta.get("display", 0),
    )


CLIPBOARD_NOTICE = "I copied a picture to your clipboard. It replaced what you had copied before."

# Windows Drive types one character per SendInput call with a 15 ms pause
# (keys.rs TYPE_GAP_MS, public #939, #1129): 1,000 characters take about 15 s,
# inside the 30 s the brain waits for a command. A longer line is refused here
# before it gets a command id, and the model is told to split it.
WINDOWS_DRIVE_TYPE_CHARS = 1_000


def type_too_long(cmd: Command, mode: str, platform: str | None) -> str | None:
    """The refusal for a Windows Drive `type` line over
    WINDOWS_DRIVE_TYPE_CHARS characters, else None."""
    if cmd.verb != "type" or mode != "drive" or resolve_platform(platform) != "windows":
        return None
    n = len(cmd.args.get("text", ""))
    if n <= WINDOWS_DRIVE_TYPE_CHARS:
        return None
    return (
        f"type of {n} characters refused: Windows Drive types at most {WINDOWS_DRIVE_TYPE_CHARS} "
        f"characters in one type line. Nothing was typed. Split the text into type lines of at most "
        f"{WINDOWS_DRIVE_TYPE_CHARS} characters each."
    )


def crop_png(frame, a):
    """`copy X Y W H`: that region of `frame` as a base64 PNG with its size,
    clipped to the frame, or None when nothing of it is inside."""
    try:
        img = Image.open(BytesIO(frame.jpeg))
        box = (max(0, a["x"]), max(0, a["y"]), min(img.width, a["x"] + a["w"]), min(img.height, a["y"] + a["h"]))
        if box[2] - box[0] < 2 or box[3] - box[1] < 2:
            return None
        crop = img.crop(box).convert("RGB")
        buf = BytesIO()
        crop.save(buf, "PNG")
    except Exception:
        return None
    return dict(png=base64.b64encode(buf.getvalue()).decode("ascii"), width=crop.width, height=crop.height)


# Coordinate lines that post no input and read the turn's own frame (the
# brain crops inspect's zoom from it before the client runs the line): a
# screen that changed since cannot make them act on the wrong thing.
READS_ITS_FRAME = frozenset({"inspect"})


# How much a target may differ between two pictures and still be the same thing:
# the picture's own compression noise, or a slight highlight under the pointer.
SAME_SHIFT = 24  # the whole spot became this much lighter or darker (0..255)
SAME_NOISE = 6.0  # mean difference once that shift is taken out
AROUND = (64, 28)  # half size of the wider spot, which must hold still too


def _spot(im, box) -> bytes:
    """That part of a picture in gray, clipped to the picture."""
    x0, y0, x1, y1 = box
    return im.crop((max(0, x0), max(0, y0), min(im.width, x1), min(im.height, y1))).convert("L").tobytes()


def _alike(a: bytes, b: bytes) -> tuple[bool, str]:
    if len(a) != len(b) or not a:
        return False, "outside the picture"
    diff = [q - p for p, q in zip(a, b)]
    shift = median(diff)
    left = fmean(abs(d - shift) for d in diff)
    return abs(shift) <= SAME_SHIFT and left <= SAME_NOISE, f"shift {shift:.0f}, difference {left:.1f}"


def is_search_box(el) -> bool:
    """A box where new text replaces the old: a search field or a combo box."""
    role, name = el.get("role"), str(el.get("name") or "")
    return role == "combobox" or (role == "field" and bool(re.search(r"\b(search|find|tìm)\b", name, re.I)))


def stale(cmd, frame, latest, now) -> str:
    """Why the target can no longer be trusted, "" when it still can."""
    if cmd.verb in ELEMENT_REF_VERBS:
        return ""  # the client re-reads the element itself before acting
    if cmd.verb in READS_ITS_FRAME:
        return ""  # posts no input; its zoom comes from the turn's own frame (public #938)
    point = target(cmd, frame)
    if not point or latest is frame or now - frame.t <= 1.5:
        return ""
    if (frame.width, frame.height, frame.meta.get("display")) != (
        latest.width,
        latest.height,
        latest.meta.get("display"),
    ):
        return "the screen size or display changed"
    if frame.jpeg == latest.jpeg:
        return ""
    x, y = point["x"], point["y"]
    u, v = cmd.args.get("x2", x), cmd.args.get("y2", y)

    def box(dx, dy):
        return (min(x, u) - dx, min(y, v) - dy, max(x, u) + dx + 1, max(y, v) + dy + 1)

    with Image.open(BytesIO(frame.jpeg)) as old, Image.open(BytesIO(latest.jpeg)) as new:
        near = box(8, 8)
        if old.crop(near).tobytes() == new.crop(near).tobytes():
            return ""
        if "x2" in cmd.args:
            return "something changed along the drag"  # too large an area to judge by its average
        # Not the same to the last pixel. In the same window, with the same
        # look here and around it, it is still the same target.
        if frame.meta.get("foreground") != latest.meta.get("foreground"):
            return "the target changed and another window is in front"
        same, how = _alike(_spot(old, near), _spot(new, near))
        if not same:
            return f"the target changed ({how})"
        same, how = _alike(_spot(old, box(*AROUND)), _spot(new, box(*AROUND)))
        return "" if same else f"what is around the target changed ({how})"


def _reported_name(name: str) -> str:
    """A client's held-key name as the gate names it: mouse_left -> mouse,
    ctrl -> control, alt -> option, win -> cmd, rightctrl -> control. A name
    normalize_key does not know stays as sent, lowercased."""
    k = name.strip().lower()
    if k.startswith("mouse"):
        return "mouse"
    return _unside(normalize_key(k) or k)


class WireGate(SafetyGate):
    def __init__(self, session, decider):
        self.s = session
        cfg = session.cfg
        live = session.mode != "dry-run"
        super().__init__(
            decider,
            live=live,
            confirm=self.ask,
            threshold=cfg.risk_threshold,
            timeout_s=cfg.risk_timeout_s,
            # risk_check = "off" only applies to dry runs. In background and
            # drive mode, sends, deletes, purchases, payments and credentials
            # are always risk-checked, whatever the config file says; they ask
            # first unless the user turned confirmations off in the app.
            mode=cfg.risk_check if not live else "mutating",
            confirmations=getattr(session, "confirmations", True),
            platform=getattr(session, "platform", None),
            fast_path=cfg.risk_fast_path,
        )

        self.held = session.held
        self.line = session.typed_line
        self.redirect = ""  # why the last step was aimed at the wrong place
        self.redirects = 0
        self.typed = ""  # set by the brain while the place it was typed in is checked
        self.judge_provider = None
        if live and os.environ.get("SKYAGENT_JUDGE") == "1":
            from ..providers import get_provider

            self.judge_provider = get_provider(cfg.provider, cfg)
            self.judge_provider.answer_only = True

    def reported_held(self) -> set[str]:
        """Keys the client says are down (client.state `held`), named as the
        gate names them (mouse_left is the mouse). The Windows and Linux
        clients send ctrl, alt and win, the gate's rules say control, option
        and cmd, so each name goes through normalize_key and loses its side
        (rightctrl is control). A report the gate cannot read counts as every
        modifier held."""
        names = self.s.state.get("held") or []
        if not isinstance(names, list) or not all(isinstance(k, str) for k in names):
            return set(MODIFIER_KEYS)
        return {_reported_name(k) for k in names}

    # The gate's own held set holds only keys it approved; the client
    # reports what is really down. After a desync (a reconnect with cmd
    # still down, the set cleared on Paused or Listening) either can miss a
    # key, so a key either one holds counts: `press delete` under a reported
    # cmd asks like `press cmd+delete`.
    def held_keys(self, held=()):
        return super().held_keys(set(held) | self.reported_held())

    def mouse_held(self, held=()):
        return super().mouse_held(set(held) | self.reported_held())

    async def focus_ok(self, cmd, verdict) -> bool:
        """Only the keyboard focus was in doubt, and the client, which can
        read it exactly, says it is a field this line is safe in. The client
        answers `check_focus` itself; the user sees nothing."""
        if verdict.reason != "the focused element is unknown" or self.held_keys() or self.mouse_held():
            return False
        if cmd.verb == "type" and all(ch.isprintable() for ch in cmd.args["text"]):
            return await self.box("text", cmd.raw)
        if cmd.verb != "press" or set(cmd.args["keys"]) != {"return"}:
            return False
        if await self.box("search", cmd.raw):
            return True
        # The chat or page was checked first, and the text just typed is in a
        # message box there: Return sends what the user asked for.
        if self.typed and await self.box("typed", self.typed[-300:]):
            if telemetry := getattr(self.s, "telemetry", None):
                telemetry.event("check", text="press return -> safe: Windows shows the typed text in the message box")
            return True
        return False

    async def typing_undoable(self, cmd, verdict, target) -> bool:
        """One plain line typed into a box Windows confirms (not a password):
        nothing is sent until Return, which is checked on its own. No AI look.
        Only when the risk score alone asked, never for a rule or a named target."""
        if cmd.verb != "type" or target or self.held_keys() or self.mouse_held():
            return False
        if not verdict.reason.startswith("risk ") or ALWAYS_ASK.search(verdict.reason):
            return False
        text = cmd.args["text"]
        if not text or any(not ch.isprintable() for ch in text):
            return False
        if not await self.box("text", cmd.raw):
            return False
        if telemetry := getattr(self.s, "telemetry", None):
            telemetry.event("check", text=f"type ({len(text)} characters) -> safe: Windows shows a text box has the keyboard")
        return True

    async def box(self, kind: str, summary: str) -> bool:
        """What Windows says about the box that has the keyboard. Answered by
        the app itself; the user sees nothing."""
        key = uuid.uuid4().hex
        return (
            await self.s.request(
                key,
                "confirm.request",
                5,
                confirm_id=key,
                cmd_id=self.s.cmd_id,
                summary=summary,
                countdown_s=5,
                check_focus=kind,
            )
            is True
        )

    sent_back: frozenset[str] = frozenset()  # steps the planner already got back once

    async def look(self, cmd, step, verdict):
        """Ask the model about the step on a picture taken after the last line."""
        s = self.s
        seen = s.ring.newest()
        # Wait for a newer picture only if something ran after this one was
        # taken: the first step of a plan is judged on the screen as it is,
        # with no 2 s wait for a picture that would show the same thing.
        acted = getattr(s, "acted_t", None)
        # An app takes a moment to draw what was just typed or pasted.
        if seen is not None and acted is not None and seen.t <= acted + DRAWN_S:
            left = max(0.0, acted + DRAWN_S - s.clock.now())
            await s.ring.wait_for(lambda f: f.t > acted + DRAWN_S, left + 0.3)
        task = s.tasks.get(s.current) if s.current else None
        for again in (True, False):
            frame = s.ring.newest()
            judged = await judge(
                self.judge_provider,
                task=self.said() or (task.title if task else ""),
                step=step,
                reason=verdict.reason,
                frame=frame,
                taught=store.rules_text() if (store := s.learned()) else "",
                before=next((f"{q} -> {a}" for q, a, user in reversed(s.history) if user), "")
                if getattr(s, "follows_up", False)
                else "",
            )
            # Refused on a picture from right after an action, and the screen
            # changed since: the app was still drawing, so look once more.
            now = s.ring.newest()
            early = acted is not None and frame is not None and frame.t - acted < 1.5
            if judged.verdict == "ok" or not (again and early and now is not None and now.jpeg != frame.jpeg):
                break
        if telemetry := getattr(s, "telemetry", None):
            telemetry.event("check", text=f"safety: {step} -> {judged.verdict}: {judged.say} (why: {verdict.reason})")
        return judged

    def serious(self, cmd, verdict) -> bool:
        """It pays, uninstalls or the like: by the gate's rule, or by the name
        of what is pressed. A long name is content, not a button. A Delete
        button is left to the app, which asks itself; a typed command is not."""
        if CONTENT_TARGET.match(verdict.reason.removeprefix("target is ")):
            return False
        if cmd.verb in ("type", "el_type", "open", "say", "note"):
            return bool(ALWAYS_ASK.search(verdict.reason))

        def asks(text):
            return bool(ALWAYS_ASK.search(DELETES.sub("", text)))

        if asks(verdict.reason):
            return True
        names = re.findall(r'"([^"]*)"', f"{getattr(cmd, 'source', None) or ''} {describe_command(cmd)}")
        table = getattr(getattr(self.s, "elements", None), "latest", None)
        if cmd.verb in ("click", "double") and table is not None:
            x, y = cmd.args["x"], cmd.args["y"]
            hits = [
                el for el in table.elements.values()
                if el["x"] <= x < el["x"] + el["w"] and el["y"] <= y < el["y"] + el["h"]
            ]
            if hits:  # the smallest: Cancel in a box called "Delete message?" is Cancel
                names.append(element_name(min(hits, key=lambda el: el["w"] * el["h"])))
        # What Dexter was asked to click ("Click the Delete button in the menu").
        return any(len(n.split()) <= 6 and asks(n) for n in names) or asks(cmd.args.get("asked_for") or "")

    async def ask(self, cmd, verdict):
        s = self.s
        # Test version: no look by the model. What pays, uninstalls and the like
        # goes straight to the user.
        if fastcheck.safety_off() and not self.serious(cmd, verdict):
            if telemetry := getattr(s, "telemetry", None):
                telemetry.event("check", text=f"no safety look: {describe_command(cmd)} ({verdict.reason})")
            return True
        key = uuid.uuid4().hex
        await s.label("Waiting for you")
        # A floor on the target names what the line lands on: `press space
        # (button "Delete selected")`, `press #2 (button "OK" in dialog ...)`.
        target = (
            verdict.reason.removeprefix("target is ")
            if verdict.reason.startswith("target is ")
            else (verdict.reason if verdict.reason.startswith("the focused element") else "")
        )
        what = f"{cmd.raw} ({target})" if target else describe_command(cmd)
        held = " (held: " + ", ".join(sorted(self.held)) + ")" if self.held else ""
        say = ""
        if self.judge_provider is not None and not fastcheck.safety_off():
            if await self.typing_undoable(cmd, verdict, target):
                await s.label("Working")
                return True
            if await self.focus_ok(cmd, verdict):
                await s.label("Working")
                return True
            # A chat, file or text that merely mentions "delete" is not a
            # Delete button: the model looks at those instead.
            if CONTENT_TARGET.match(target) or not ALWAYS_ASK.search(verdict.reason):
                looked = await self.look(cmd, what + held, verdict)
                if looked.verdict == "ok":
                    await s.label("Working")
                    return True
                # Not run in both cases. The planner gets the reason and can put
                # it right; the user is asked when that does not help.
                fixable = looked.verdict == "wrong_target" or (looked.verdict == "unsure" and looked.say)
                # Once: the same step refused again and again helps nobody.
                if fixable and cmd.raw not in self.sent_back and self.redirects < MAX_REDIRECTS:
                    self.redirects += 1
                    self.sent_back = self.sent_back | {cmd.raw}
                    self.redirect = looked.say or "it would act in the wrong place"
                    await s.label("Working")
                    return False
                if looked.verdict == "unsure" and cmd.verb in ("click", "double") and not target:
                    # Never "allow click 1000 532?": nobody can answer that.
                    if self.redirects < MAX_REDIRECTS:
                        self.redirects += 1
                        self.redirect = 'it is unclear what is at that position. Use tap "name" instead.'
                        await s.label("Working")
                        return False
                say = looked.say
        approved = await s.request(
            key,
            "confirm.request",
            60,
            confirm_id=key,
            cmd_id=s.cmd_id,
            summary=(f"{say}\n\n" if say else "") + what + held,
            countdown_s=60,
        )
        await s.label("Working")
        if approved is True:
            s.allowed_t = s.clock.now()
        return approved is True

    async def finalize(self, cmd, v):
        v = self.ordered_verdict(cmd, v)
        s = self.s
        await s.emit(
            "computer.safety.finished",
            cmd_id=s.cmd_id,
            outcome="block" if v.action == "deny" else v.action,
            risk=v.risk,
            reason=v.reason,
        )
        return await super().finalize(cmd, v)


class DryRunOnly(ValueError):
    """A scripted (fake:) planner asked to act outside dry-run."""

    MESSAGE = (
        "The Demo model is scripted and runs in dry-run only. "
        "Switch to Dry-run, or pick a real model for Background or Drive."
    )

    def __init__(self, message: str = MESSAGE):
        super().__init__(message)


# How the apps name each keyed vendor (Settings > Models).
VENDOR_NAMES = {
    "openrouter": "OpenRouter",
    "openai": "OpenAI",
    "anthropic": "Anthropic",
    "gemini": "Gemini",
    "deepseek": "DeepSeek",
    "vercel": "Vercel AI Gateway",
    "typesafe": "Typesafe",
}


class MissingKey(ValueError):
    """The chosen model needs an API key that is not set (code `missing_key`).

    The message leads with "No key for <provider>." so it survives the Mac
    overlay's 40 characters."""

    def __init__(self, vendor: str, env: str, platform: str | None = None):
        """`platform`: the client's, from session.create (the Mac app sends none)."""
        self.vendor, self.env = vendor, env
        name = VENDOR_NAMES.get(vendor, vendor)
        if os.environ.get("FREEFALL_APP_KEYS") is not None:
            # Freefall.app started this brain (cli.APP_KEYS_ENV) and strips
            # inherited keys from it: a variable would never reach it.
            super().__init__(f"No key for {name}. Paste it in Settings > Models.")
        elif platform == "windows":
            # The Windows client has no settings screen. The brain keeps the
            # user's environment, and setx keeps the key for every later start.
            super().__init__(f"No key for {name}. Run setx {env} <your key> in a terminal, then start Freefall again.")
        elif platform == "linux":
            super().__init__(f"No key for {name}. Run export {env}=<your key>, then start Freefall from that terminal.")
        else:
            super().__init__(f"No key for {name}. Add it in Settings > Models, or export {env}=<your key>.")


SCRIPTED_VENDORS = {"fake"}


def scripted(spec: str | None) -> bool:
    """True for providers that replay a fixed script instead of looking at the screen."""
    return (spec or "").partition(":")[0].strip().lower() in SCRIPTED_VENDORS


class WireSink(Executor):
    def __init__(self, session, scripted=False):
        super().__init__(DryRunBackend(), session.clock)
        self.s = session
        # Set when a scripted planner drives this sink: its lines never leave dry-run.
        self.scripted = scripted
        self.clipboard_said = False
        # The brain's stop check (SessionBrain sets it): asked again after the
        # last await before a line is posted.
        self.stopping = lambda: False
        self.releasing = lambda: False

    async def latest_of(self, frame):
        """Keys belong to a window, not to one picture of it: the newest
        picture while the same window is in front. The client compares the
        window again before it posts. The question to the user covers the
        window for a moment; the app answers yes only with it back in front."""
        s = self.s
        front = frame.meta.get("foreground")
        asked = getattr(s, "allowed_t", 0.0)
        if front and asked > frame.t:
            f = await s.ring.wait_for(lambda x: x.t > asked and x.meta.get("foreground"), 1.0)
            if f is not None and f.meta["foreground"][1] == front[1]:
                return f
        newest = s.ring.newest()
        return newest if front and newest is not None and newest.meta.get("foreground") == front else frame

    def acted(self, cmd) -> None:
        """look() waits for a picture taken after this."""
        if cmd.verb in MUTATING:
            self.s.acted_t = self.s.clock.now()

    def refused(self, cmd, why: str) -> None:
        if telemetry := getattr(self.s, "telemetry", None):
            telemetry.event("check", text=f"{cmd.verb} refused: {why}")

    async def execute(self, cmd, frame):
        s = self.s
        if self.scripted and not s.scripted_ok(s.mode):
            return ExecResult(cmd, error="dry_run_only")
        if s.mode == "guide" and cmd.verb not in GUIDE_VERBS:
            # The brain refuses these first; this holds even if a caller skips it.
            return ExecResult(cmd, error="guide_mode: Guide never acts")
        if cmd.verb == "say":
            await s.emit("say", text=cmd.args["text"])
        if cmd.verb == "task":
            await s.publish_tasks()
        if s.local:
            s.sent_cmd_id = s.cmd_id  # runs here, in the brain: not withdrawn
            self.acted(cmd)
            res = await super().execute(cmd, frame)
            if cmd.verb == "scroll" and res.error is None:
                s.last_scroll = (s.clock.now(), cmd.args["dx"], cmd.args["dy"])
            return res
        s.validate_mode(s.mode)
        if cmd.verb in ("type", "press") and s.screen_drive:
            frame = await self.latest_of(frame)
        if why := stale(cmd, frame, s.ring.newest(), s.clock.now()):
            self.refused(cmd, why)
            return ExecResult(cmd, error="stale_target")
        if cmd.verb == "inspect":
            await s.emit("ink.draw", shape="rect", params=cmd.args, color="#4285ff", ttl_ms=1200)
        item = dict(
            cmd_id=s.cmd_id,
            line=cmd.raw,
            seq=frame.seq,
            frame_seq=frame.seq,
            mode=s.mode,
        )
        if cmd.args.get("foreground_only"):
            item["foreground_only"] = True
        if point := target(cmd, frame):
            item["target"] = point
        if cmd.verb == "copy":
            # The picture is cut from the frame the model looked at, so it is
            # exactly what it asked for and nothing the client did not send.
            image = crop_png(frame, cmd.args)
            if image is None:
                return ExecResult(cmd, error="bad_command: nothing to copy in that region")
            item["image"] = image
        if cmd.verb in ELEMENT_REF_VERBS:
            if cmd.args.get("table") is None:
                return ExecResult(cmd, error="no element table")
            # The client resolves #N in this table and re-reads the element.
            item["element"] = dict(table=cmd.args["table"], n=cmd.args["el"])
            if cmd.args.get("ax_only"):
                # The line took the gate's fast path: no click or keys at the
                # element's centre if AX focus fails (ax_focus_failed).
                item["ax_only"] = True
        decided = s.clock.now()
        await s.label("Working")
        if self.stopping():
            # A stop or interrupt landed while the label went out: post nothing.
            return ExecResult(cmd, error=STOPPED_BEFORE_SEND)
        if cmd.verb != "release" and not self.releasing() and s.frame_hold(frame) is not None:
            # A hold can arrive during the gate, confirmation or label. Even
            # after recovery this line still belongs to its pre-hold frame.
            return ExecResult(cmd, error=s.held_message())
        s.sent_cmd_id = s.cmd_id
        before = getattr(s, "acted_t", None)
        self.acted(cmd)
        reply = await s.request(s.cmd_id, "computer.commands", 30, cmds=[item])
        if not reply or reply.get("ok") is not True:
            error = (reply or {}).get("error") or "no acknowledgement"
            if error == "stale_target":
                s.acted_t = before  # the app sent nothing
                self.refused(cmd, "Windows: another window is in front, or something covers the target")
            return ExecResult(cmd, error=error)
        if cmd.verb in MUTATING:
            acked = s.acted_t = s.clock.now()  # typing takes a while: a picture from the middle of it is old
            s.acted.append((acked, cmd.verb, cmd.raw))
            s.action_times.append(
                dict(
                    line=cmd.raw,
                    frame_t=frame.t,
                    decided_t=decided,
                    posted_t=client_to_session(reply.get("at"), s.ring.newest()),
                    acked_t=acked,
                )
            )
        if cmd.verb == "copy" and s.mode != "dry-run" and not self.clipboard_said:
            # The picture replaced whatever the user had copied: say so, once per task.
            self.clipboard_said = True
            await s.emit("say", text=CLIPBOARD_NOTICE)
        if cmd.verb == "scroll":  # "again" / "a little more" repeat it (instant.py)
            s.last_scroll = (s.clock.now(), cmd.args["dx"], cmd.args["dy"])
        at = reply.get("at")
        client_t = (
            float(at) if isinstance(at, (int, float)) and not isinstance(at, bool) and math.isfinite(at) else None
        )
        result = ExecResult(cmd, posted_t=s.clock.now(), posted_client_t=client_t)
        observed = reply.get("observed")
        if cmd.verb == "open" and isinstance(observed, dict) and observed.get("open") in OPEN_KINDS:
            result.opened_kind = observed["open"]
        if cmd.verb == "open" and s.mode == "drive" and isinstance(observed, dict):
            display = observed.get("opened_app")
            if isinstance(display, str) and display.isprintable() and len(display) <= 256:
                result.opened_app = display
        return result


# Client refusals the planner can work around. Nothing was posted for any of
# them, so another turn is safe. A safety denial, a failed post or anything
# unknown still stops the task, and so does every refusal in Drive mode, where
# the real pointer and keyboard are in play.
# What a client's `observed.open` may say an `open` opened (docs/PROTOCOL.md).
OPEN_KINDS = frozenset({"app", "folder", "url", "draft"})

# `row "Mom: did you delete it?"`: content with a sentence for a name, not a control.
CONTENT_TARGET = re.compile(r'(?:row|cell|text|statictext) "(?:\S+\s+){4,}', re.I)
DRAWN_S = 0.4  # after an action, before the judge's picture
MAX_REDIRECTS = 3  # wrong places corrected per task before the user is asked

RECOVERY_HINTS = {
    "no_target_app": 'no app is receiving input yet. Write open "App name" for the app you need, or click '
    "inside one of its windows first; system-wide shortcuts such as Spotlight do not work here.",
    "open_not_found": "no app or folder has that name on this computer. Use the exact app name, or do the job "
    "in an app that is already open.",
    "close_not_found": "no installed app has that name. close takes the app's own name, not a page, chat or tab in it. "
    "Do not try close again for it: when its window is the one in front, write press alt+f4.",
    "close_not_open": "Windows found no open window of that app. If you see its window anyway, click the X in its corner, "
    "then look: some apps show their start window next, and that has an X too. Never open the app again to close it.",
    "close_still_open": "the app was asked to close but still has a window open: it may be asking whether to save. "
    "Never choose Save or Don't save for the user: if it asks that, tell the user with say.",
    "off_target_app": "this session is limited to one app, so another app or a folder cannot be opened. Do the "
    "task inside the shared app, or tell the user with say what you need them to share.",
    "element_disabled": "that element is disabled right now. Look at the screenshot for what must happen first.",
    "off_target_element": "that element is not in the app you are working in. Use the elements listed this turn.",
    "background_focus": "focusing that element would bring its app to the front, which Background mode never "
    "does. Click it by its position, or type into it with type #N; if it really needs focus, say so with say "
    "and ask the user to switch to Drive mode.",
}
CLIENT_SAID = ("open_not_found", "close_not_found", "close_not_open", "close_still_open")
SAME_FAILURES = 2  # the same open or close is not tried a third time
MAX_RECOVERIES = 2  # refusals in a row before the task stops
MAX_MISSES = 5  # the same where each one leads to a new plan
FOCUS_REPORT_LAG_S = 1.2  # a client.state this long after a focus move reflects it


def _cmd_serial(cmd_id) -> int:
    """c_000000000012 -> 12; 0 for anything else (no command run yet)."""
    if isinstance(cmd_id, str) and cmd_id.startswith("c_") and cmd_id[2:].isdigit() and len(cmd_id) <= 24:
        return int(cmd_id[2:])
    return 0


def recoverable(error, mode):
    """The planner hint for a client refusal it may recover from, else None."""
    if not isinstance(error, str):
        return None
    code = error.split(":")[0].strip()
    # Drive too for a name that matched nothing: nothing was opened or posted.
    if mode not in ("background", "dry-run") and not (mode == "drive" and code in CLIENT_SAID):
        return None
    return RECOVERY_HINTS.get(code)


def client_to_session(at, frame):
    """A client-clock time on the session clock, offset by the newest frame
    (its client timestamp vs when it reached the brain; on loopback the
    upload time, a few ms, is the error). None without both."""
    client_ts = frame.meta.get("client_ts") if frame is not None else None
    if not isinstance(at, (int, float)) or not isinstance(client_ts, (int, float)):
        return None
    return at + (frame.t - client_ts)


class SessionBrain(Steering, Brain):
    recording: Recording | None = None
    _recoveries = 0
    _lost_text = ""  # planned typing that never ran
    stops_on_refused_line = False  # _dispatch below stops or recovers on each line

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._said_no: Counter = Counter()  # lines the PC could do nothing with, this task
        if isinstance(self.executor, WireSink):
            self.executor.stopping = self._stopping
            self.gate.said = lambda: " ".join([self.task or "", *self.transcript])
            self.executor.releasing = lambda: self._releasing

    def phrases_changed(self) -> None:
        """Every phrase and how far it is, shown in the bar."""
        super().phrases_changed()
        s = self.executor.s
        if s.owner:
            rows = json.dumps(self.phrases.rows(), ensure_ascii=False)
            self._telling = asyncio.ensure_future(s.emit("computer.label.updated", label="phrases " + rows))

    def frontmost_app(self):
        """The client's last report (client.state); None in Private mode when
        another app is in front, or before the first report."""
        name = self.executor.s.state.get("frontmost_app")
        return name if isinstance(name, str) else None

    async def _request(self, turn, frame, table, feedback, hints):
        """Every plan is told where the user is now. Private: a chat's name."""
        if self.steering and (here := area.hint(table, is_message_box)):
            hints = [*hints, here]
            self.private_hints.append(here)
        return await super()._request(turn, frame, table, feedback, hints)

    def wrong_place(self, instruction, x, y):
        """Something "in the Tào Lao chat" is not on a post beside it."""
        chat = area.last_chat()
        if not self.steering or not area.about_chat(instruction, chat):
            return ""
        place = area.chat_area(self.elements.latest if self.elements else None, is_message_box)
        if place is None or area.inside({"x": x, "y": y, "w": 0, "h": 0}, place):
            return ""
        return (
            f"The click was not made: {x} {y} is outside the open chat {chat!r}. "
            f"That chat is between {place[0]} {place[1]} and {place[2]} {place[3]}: move the pointer over the message and use click X Y inside it."
        )

    def notes_app(self):
        """The target app when the session has one (input goes only there),
        else the app the client reports in front."""
        return self.executor.s.target_app or self.frontmost_app()

    def clicks_keep_app(self):
        """Keys go to the target's process whatever a click hits: Background
        mode with a target app, or Private capture (Drive posts keys to the
        target's pid there). In Drive with Screen capture, or without a
        target, keys follow the app in front or the app last pointed at, and a
        click on a covered part of a window moves them."""
        s = self.executor.s
        return bool(s.target_app) and (s.mode == "background" or bool(s.private_capture))

    async def front_bundle(self):
        """The bundle id the client reports for the app input goes to
        (client.state `frontmost_bundle`: in Private mode the target's, only
        while it is in front). Trusted only from a report whose focus was read
        after the last command this session sent finished (`after_cmd` is that
        command): an older one may name Notes while a scroll since sent keys
        to Slack (a move or scroll does not mark focus as moved). No report
        that fresh: None, and Return asks."""
        s = self.executor.s
        bundle = s.state.get("frontmost_bundle")
        if not isinstance(bundle, str) or len(bundle) > 255 or self.client_focus() is None:
            return None
        focus = s.state.get("ax_focus")
        if not isinstance(focus, dict) or _cmd_serial(focus.get("after_cmd")) != s.serial:
            return None
        return bundle

    def _note_focus_moved(self):
        # Kept on the session, not this brain: each task (and each Insert)
        # gets a new brain, and the client's report may predate any of them.
        super()._note_focus_moved()
        s = self.executor.s
        s.focus_moved_t = self._focus_moved_t
        s.focus_moved_serial = s.serial

    def client_focus(self):
        """The focused element of the target app (the frontmost app without
        one) from the client's last client.state `ax_focus`: {role, title,
        context?}, where context is the title and text of the dialog around
        it. Untrusted app text, read only by the safety gate.

        None when the report may predate the last line that moved focus.
        `after_cmd` names the last command the client had run when it started
        reading focus; a focus-moving line with a later id makes the report
        stale however recently it arrived (a slow read reports old focus).
        A report without `after_cmd` counts only before any line moved focus.
        Also, a report counts only once it arrived FOCUS_REPORT_LAG_S after
        that line ran."""
        s = self.executor.s
        if getattr(s, "state_t", 0.0) < getattr(s, "focus_moved_t", 0.0) + FOCUS_REPORT_LAG_S:
            return None
        f = s.state.get("ax_focus")
        if not isinstance(f, dict):
            return None
        after = _cmd_serial(f.get("after_cmd"))
        if after < getattr(s, "focus_moved_serial", 0) or after > s.serial:
            # Older than the last focus move, or naming a command this
            # session never sent (c_999999999999): not a report to trust.
            return None
        role, title, context = (_clean_text(f.get(k)) for k in ("role", "title", "context"))
        if not role:
            return None
        el = {"role": role[:64]}
        if title:
            el["title"] = title
        if context:
            el["dialog"] = context
        return el

    async def _click_on(self, el, cmd, timing, into_box=False):
        f = self.ring.newest()
        line = f"click {el['x'] + el['w'] // 2} {el['y'] + el['h'] // 2}"
        sub = parse_line(line, width=f.width, height=f.height, elements=self.table)
        if not isinstance(sub, Command):
            return
        sub.args["foreground_only"], sub.args["into_box"] = True, into_box
        now = self.clock.now()
        await self._dispatch(sub, ActionTiming(timing.turn, cmd.index, line, line_start_t=now, line_done_t=now), f)

    async def _select_all_in(self, cmd, timing):
        """Click the box and select what is in it. The same text as a plain
        `type`, which then replaces the selection."""
        await self._click_on(cmd.args["element"], cmd, timing)
        if self._stopping() or self._refused_turn:
            return None
        f = self.ring.newest()
        now = self.clock.now()
        keys = parse_line("press ctrl+a", width=f.width, height=f.height)
        await self._dispatch(keys, ActionTiming(timing.turn, cmd.index, keys.raw, line_start_t=now, line_done_t=now), f)
        plain = parse_line(f"type {quote(cmd.args['text'])}", width=f.width, height=f.height, index=cmd.index)
        return plain if isinstance(plain, Command) else None

    async def _into_message_box(self, cmd, timing):
        """Text typed while nothing has the keyboard is lost. When Windows says
        no box is selected and the window has one message box, click it first."""
        _, table = await self._fresh_table()
        el = message_box(table)
        if el is None or el.get("focused") or await self.gate.box("text", "type"):
            return
        self._log("check", text="no box has the keyboard, clicking the message box first")
        self.table = table
        await self._click_on(el, cmd, timing, into_box=True)

    async def _retry_miss(self, frame):
        self._done_summary = None
        self._refused_turn = True
        self.interrupt("target missed")
        if self._recoveries >= (MAX_MISSES if self.steering else MAX_RECOVERIES):
            self.killswitch.trigger("target missed too often" if self.steering else "target missed after two retries")
            return
        self._recoveries += 1
        if self._recoveries == 2:
            self.use_strong("two misses in a row")
        self.feedback.append("Target missed or changed. Check the fresh frame and retry this step.")
        if not await self.ring.wait_for(lambda f: f.seq > frame.seq, 5):
            self.killswitch.trigger("no fresh frame")

    async def _finalize(self, cmd, assessed):
        """What sends, deletes or posts waits until the planner has read
        everything the user said: the last words may change it."""
        risky = assessed.action == "confirm" and not self._releasing
        if risky and self._unread:
            return self._read_first(cmd)
        verdict = await super()._finalize(cmd, assessed)
        if risky and self._unread and verdict.action != "deny":
            return self._read_first(cmd)
        return verdict

    def _read_first(self, cmd):
        self._log("check", text=f"{cmd.raw} waits: the user said more, the planner reads it first")
        self.feedback.append(
            f"{cmd.raw} did NOT run yet: the user said more meanwhile. Read all parts, then go on: "
            "do it now if it is still right, or change it first."
        )
        self._message_interrupt = True
        self.interrupt("message")  # the line is skipped, not refused
        return Verdict("allow", "waits for the planner")

    def _not_run(self, cmd):
        super()._not_run(cmd)
        if cmd.verb in ("type", "el_type"):
            self._lost_text = cmd.args["text"]

    def _finish_timing(self, timing):
        super()._finish_timing(timing)
        if not isinstance(self.telemetry, TaskLog):
            return  # steps are for SkyAgent's own log, which hides typed text
        x = timing.extra
        start, end = timing.line_done_t, timing.dispatched_t
        self._log(
            "step",
            command=timing.command,
            verdict=x.get("skipped") or ("not allowed" if x.get("verdict") == "deny" else "ok"),
            error=x.get("error"),
            took=end - start if start is not None and end is not None else None,
        )

    async def _key_frame(self, cmd, frame):
        """Keys go to the window in front. After our own action that window may
        be a new one, so the line is tied to the first picture that shows it;
        the client refuses it when yet another window comes to the front."""
        s = self.executor.s
        if cmd.verb not in ("type", "press", "point") or not s.screen_drive:
            return frame
        if not self._unchecked:
            # Nothing done since `expect` held: the window it was read from.
            return self._seen or frame
        after = self._last_dispatch_t
        if after is None:
            return frame
        if self._loading and self._last_did.startswith("open "):
            was = frame.meta.get("foreground")
            f = await self.ring.wait_for(lambda x: x.t > after and x.meta.get("foreground") not in (None, was), 2.5)
        else:
            f = await self.ring.wait_for(lambda x: x.t > after and x.meta.get("foreground") is not None, 1.5)
        newest = self.ring.newest()
        if f is not None and newest is not None and newest.meta.get("foreground") is not None:
            f = newest
        return f or newest or frame

    async def _dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        if self.steering and cmd.verb in ("open", "close") and self._said_no[cmd.raw] >= SAME_FAILURES:
            if assessment is not None:
                assessment.cancel()
            return await self.new_plan(
                cmd, timing, f"{cmd.raw} was not run again: it already failed {SAME_FAILURES} times for the same reason. "
                "Do it another way, or tell the user with say what does not work"
            )
        await self._dispatch_line(cmd, timing, frame, assessment, plan)
        if str(timing.extra.get("error")).split(":")[0].strip() in NOTHING_DONE:
            self._said_no[cmd.raw] += 1
        elif cmd.verb == "open" and timing.extra.get("verdict") == "allow" and not timing.extra.get("error"):
            self._said_no.clear()  # there is a window to close now

    async def _dispatch_line(self, cmd, timing, frame, assessment=None, plan=None):
        if cmd.verb in STEER_VERBS and not self.refuses(cmd):
            return await self.steer(cmd, timing, frame, assessment)
        if cmd.verb == "done" and self.steering and self.handed_to and self.handed_to.casefold() in cmd.args["text"].casefold():
            cmd.args["text"] = f"Handed to {self.handed_to}. Its answer will be in its own window."
        if (
            cmd.verb == "close" and self.steering and (is_browser(cmd.args["text"]) or area.names_browser(cmd.args["text"]))
            and not area.may_close_browser(self.gate.said(), cmd.args["text"])
        ):
            if assessment is not None:
                assessment.cancel()
            return await self.new_plan(
                cmd, timing, f"{cmd.raw} would close every page in the browser, and the user did not ask for that. A site "
                "or a page is a tab: tap its tab, then press ctrl+w"
            )
        if cmd.verb == "done" and self.done_too_early():
            self._not_run(cmd)
            if assessment:
                assessment.cancel()
            timing.extra["verdict"], timing.extra["skipped"] = "allow", "not accepted yet"
            self._finish_timing(timing)
            self._log("check", text="done refused: nobody has looked at the screen since the last action")
            self.feedback.append(
                "done was not accepted: you acted after that screenshot was taken. Look at this new one. "
                "If the result is visible in the right place, reply with done alone; otherwise continue."
            )
            return
        if cmd.verb == "done" and self.steering and (lost := self._lost_text) and not self._stopping():
            # Said once: the planner looks again and types it, or finds it there.
            self._lost_text = ""
            self._not_run(cmd)
            if assessment:
                assessment.cancel()
            timing.extra["verdict"], timing.extra["skipped"] = "allow", "not accepted yet"
            self._finish_timing(timing)
            self._log("check", text="done refused: the text of this task was never typed")
            self.feedback.append(
                f"done was not accepted: your line that types {lost[:80]!r} never ran. Look for that text on the "
                "screen now. Type it if it is still needed and not there; reply with done only if it is there or no longer needed."
            )
            return
        if self.steering and cmd.verb == "el_type" and is_search_box(cmd.args["element"]):
            # The last search is still in it: a new one replaces it.
            replacing = await self._select_all_in(cmd, timing)
            if self._stopping() or self._refused_turn or replacing is None:
                self._not_run(cmd)
                return
            cmd = replacing
        elif (
            self.steering and cmd.verb == "el_type" and cmd.args["element"]["role"] in TEXT_FIELDS
            and is_message_box(element_name(cmd.args["element"]))
        ):
            # Focused by name, some chats lose the text: a real click first.
            await self._click_on(cmd.args["element"], cmd, timing, into_box=True)
            if self._stopping() or self._refused_turn:
                self._not_run(cmd)
                return
            f = self.ring.newest()
            plain = parse_line(f"type {quote(cmd.args['text'])}", width=f.width, height=f.height, index=cmd.index)
            cmd = plain if isinstance(plain, Command) else cmd
        elif cmd.verb == "type" and self.steering and cmd.args.get("el") is None:
            await self._into_message_box(cmd, timing)
            if self._stopping() or self._refused_turn:
                self._not_run(cmd)
                return
        self.gate.typed = self._typed if self._placed else ""
        if cmd.verb in MUTATING:
            frame = await self._key_frame(cmd, frame)
            await self.remember_screen()
        if cmd.verb == "wait" and self.steering and not self._stopping():
            if assessment:
                assessment.cancel()
            return await self._wait(cmd, timing)
        if cmd.verb == "point" and not self.refuses(cmd):
            frame = await self._key_frame(cmd, frame)
        if cmd.verb == "point" or self.refuses(cmd):
            # Not sent to the client: the pointer lane returns lines, and each
            # one comes back through this method (cmd id, gate, client ack).
            # Guide mode refuses acting lines before they get a command id.
            await Brain._dispatch(self, cmd, timing, frame, assessment, plan)
            missed = timing.extra.get("miss") or timing.extra.get("error")
            if cmd.verb == "point" and missed and not self._stopping() and not self._refused_turn:
                # What follows was written for a click that did not happen.
                await self._retry_miss(frame)
            return
        s = self.executor.s
        if (self.interrupted.is_set() or self.killswitch.stopped) and not self._releasing:
            self._not_run(cmd)
            if assessment:
                assessment.cancel()
            return
        if self.refuses_draw(cmd, timing, assessment):
            return  # over a limit or not drawable on this client: no command id, the run goes on
        if self.skips_past_stroke_limit(cmd, timing, assessment):
            return  # past this turn's mouse-drawing limit: no command id, the run goes on next turn
        if self.refuses_long_type(cmd, timing, assessment):
            return  # too long for Windows Drive: no command id, the model splits it next turn
        if not s.local:
            self.executor.held.keys = list(s.state.get("held", []))
        s.serial += 1
        s.cmd_id = f"c_{s.serial:012d}"
        # Where the line will act, so the overlay can fly there while the gate
        # decides (feedback only: nothing is posted before the gate allows it,
        # and a denied or stopped line never reaches the client).
        preview = target(cmd, frame) if cmd.verb in MUTATING and cmd.verb != "copy" and s.mode != "guide" else None
        cmd_id = s.cmd_id
        if preview:
            await s.emit("computer.safety.started", cmd_id=cmd_id, target=preview, frame_seq=frame.seq)
        else:
            await s.emit("computer.safety.started", cmd_id=cmd_id)
        began = self.clock.now()
        try:
            await super()._dispatch(cmd, timing, frame, assessment, plan)
        finally:
            if cmd.verb == "open":
                self._log("spent", part="opening", s=self.clock.now() - began)
            if preview and s.sent_cmd_id != cmd_id:
                # It showed where it would act but never went out (blocked,
                # declined, stale target, repeat guard, stopped): the client
                # takes the overlay back instead of leaving it on that target.
                with suppress(Exception):
                    await s.emit("computer.safety.finished", cmd_id=cmd_id, withdrawn=True)
        timing.extra["cmd_id"] = s.cmd_id
        await self.report(timing)
        if timing.extra.get("repeat_skipped") or timing.extra.get("skipped"):
            # The repeat guard skipped it, or a stop landed while it was gated
            # and it was never sent: the stop or interrupt already in force
            # decides what happens next.
            return
        error = timing.extra.get("error")
        if (
            self.steering and cmd.verb == "press" and cmd.args.get("el") is not None
            and str(error).startswith("uia: act:") and self.table is not None
            and (el := self.table.get(cmd.args["el"])) is not None
        ):
            # The app refused to have it pressed by name: click it instead.
            self._log("check", text=f"{cmd.raw} refused by the app, clicking its position")
            return await self._click_on(el, cmd, timing)
        if self.steering and error and str(error).startswith(("uia:", "bad_command", "element_disabled")):
            return await self._retry_miss(frame)
        if (
            self.steering and cmd.verb in ("type", "el_type") and str(error).startswith("off_target_window")
            and self._recoveries < MAX_RECOVERIES
        ):
            self._recoveries += 1
            self._done_summary, self._refused_turn = None, True
            self.interrupt("command rejected")
            self.feedback.append(
                "Another window came to the front while you typed, so only part of the text may be there, or none. "
                "Look at the box first: go back to it, clear what is there of this text, and type it once."
            )
            return
        if error == "no_frame_mapping":
            error = "stale_target"  # planned from a picture the client no longer keeps
        if error and (cmd.verb in draw.ALL_DRAW_VERBS or cmd.verb in READS_ITS_FRAME):
            # A drawing the client could not show (over a password field, too
            # many on screen, drawing paused), or an inspect the client failed:
            # the model gets the feedback line, nothing was acted on, the run
            # goes on. Interrupting here dropped the turn's `done` (public #938).
            return
        if error or timing.extra.get("verdict") == "deny":
            if error in ("stale_target", "miss") and s.mode == "drive" and timing.extra.get("verdict") != "deny":
                return await self._retry_miss(frame)
            self._done_summary = None
            # A previous click may have succeeded. Its screen cannot verify the refused step.
            self._refused_turn = True
            self.interrupt("command rejected")
            if error == "stale_target" and timing.extra.get("verdict") != "deny":
                if not await s.ring.wait_for(lambda f: f.seq > frame.seq, 5):
                    self.killswitch.trigger("no fresh frame")
            elif redirect := getattr(self.gate, "redirect", ""):
                # Aimed at the wrong place: not run, and the planner corrects it.
                self.gate.redirect = ""
                self.feedback.append(
                    f"{cmd.raw} did NOT run. The check before it said: {redirect} "
                    "Nothing was sent. Clear any text you typed there, go to the right place, "
                    "check its name on the screen, then try again."
                )
            elif (hint := recoverable(error, s.mode)) and self._recoveries < MAX_RECOVERIES:
                # The client refused the line and posted nothing: tell the
                # planner why and let it try another way on the next turn.
                self._recoveries += 1
                self.feedback.append(f"{cmd.raw} did not run ({error.split(':')[0]}): {hint}")
            else:
                self.killswitch.trigger("command failed or denied")
        elif cmd.verb == "note":
            await s.publish_tasks()
        elif cmd.verb in MUTATING:
            self._recoveries = 0
            if cmd.verb in ("type", "el_type") or cmd.verb == "press" and "v" in cmd.args.get("keys", ()):
                self._lost_text = ""  # typed, or pasted
            self.note_ran(cmd)
            if self.recording is not None and timing.extra.get("verdict") in ("allow", "confirm"):
                hit = None
                if cmd.verb in COORD_VERBS:
                    x, y = ("x1", "y1") if cmd.verb == "drag" else ("x", "y")
                    hit = self._hit(cmd.args[x], cmd.args[y])
                self.recording.acknowledge(cmd, hit)

    def refuses_long_type(self, cmd, timing, assessment) -> bool:
        """A Windows Drive `type` line over WINDOWS_DRIVE_TYPE_CHARS is refused
        before it gets a command id or reaches the gate. The rest of the turn
        is skipped (a Return after it must not submit half a text) and the
        model is told to split the line; refused too often in a row, the task
        stops, as for a client refusal."""
        s = self.executor.s
        why = type_too_long(cmd, s.mode, s.platform)
        if why is None:
            return False
        self._not_run(cmd)
        if assessment is not None:
            assessment.cancel()
        timing.dispatched_t = self.clock.now()
        timing.extra["verdict"] = "deny"
        timing.extra["type_too_long"] = True
        self.confirmed.append(f"type ({len(cmd.args['text'])} characters) (refused: too long for Windows Drive)")
        self.print(f"  REFUSED type of {len(cmd.args['text'])} characters: over {WINDOWS_DRIVE_TYPE_CHARS}")
        self._log("type_too_long", chars=len(cmd.args["text"]))
        self._finish_timing(timing)
        self._done_summary = None
        self._refused_turn = True
        self.interrupt("command rejected")
        if self._recoveries < MAX_RECOVERIES:
            self._recoveries += 1
            self.feedback.append(why)
        else:
            self.killswitch.trigger("command failed or denied")
        return True

    async def report(self, timing):
        cmd_id = timing.extra.get("cmd_id")
        if cmd_id is None:
            # Refused in the brain before it got a command id (a system
            # shortcut in Background mode, guide mode, a drawing past its
            # limit): the client never ran it, so there is nothing to time.
            # Outside dry-run such a line still gets an app-response watcher,
            # and report_updates used to crash the task here (public #1226).
            return
        c = timing.clocks()
        await self.executor.s.emit(
            "clock.report",
            cmd_id=cmd_id,
            obs=c["observation"],
            net=c["transport"],
            inf=c["inference"],
            line=c["line"],
            disp=c["dispatch"],
            app=c["app_response"],
            fb=c["feedback"],
        )

    async def report_updates(self):
        """Re-send clocks that gained app response or feedback since."""
        for t in self.timings:
            if t.app_response_t is not None and t.extra.get("reported") != (
                t.app_response_t,
                t.feedback_t,
            ):
                await self.report(t)
                t.extra["reported"] = (t.app_response_t, t.feedback_t)

    async def _turn(self, turn):
        self._unread = 0  # this plan reads all that was said
        self._unchecked = False  # this plan is made from a new look at the screen
        self._before = self._seen = None
        result = await super()._turn(turn)
        await self.report_updates()
        return result

    async def run(self, task):
        result = await super().run(task)
        await self.report_updates()
        return result

    async def raw(self, lines):
        frame = self.ring.newest()
        if not frame or not lines:
            raise ValueError("need a frame and at least one command")
        # The table read for this frame, as a planner turn waits for it
        # (BrainLoop._turn): the client sends it just after the frame.
        table = await self.elements.wait_for(frame.seq, frame.width, frame.height) if self.elements else None
        commands = [parse_line(line, width=frame.width, height=frame.height, elements=table) for line in lines]
        if any(not isinstance(c, Command) or "\n" in line or "\r" in line for c, line in zip(commands, lines)):
            raise ValueError("invalid command batch")
        self.task = "Direct commands"
        # Keys an earlier act holds down turn these lines into chords, as in a turn.
        self._planned_held = set(self.gate.held)
        with self.acting():
            try:
                for i, cmd in enumerate(commands, 1):
                    if self.elements:
                        # The gate names what a pixel click lands on from this
                        # table (`_plan`, then the name and dialog floors). A
                        # direct command has no task words for the offline
                        # decider to score, so without it a click on Send ran
                        # as an ordinary click (public #1573). Each line reads
                        # the table for the newest frame: an earlier line of
                        # the batch may have opened a dialog.
                        newest = self.ring.newest() or frame
                        self.table = await self.elements.wait_for(newest.seq, frame.width, frame.height)
                    t = self.clock.now()
                    await self._dispatch(cmd, ActionTiming(1, i, cmd.raw, frame.t, t, t, t, t), frame)
                    last = self.timings[-1].extra
                    if self.interrupted.is_set() or last["verdict"] == "deny" and not last.get("soft"):
                        break
            finally:
                # MCP act, Live act and Insert end here, and the caller then goes
                # back to Listening: never leave the mouse button down.
                await self._let_go_bounded("direct commands ended")
        return self.confirmed

    async def _release_after_stalled_move(self):
        """The move back stalled: send `release mouse` without waiting for
        its acknowledgement. The client runs lines in order, so the button
        goes up after the move, where it went down."""
        s = self.executor.s
        frame = self.ring.newest()
        if s.local or frame is None:
            return
        s.serial += 1
        s.cmd_id = f"c_{s.serial:012d}"
        item = dict(cmd_id=s.cmd_id, line="release mouse", seq=frame.seq, frame_seq=frame.seq, mode=s.mode)
        await s.emit("computer.commands", cmds=[item])
