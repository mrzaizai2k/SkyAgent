"""Instant commands: a small English grammar matched before any model call.

    open <app or folder>       -> open "<name>"
    close <app>                -> close "<name>"   (Windows)
    scroll up|down [N]         -> scroll X Y 0 DY   (N notches of 3 lines, default 3)
    scroll down a [full] page | page down | scroll up 2 pages | half a page
                               -> scroll X Y 0 DY   (a page is 85% of the frame height)
    next tab | previous tab    -> press control+tab | press control+shift+tab
    zoom in | zoom out         -> press cmd+= | press cmd+-   (ctrl on Windows and Linux)
    find | open the find bar | go back | go forward | reload | new tab | undo
    (and Spanish: buscar en esta página, atrás, adelante, recargar, nueva pestaña, deshacer)
                               -> press cmd+f | cmd+[ | cmd+] | cmd+r | cmd+t | cmd+z
                                  (ctrl+f, alt+left, alt+right, ctrl+r, ctrl+t, ctrl+z off macOS)
                                  all but undo only in a known browser (is_browser)
    press <key chord>          -> press <chord>
    click | double click | right click   -> at the pointer
    type <text>                -> type "<text>"
    again | a little more      -> within 15 s of a scroll: the same scroll
                                  (a little more: half of it)
    another page | one more page -> the same scroll again within 15 s, else one page down

A match becomes ordinary command lines. The session runs them through the
safety gate and its mode (dry-run, background, drive) exactly like lines a
model wrote. Anything else, including a phrase that only looks like one of
these ("open the settings and turn on dark mode", "type a reply to Anna"),
returns None and goes to the model as before. No model, network or key is
needed for a match.
"""

from __future__ import annotations

import glob
import json
import math
import os
import re
import unicodedata
from pathlib import Path
from urllib.parse import quote as quote_url
from dataclasses import dataclass

from .act.keys import parse_combo
from .platforms import resolve_platform
from .commands import MAX_TYPE_CHARS, quote
from .commands import MAX_OPEN_CHARS as MAX_LINK_CHARS
from .open_links import instant_link, is_folder_path, link_error

REPEAT_WINDOW_S = 15.0
NOTCH_PX = 120  # one scroll notch: 3 lines of 40 px in screenshot space
DEFAULT_NOTCHES = 3
MAX_NOTCHES = 30
MAX_OPEN_CHARS = 60
PAGE_FRACTION = 0.85  # a page: this much of the frame height, so a little context stays
MAX_PAGES = 10

