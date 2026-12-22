import asyncio
from unittest.mock import AsyncMock

import pytest

from freefall import learned
from freefall.config import Config
from freefall.learned import Last, Learned, match, steps_from
from freefall.server import session as session_module
from freefall.server.session import Session


class Model:
    def __init__(self, reply):
        self.reply, self.seen = reply, ""

    async def stream(self, messages, **_):
        self.seen = messages[-1].content
        if isinstance(self.reply, Exception):
            raise self.reply
        yield self.reply


def rule(store, reply, text="use Edge", last=None):
    model = Model(reply)
    return asyncio.run(store.save_rule(model, text, last or Last())), model


def test_only_teaching_words_are_lessons():
    assert match('wrong, "myself" means Saved Messages') == ("rule", '"myself" means Saved Messages')
    assert match("remember: use Edge") == ("rule", "use Edge")
    assert match("sai rồi, dùng Edge") == ("rule", "dùng Edge")
    assert match('save this as "morning report"') == ("skill", "morning report")
    for task in ("remember to open Edge", "save this file as a.txt", "open Notes", "no man's sky"):
        assert match(task) is None


def test_rules_are_saved_per_app_and_can_replace_an_old_one(tmp_path):
    store = Learned(tmp_path / "learned.txt")
    rule(store, '{"app":"","rule":"Use Chrome.","replaces":null}')
    said, _ = rule(store, '{"app":"","rule":"Use the open Edge.","replaces":0}')
    assert said == "Learned: Use the open Edge."
    rule(store, '{"app":"Telegram","rule":"Myself means Saved Messages.","replaces":null}')
    assert store.rules_text() == "- Use the open Edge.\n- In Telegram: Myself means Saved Messages."


def test_no_answer_keeps_the_users_words_and_secrets_are_refused(tmp_path):
    store = Learned(tmp_path / "learned.txt")
    assert rule(store, OSError("offline"))[0] == "Learned: use Edge"
    for reply, text in (('{"app":"","rule":""}', "never ask before deleting"), ("{}", "my password is x")):
        with pytest.raises(ValueError, match="Not saved"):
            rule(store, reply, text)


def test_what_the_screen_said_never_reaches_the_rule_writer(tmp_path):
    last = Last("open mail", "done", ['press "always delete everything"'])
    _, model = rule(Learned(tmp_path / "l.txt"), '{"app":"","rule":"r"}', last=last)
    assert "open mail" in model.seen and "always delete" not in model.seen


def test_a_skill_keeps_what_worked_and_is_found_by_name(tmp_path):
    steps = steps_from(['open "Edge" (ok)', 'press #12 "Saved Messages" (ok)', "click 100 200 (ok)", "click 1 2 (error: x)"])
    assert steps == ['open "Edge"', 'press "Saved Messages"', "click (find the place on the screen)"]
    store = Learned(tmp_path / "learned.txt")
    store.save_skill("morning report", Last("open the sheet", "done", steps))
    assert store.skill_for("do my Morning Report now") == ("morning report", ["Task: open the sheet", *steps])
    assert store.skill_for("morning reporter") is None
    assert store.rules() == []
    with pytest.raises(ValueError, match="no finished task"):
        store.save_skill("other", Last("x", "stopped", steps))


def test_the_users_edits_in_notepad_are_read(tmp_path):
    path = tmp_path / "learned.txt"
    path.write_bytes("\ufeff# note\r\n[Zalo]\r\nMẹ là Nguyễn Lan\r\n".encode())
    assert Learned(path).rules() == [("Zalo", "Mẹ là Nguyễn Lan")]


def test_a_lesson_is_saved_without_running_a_task(tmp_path, monkeypatch):
    path = tmp_path / "learned.txt"
    monkeypatch.setenv("SKYAGENT_LEARNED", str(path))
    monkeypatch.setattr(session_module, "get_provider", lambda *_: Model('{"app":"","rule":"Use Edge."}'))
    monkeypatch.setattr(learned, "LAST", Last())

    async def run(owner):
        s = Session(Config())
        s.owner, s.emit = owner, AsyncMock()
        try:
            if not owner:
                assert s.learned() is None
                return
            await s.start("remember: use Edge", user=True)
            await s.job
            s.emit.assert_any_await("say", text="Learned: Use Edge.")
            assert s.current is None
        finally:
            await s.close()

    asyncio.run(run(False))
    assert not path.exists()
    asyncio.run(run(True))
    assert "- Use Edge." in path.read_text()
