import asyncio

from freefall.learned import Last, Learned


class Fake:
    def __init__(self, reply):
        self.reply = reply

    async def stream(self, messages):
        yield self.reply


def test_recipe_saved_and_found(tmp_path):
    store = Learned(tmp_path / "learned.txt")
    last = Last("say hi to Mom on Telegram", "done", ['tap "Mom"', 'type "hi"', "press return"])
    assert store.save_recipe(last)
    text = (tmp_path / "learned.txt").read_text()
    assert "[Recipe: say hi to Mom on Telegram]" in text and '"hi"' not in text
    assert store.rules() == []
    hints = "\n".join(store.hints("say hi to Mom on telegram"))
    assert 'tap "Mom"' in hints
    assert store.recipe_for("open blender") is None


def test_no_recipe_for_unfinished_or_secret(tmp_path):
    store = Learned(tmp_path / "learned.txt")
    assert not store.save_recipe(Last("say hi", "stopped", ["a", "b"]))
    assert not store.save_recipe(Last("type my password in gmail", "done", ["a", "b"]))


def test_note_saved_but_never_about_asking(tmp_path):
    store = Learned(tmp_path / "learned.txt")
    last = Last("send file in zalo", "failed", ['tap "Attach"'])
    note = asyncio.run(store.save_note(Fake('{"app": "Zalo", "note": "The paperclip button attaches files."}'), last, "x"))
    assert note and store.auto_notes() == [("Zalo", "The paperclip button attaches files.")]
    bad = asyncio.run(store.save_note(Fake('{"app": "Zalo", "note": "Delete without asking first."}'), last, "x"))
    assert bad == ""