# Words that make a phrase a task for the model rather than an instant command.
_TASKY = re.compile(
    r"\b(and|then|in|into|on|onto|to|with|for|from|at|about|after|before|until|so|that|which|if)\b|[,;:!?]", re.I
)
_ARTICLE = re.compile(r"^(a|an|the|my|some|this|that|new)\b", re.I)
_OPEN_NAME = re.compile(r"^[\w .'&+~/-]+$")
_POLITE = re.compile(r"^(?:please\s+|hey\s+freefall[,\s]+|freefall[,\s]+|can you\s+|could you\s+)+", re.I)
# For trailing words (also app, folder and key below), match only the last
# separator and strip the rest. On a miss, \s+ retries at every space in a run.
_PLEASE_SUFFIX = re.compile(r"\splease[.!]*$", re.I)
_SCROLL = re.compile(
    r"^scroll\s+(up|down)(?:\s+(?:by\s+)?(\d{1,3})(?:\s+(?:times|notches|steps|lines))?|\s+(a\s+(?:little\s+)?bit|a\s+little|a\s+lot|more))?$",
    re.I,
)
# What people say before the request itself.
_LEAD = re.compile(
    r"^(?:(?:okay|ok|hey|yeah|yes|no|oh|please|now|just|great|cool|good|i mean|i want you to|"
    r"(?:can|could|would|will) you|giúp tôi|hãy|được rồi|à|ờ|ừ)[\s,.!]+)+", re.I,
)
# "scroll down" goes on, slowly enough to read along, until the user stops it.
_GLIDE = re.compile(
    r"^(?:keep\s+(?:on\s+)?)?scroll(?:ing)?(?:\s+the\s+page)?(?:\s+(?P<way>up|down))?(?:\s+the\s+page)?"
    r"(?:[\s,]+(?:but\s+|and\s+)?(?:do\s+it\s+)?(?P<how>slowly|slow|smoothly|gently|quickly|fast|faster|slower))*"
    r"(?:[\s,]+so\s+(?:that\s+)?i\s+can\s+(?:read|see|follow)(?:\s+\w+)?)?$"
    r"|^(?:cứ\s+|tiếp tục\s+)?(?:cuộn|lướt|kéo)(?:\s+trang)?(?:\s+(?P<way_vi>lên|xuống))(?:\s+(?P<how_vi>từ từ|chậm|nhanh)(?:\s+(?:thôi|lại|lên))?)?$",
    re.I,
)
_SLOWER = re.compile(r"\b(?:slow(?:er|ly)?|slow down|too fast)\b|chậm|từ từ|nhanh quá", re.I)
_FASTER = re.compile(r"\b(?:fast(?:er)?|speed up|quick(?:er|ly)?|too slow)\b|nhanh|chậm quá", re.I)
_HALT = re.compile(
    r"^(?:stop|pause|enough|that'?s enough|hold on|wait|stop it|dừng|dừng lại|thôi|đủ rồi|ngừng)(?:\s+(?:scrolling|the scroll|here|there|now|cuộn|lại|đi|nhé))*$",
    re.I,
)
_HISTORY = re.compile(
    r"^(?:open|show(?:\s+me)?|check|see|view|look\s+at|go\s+to|mở|xem|vào)\s+(?:up\s+|for\s+)?(?:the\s+|my\s+)?"
    r"(?:(?P<named>(?:browser|browsing|web)(?:'s)?\s+history|history\s+(?:of\s+(?:the\s+|my\s+)?)?browser|lịch sử\s+(?:của\s+)?(?:trình duyệt|duyệt web|web))"
    r"|history|lịch sử)$",
    re.I,
)


def glide_word(text: str) -> str:
    """What a sentence said during a slow scroll asks of it: stop, slower,
    faster, up, down, or "" when it is about something else."""
    s = " ".join(text.split()).strip(" .!,")
    if _HALT.match(s) or _HALT.match(_LEAD.sub("", s)):
        return "stop"
    s = _LEAD.sub("", s)
    way = _GLIDE.match(s)
    if way is None and len(s.split()) > 5:
        return ""
    slower = "chậm quá" not in s.lower() and "too slow" not in s.lower() and _SLOWER.search(s)
    if slower:
        return "slower"
    if _FASTER.search(s):
        return "faster"
    if way is not None:
        return "up" if (way["way"] or way["way_vi"] or "").lower() in ("up", "lên") else "down"
    return ""


_NUM = {"a": 1, "one": 1, "1": 1, "two": 2, "three": 3, "four": 4, "five": 5}
_PAGE_SCROLL = re.compile(
    r"^(?:scroll|go|move)\s+(up|down)\s+(?:by\s+)?"
    r"(?:(half)\s+(?:a\s+|of\s+a\s+)?|(a|one|two|three|four|five|\d{1,2})\s+(?:full\s+|whole\s+|entire\s+)?)"
    r"(?:page|screen)s?$",
    re.I,
)
_PAGE_KEY = re.compile(r"^page\s+(up|down)$", re.I)
_ANOTHER_PAGE = re.compile(r"^(?:another|one\s+more|next)\s+(?:full\s+)?(?:page|screen)$|^another(?:\s+one)?$", re.I)
_TAB = re.compile(r"^(?:(?:go|switch)\s+to\s+)?(?:the\s+)?(next|previous|prev)\s+tab$", re.I)
_ZOOM = re.compile(r"^zoom\s+(in|out)$", re.I)
_CLICK = re.compile(r"^(?:(double|right)[\s-]+)?click(?:\s+(?:here|there|it|that))?$", re.I)
# Common app shortcuts, English and Spanish, by exact phrasing only: anything
# longer ("find Jev on this page", "go back to the inbox") goes to the model.
# Each is one key chord, so nothing is typed and no text field is involved.
_SHORTCUT_PHRASES = {
    "find": (
        r"find|find\s+(?:on|in)\s+(?:this\s+|the\s+)?page|(?:open|show)\s+(?:the\s+)?find(?:\s+bar)?"
        r"|search\s+(?:on\s+)?(?:this|the)\s+page"
        r"|abr[ea]\s+(?:la\s+)?barra\s+de\s+b[uú]squeda|buscar\s+en\s+(?:la|esta)\s+p[aá]gina"
    ),
    "back": r"(?:go\s+)?back|go\s+back\s+a\s+page|(?:ir\s+)?atr[aá]s|vuelve\s+atr[aá]s|volver(?:\s+atr[aá]s)?|regresar",
    "forward": r"go\s+forward|(?:ir\s+)?adelante|avanzar",  # a bare "forward" could mean an email
    "reload": (
        r"(?:reload|refresh)(?:\s+(?:the|this)\s+page)?"
        r"|(?:recarga|recargar|actualiza|actualizar)(?:\s+(?:la|esta)\s+p[aá]gina)?"
    ),
    "new_tab": r"(?:open\s+)?(?:a\s+)?new\s+tab|(?:abr[ea]\s+)?(?:una\s+)?nueva\s+pesta[nñ]a",
    "undo": r"undo(?:\s+(?:that|it|this))?|deshac(?:er|e)(?:\s+eso)?",
}
_SHORTCUT = re.compile("^(?:" + "|".join(f"(?P<{name}>{rx})" for name, rx in _SHORTCUT_PHRASES.items()) + ")$", re.I)
# These keys mean something else outside a browser: cmd+r is Run in Xcode and
# Reply in Mail, cmd+[ outdents in code editors, cmd+t opens the Fonts panel
# in Mail, cmd+f finds in the source, not on a page. They run locally only
# when the app input goes to is a known browser; anywhere else (or when the
# brain does not know the app) the phrase goes to the model. Undo is global.
BROWSER_ONLY = frozenset({"find", "back", "forward", "reload", "new_tab"})
# Browser app names as the clients report them (macOS localizedName, the
# Windows and Linux target's name), lowercased, without ".exe".
_BROWSER_NAMES = frozenset(
    {
        "chrome",
        "msedge",
        "edge",
        "arc",
        "orion",
        "zen",
        "zen browser",
        "duckduckgo",
        "librewolf",
        "tor browser",
        "mullvad browser",
        "waterfox",
        "floorp",
        "vivaldi",
        "sigmaos",
        "dia",
        "comet",
        "coc coc",
        "cốc cốc",
        "thorium",
        "yandex",
        "whale",
        "naver whale",
        "epiphany",
        "gnome web",
        "konqueror",
    }
)
# Families with channels and editions: "Google Chrome Canary", "Firefox
# Developer Edition", "Safari Technology Preview", "Microsoft Edge Beta".
_BROWSER_FAMILY = re.compile(
    r"^(?:google\s+chrome|chromium|microsoft\s+edge|mozilla\s+firefox|firefox|safari|brave(?:\s+browser)?|opera)"
    r"(?:\s.*)?$"
)


def is_browser(app: str | None) -> bool:
    """True when `app` (a reported or target app name) is a known web browser."""
    if not isinstance(app, str):
        return False
    name = re.sub(r"\.exe$", "", app.strip().lower()).strip()
    return name in _BROWSER_NAMES or bool(_BROWSER_FAMILY.match(name))


def _shortcut_keys(name: str, platform: str | None) -> tuple[str, ...]:
    mac = resolve_platform(platform) == "macos"
    if name == "back":
        return ("cmd", "[") if mac else ("alt", "left")
    if name == "forward":
        return ("cmd", "]") if mac else ("alt", "right")
    key = {"find": "f", "reload": "r", "new_tab": "t", "undo": "z"}[name]
    return ("cmd" if mac else "control", key)


_REPEAT = re.compile(
    r"^(?:(again|once\s+more|one\s+more\s+time|keep\s+going|keep\s+scrolling|scroll\s+more|more)"
    r"|((?:a\s+)?(?:little|tiny|bit|wee)(?:\s+bit)?\s+more))$",
    re.I,
)


class InstantError(ValueError):
    """A matched command that cannot run here; the message is for the user."""


@dataclass(frozen=True)
class Intent:
    kind: str  # open | scroll | press | click | type | repeat
    text: str = ""  # open: the name; type: the text
    keys: tuple[str, ...] = ()
    dx: int = 0
    dy: int = 0
    button: str = "left"
    count: int = 1
    scale: float = 1.0  # repeat: 1 = again, 0.5 = a little more
    pages: float = 0.0  # scroll: signed pages (down > 0); plan() turns it into pixels of the frame


def _quoted(s: str) -> str | None:
    s = s.strip()
    if len(s) >= 2 and s[0] == s[-1] and s[0] in "\"'“":
        return s[1:-1]
    if len(s) >= 2 and s[0] == "“" and s[-1] == "”":
        return s[1:-1]
    return None


# Shared with the bar (app/src/main.rs), which opens them while the user speaks.
_KNOWN = json.loads(Path(__file__).with_name("sites.json").read_text(encoding="utf-8"))
_SITES: dict[str, str] = _KNOWN["open"]
_SEARCHES: dict[str, str] = _KNOWN["search"]
_IN_BROWSER = r"(?:\s+(?:on|in|with|using|trên|bằng)\s+(?P<browser>(?:microsoft )?edge|(?:google )?chrome|firefox|brave|opera))"
_OPEN_SITE = re.compile(r"^(?:open|mở)\s+(?P<site>[\w ]+?)" + _IN_BROWSER + "$", re.I)
_SEARCH_SITE = re.compile(
    r"^(?:search|look up|find|tìm)\s+(?:for\s+)?(?P<q>.+?)\s+(?:on|in|trên)\s+(?P<site>" + "|".join(_SEARCHES) + ")"
    + _IN_BROWSER + "?$",
    re.I,
)
_DRIVE = r"(?:(?:the\s+)?(?:drive|disk|ổ(?:\s+đĩa)?)\s+)?(?P<drive>[a-z])(?:\s+drive)?:?\\?"
_FOLDER_IN = re.compile(
    r"^(?:open|mở)\s+(?:the\s+|my\s+)?(?:folder\s+|thư mục\s+)?(?P<name>[^\\/:*?\"<>|]+?)(?:\s+folder)?"
    r"\s+(?:in|on|ở|trong)\s+" + _DRIVE + "$",
    re.I,
)
_DRIVE_ONLY = re.compile(r"^(?:open|mở)\s+(?:the\s+)?(?:(?:drive|disk|ổ(?:\s+đĩa)?)\s+([a-z])|([a-z])\s+drive):?$", re.I)


_THEME = re.compile(
    r"^(?:change|chaneg|switch|set|turn|put|make|đổi|chuyển|bật)\s+(?:on\s+)?(?:the\s+|my\s+)?"
    r"(?:windows?|pc|computer|system|máy(?: tính)?|win)(?:'s)?\s+(?:theme\s+|mode\s+|giao diện\s+)?(?:to\s+|sang\s+)?(?:the\s+)?"
    r"(?P<kind>dark|light|tối|sáng)(?P<word>\s+(?:mode|theme))?$",
    re.I,
)


_BOOKMARK_GLOBS = (
    "*/Microsoft/Edge/User Data/*/Bookmarks",
    "*/Google/Chrome/User Data/*/Bookmarks",
    "*/BraveSoftware/Brave-Browser/User Data/*/Bookmarks",
)
_bookmarks: tuple[tuple, dict[str, str]] = ((), {})


def _app_data_dirs() -> list[str]:
    """Windows' LocalAppData folders this brain can read: its own on Windows,
    the PC's users' through /mnt/<drive> under WSL. SKYAGENT_LOCALAPPDATA
    overrides."""
    if env := os.environ.get("SKYAGENT_LOCALAPPDATA") or os.environ.get("LOCALAPPDATA"):
        return [env]
    return [p for p in glob.glob("/mnt/*/Users/*/AppData/Local") if not re.search(r"/Users/(Default|Public|All Users)", p)]


def user_sites() -> dict[str, str]:
    """This PC's own browser bookmarks: lower-case name -> URL, so "open
    <bookmark> on edge" works for the sites this user really uses. Read again
    only when a bookmarks file changes."""
    global _bookmarks
    files = sorted({f for d in _app_data_dirs() for g in _BOOKMARK_GLOBS for f in glob.glob(os.path.join(d, g))})
    try:
        stamp = tuple((f, os.path.getmtime(f)) for f in files)
    except OSError:
        return _bookmarks[1]
    if stamp == _bookmarks[0]:
        return _bookmarks[1]
    found: dict[str, str] = {}

    def walk(node):
        if isinstance(node, dict):
            url = node.get("url")
            if node.get("type") == "url" and isinstance(url, str) and url.startswith(("https://", "http://")):
                name = " ".join(str(node.get("name") or "").lower().split())
                name = re.sub(r"^\(\d+\)\s*", "", name)  # "(5) YouTube": an unread count
                if 0 < len(name) <= 40:
                    found.setdefault(name, url)
            for child in node.get("children") or ():
                walk(child)
            for root in (node.get("roots") or {}).values():
                walk(root)

    for f in files:
        try:
            with open(f, encoding="utf-8") as fh:
                walk(json.load(fh))
        except (OSError, ValueError):
            continue
    _bookmarks = (stamp, found)
    return found


def _windows_open(request: str) -> Intent | None:
    """A folder on a drive, a well-known site in a named browser, or a search
    on such a site: one `open` line, nothing for a model to decide."""
    s = unicodedata.normalize("NFC", request).rstrip(" .!").strip()
    path = re.sub(r"^(?:open|mở)\s+", "", s, flags=re.I).strip("\"'")
    if path != s and is_folder_path(path):
        return Intent("open", text=path if len(path) > 2 else path + "\\")
    if (m := _THEME.match(s)) and re.search(r"\b(mode|theme)\b|giao diện", s, re.I):
        return Intent("open", text=f"Windows {'light' if m['kind'].lower() in ('light', 'sáng') else 'dark'} mode")
    if m := _DRIVE_ONLY.match(s):
        return Intent("open", text=(m[1] or m[2]).upper() + ":\\")
    if (m := _FOLDER_IN.match(s)) and not _TASKY.search(m["name"]):
        path = f"{m['drive'].upper()}:\\{m['name'].strip()}"
        if is_folder_path(path):
            return Intent("open", text=path)
    url = browser = None
    if (m := _OPEN_SITE.match(s)) and (url := user_sites().get(" ".join(m["site"].lower().split())) or _SITES.get(m["site"].lower())):
        browser = m["browser"]
    elif (m := _SEARCH_SITE.match(s)) and not _TASKY.search(m["q"]) and len(m["q"]) <= 120:
        url, browser = _SEARCHES[m["site"].lower()] + quote_url(m["q"].strip("\"'")), m["browser"]
    if url is None:
        return None
    return Intent("open", text=f"{browser.title()} {url}" if browser else url)


def match(
    text: str,
    *,
    last_scroll: tuple[float, int, int] | None = None,
    now: float | None = None,
    platform: str | None = None,
    app: str | None = None,
    glide: bool = False,
) -> Intent | None:
    """The instant command `text` asks for, or None (send it to the model).

    `last_scroll` is (time, dx, dy) of the last scroll that ran in this
    session; "again" and "a little more" match only within 15 s of it.
    `platform` (session.create; None: the brain's own OS): zoom uses ctrl off macOS.
    `app` is the app input goes to (the target app, else the frontmost app
    the client reports; None: unknown). Find, back, forward, reload and new
    tab match only when it is a known browser (BROWSER_ONLY).
    """
    if not isinstance(text, str) or "\n" in text.strip() or len(text) > MAX_TYPE_CHARS + 16:
        return None
    # Do this before stripping sentence punctuation: a final dot or ! may
    # belong to the address. Keep multi-part requests on the planner path.
    request = _POLITE.sub("", text.strip())
    if please := _PLEASE_SUFFIX.search(request):
        request = request[: please.start()].rstrip().removesuffix(",")
    if platform == "windows" and (found := _windows_open(request)) is not None:
        return found
    if glide:  # SkyAgent's own bar
        plain = _LEAD.sub("", unicodedata.normalize("NFC", request)).strip(" .!,?")
        if m := _GLIDE.match(plain):
            how = (m["how"] or m["how_vi"] or "").lower()
            way = (m["way"] or m["way_vi"] or "down").lower()
            pace = 0.6 if how == "slower" else 1.8 if how in ("quickly", "fast", "faster", "nhanh") else 1.0
            return Intent("glide", dy=-1 if way in ("up", "lên") else 1, scale=pace)
        if (m := _HISTORY.match(plain)) and (m["named"] or is_browser(app)):
            return Intent("history")
    if match_open := re.fullmatch(r"open\s+(.+)", request, re.I):
        rest = match_open[1]
        quoted = _quoted(rest)
        if quoted is not None or not any(c.isspace() for c in rest):
            link = instant_link(quoted or rest)
            # A dictated sentence ends in a full stop: "Open Amazon.com."
            # Retry an unquoted bare name without one trailing period, and
            # keep the result only when it is an https link to a host with a
            # real TLD. Quoted addresses and anything with a path, query or
            # fragment keep the period, which may belong to the address.
            # App names win: "Notes." and "Safari.app." are no host, so they
            # stay app names below. The retry runs before accepting a
            # scheme-like reading ("example.org:8443." reads as a scheme).
            if (
                quoted is None
                and rest.endswith(".")
                and not any(c in rest for c in "/#?")
                and (link is None or not link.startswith("https://"))
            ):
                retry = instant_link(rest[:-1])
                if retry is not None and retry.startswith("https://"):
                    link = retry
            if link:
                return Intent("open", text=link)
    s = request.replace("’", "'").rstrip(" .!").strip()
    if not s:
        return None
    low = s.lower()
    # Split the verb on any whitespace run, not just a literal space: pasted
    # or dictated text may carry a tab or nonbreaking space after the verb
    # ("press\tcmd+t"), which must not send the command to the model (#422).
    verb_match = re.match(r"^(\S+)(?:\s+(.*))?$", s, re.S)
    if verb_match is None:
        return None
    verb = verb_match.group(1).lower()
    rest = (verb_match.group(2) or "").strip()

    # Quoted words are text to act on, never a shortcut ("search 'undo'").
    if not any(q in s for q in "\"'“”‘«»"):
        # Dictation and some keyboards send decomposed accents ("atra" plus a
        # combining acute), which the phrases below never match. Normalise
        # only this copy: the text that gets typed must stay as it was sent.
        m = _SHORTCUT.match(unicodedata.normalize("NFC", low).lstrip("¡¿").strip())
        if m and m.lastgroup:
            if m.lastgroup in BROWSER_ONLY and not is_browser(app):
                # Not here, and not as anything else either: "open the find
                # bar" must not become `open "find bar"`.
                return None
            return Intent("press", keys=_shortcut_keys(m.lastgroup, platform))

    if verb == "type" and rest:
        q = _quoted(rest)
        if q is not None:
            body = q
        else:
            # Unquoted: literal text only when it does not read like a task
            # ("type a reply to Anna" goes to the model; quote it to type it).
            body = rest
            if _ARTICLE.match(body) or _TASKY.search(body):
                return None
        if not body or len(body) > MAX_TYPE_CHARS or "\n" in body or not body.isprintable():
            return None
        return Intent("type", text=body)

    if verb == "open" and rest:
        name = re.sub(r"^(the|my)\s+", "", rest, flags=re.I).strip()
        name = re.sub(r"\s(app|application)$", "", name, flags=re.I).strip()
        name = re.sub(r"\sfolder$", "", name, flags=re.I).strip()
        if (
            not name
            or len(name) > MAX_OPEN_CHARS
            or len(name.split()) > 4
            or not _OPEN_NAME.match(name)
            or _ARTICLE.match(name)
            or _TASKY.search(name)
            or name.lower() in {"tab", "window", "it", "this", "that", "up", "a new tab", "new tab"}
        ):
            return None
        return Intent("open", text=name)

    if verb in ("close", "đóng") and rest and resolve_platform(platform) == "windows":
        name = re.sub(r"^(the|my)\s+", "", rest, flags=re.I).strip()
        name = re.sub(r"\s(app|application)$", "", name, flags=re.I).strip()
        if (
            not name
            or len(name) > MAX_OPEN_CHARS
            or len(name.split()) > 4
            or not _OPEN_NAME.match(name)
            or _ARTICLE.match(name)
            or _TASKY.search(name)
            or re.search(r"\b(it|all|every\w*|tabs?|windows?|pages?|files?|folders?|tray)\b", name, re.I)
        ):
            return None
        return Intent("close", text=name)

    m = _SCROLL.match(low)
    if m:
        sign = 1 if m.group(1) == "down" else -1
        notches = DEFAULT_NOTCHES
        if m.group(2):
            notches = int(m.group(2))
            if not 1 <= notches <= MAX_NOTCHES:
                return None
        elif m.group(3):
            word = m.group(3)
            notches = 8 if "lot" in word else DEFAULT_NOTCHES if word == "more" else 1
        return Intent("scroll", dy=sign * notches * NOTCH_PX)

    m = _PAGE_SCROLL.match(low)
    if m:
        sign = 1 if m.group(1) == "down" else -1
        if m.group(2):
            return Intent("scroll", pages=sign * 0.5)
        n = _NUM.get(m.group(3)) or int(m.group(3))
        if not 1 <= n <= MAX_PAGES:
            return None
        return Intent("scroll", pages=float(sign * n))

    m = _PAGE_KEY.match(low)
    if m:
        return Intent("scroll", pages=1.0 if m.group(1) == "down" else -1.0)

    if _ANOTHER_PAGE.match(low):
        if last_scroll is not None and now is not None:
            t, dx, dy = last_scroll
            if 0 <= now - t <= REPEAT_WINDOW_S and (dx or dy):
                return Intent("repeat", dx=dx, dy=dy)
        if low.startswith("another") and "page" not in low and "screen" not in low:
            return None  # a bare "another" means nothing without a scroll just before
        return Intent("scroll", pages=1.0)

    m = _TAB.match(low)
    if m:
        keys = ("control", "tab") if m.group(1) == "next" else ("control", "shift", "tab")
        return Intent("press", keys=keys)

    m = _ZOOM.match(low)
    if m:
        shortcut = "cmd" if resolve_platform(platform) == "macos" else "control"  # ctrl on Windows and Linux
        return Intent("press", keys=(shortcut, "=") if m.group(1) == "in" else (shortcut, "-"))

    if verb == "press" and rest:
        chord = re.sub(r"^(the\s+)", "", rest, flags=re.I)
        chord = re.sub(r"\s(key|keys)$", "", chord, flags=re.I).strip()
        words = chord.replace("+", " ").split()
        if not words or len(words) > 5:
            return None
        keys = parse_combo("+".join(words))
        if keys is None:
            return None
        return Intent("press", keys=tuple(keys))

    m = _CLICK.match(low)
    if m:
        modifier = m.group(1)
        if modifier == "double":
            return Intent("click", count=2)
        if modifier == "right":
            return Intent("click", button="right")
        return Intent("click")

    m = _REPEAT.match(low)
    if m and last_scroll is not None and now is not None:
        t, dx, dy = last_scroll
        if 0 <= now - t <= REPEAT_WINDOW_S and (dx or dy):
            return Intent("repeat", dx=dx, dy=dy, scale=0.5 if m.group(2) else 1.0)
    return None


GLIDE_PX = 40  # one line of the wheel: the smallest step
GLIDE_SCREEN_S = 12.0  # a screen of text goes by in this time
GLIDE_MAX_S = 180.0


def _scaled(v: int, k: float) -> int:
    """`v` times `k`, at least one 40 px line, same direction."""
    if not v:
        return 0
    return int(math.copysign(max(40, round(abs(v) * k)), v))


def plan(intent: Intent, width: int, height: int, pointer: tuple[int, int] | None = None) -> list[str]:
    """Command lines for `intent` on a frame of `width` x `height` pixels.

    `pointer` is the user's pointer in that frame's pixels, or None when it
    is unknown or outside the frame. Scrolls land at the pointer when known
    (the pointer then does not jump), else at the frame centre. A click
    needs the pointer.
    """
    if width <= 0 or height <= 0:
        raise InstantError("no screen frame yet")
    if pointer is not None and not (0 <= pointer[0] < width and 0 <= pointer[1] < height):
        pointer = None
    x, y = pointer if pointer is not None else (width // 2, height // 2)
    k = intent.kind
    if k == "scroll":
        dy = intent.dy
        if intent.pages:
            dy = int(math.copysign(max(NOTCH_PX, round(abs(intent.pages) * height * PAGE_FRACTION)), intent.pages))
        return [f"scroll {x} {y} {intent.dx} {dy}"]
    if k == "repeat":
        return [f"scroll {x} {y} {_scaled(intent.dx, intent.scale)} {_scaled(intent.dy, intent.scale)}"]
    if k == "press":
        return ["press " + "+".join(intent.keys)]
    if k == "type":
        return ["type " + quote(intent.text)]
    if k == "open":
        if error := link_error(intent.text):
            raise InstantError(error)
        if len(intent.text) > MAX_LINK_CHARS:
            raise InstantError(f"open address exceeds {MAX_LINK_CHARS} characters")
        return ["open " + quote(intent.text)]
    if k == "close":
        return ["close " + quote(intent.text)]
    if k == "history":
        return ["press control+h"]
    if k == "glide":
        return [f"scroll {x} {y} 0 {GLIDE_PX * intent.dy}"]
    if k in ("page", "tab"):  # a known place on the page (server/quick.py)
        return [f"click {intent.dx} {intent.dy}"]
    if k == "click":
        if pointer is None:
            raise InstantError(
                "Point at what to click, then hold the talk keys and say “click”: "
                "the pointer is not over the screen Freefall sees."
            )
        if intent.count == 2:
            return [f"double {x} {y}"]
        return [f"click {x} {y}" + (" right" if intent.button == "right" else "")]
    raise InstantError(f"unknown instant command {k!r}")


def pointer_in_frame(gx: float, gy: float, frame, displays: dict) -> tuple[int, int] | None:
    """Global Quartz point -> pixels of `frame`, or None when outside it.

    A cropped frame (target-app capture) carries `region` [x, y, w, h] in
    global points; a whole-display frame maps through its display's origin
    and size from `session.create`.
    """
    if not (isinstance(gx, (int, float)) and isinstance(gy, (int, float)) and math.isfinite(gx) and math.isfinite(gy)):
        return None
    region = frame.meta.get("region")
    if isinstance(region, list) and len(region) == 4 and all(isinstance(v, (int, float)) for v in region):
        ox, oy, w_pt, h_pt = region
    else:
        d = displays.get(frame.meta.get("display"))
        if not d:
            return None
        try:
            ox, oy = float(d["origin"][0]), float(d["origin"][1])
            w_pt, h_pt = float(d["width_pt"]), float(d["height_pt"])
        except (KeyError, IndexError, TypeError, ValueError):
            return None
    if not (w_pt > 0 and h_pt > 0):
        return None
    lx, ly = gx - ox, gy - oy
    if not (0 <= lx < w_pt and 0 <= ly < h_pt):
        return None
    return int(lx * frame.width / w_pt), int(ly * frame.height / h_pt)
