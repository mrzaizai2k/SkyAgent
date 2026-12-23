"""Plays the recordings to Gemini at speaking speed and scores what comes back.

    python speech/test.py            both runs, with and without the names list
The key is read from its file and never printed."""
import asyncio, base64, glob, json, os, re, subprocess, sys, time, unicodedata, wave
from pathlib import Path

import websockets

HERE = Path(__file__).resolve().parent
REC = Path.home() / "code_bao/SkyAgent/speech-recordings"
URL = os.environ.get("SPEECH_URL") or (
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent")
MODEL = "models/gemini-transcribe-live-1"
NAMES = ["Facebook", "Zalo", "Teams", "YouTube", "Shopee", "Threads", "Canva", "CapCut", "Voz", "Ngân", "FA AI", "Tào Lao"]


def key():
    found = glob.glob("/mnt/c/Users/*/AppData/Local/SkyAgent/gemini-key.txt")
    text = Path(found[0]).read_text(encoding="utf-8-sig").strip() if found else ""
    if not re.fullmatch(r"[\w.\-]{20,200}", text):
        sys.exit("The key file is empty or does not hold just one key.")
    return text


def words(t):
    return re.findall(r"\w+", unicodedata.normalize("NFC", t).lower())


def wrong(a, b):
    d = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        p, d[0] = d[0], i
        for j, y in enumerate(b, 1):
            p, d[j] = d[j], min(d[j] + 1, d[j - 1] + 1, p + (x != y))
    return d[-1]


async def one(s, k, names):
    with wave.open(str(REC / f"{s['id']}.wav")) as w:
        pcm = w.readframes(w.getnframes())
    step = 3200
    loud = [i for i in range(0, len(pcm), step) if max(memoryview(pcm[i:i + step][: len(pcm[i:i + step]) // 2 * 2]).cast("h"), default=0) > 1000]
    begin, end = (loud[0], loud[-1] + step) if loud else (0, len(pcm))
    r = dict(id=s["id"], first=None, final=None, text="", usage=None, error=None)
    setup = {"model": MODEL, "generationConfig": {"responseModalities": ["TEXT"]},
             "inputAudioTranscription": {"languageCodes": [], **({"customVocabulary": names} if names else {})}}
    try:
        async with websockets.connect(URL, additional_headers={"x-goog-api-key": k}, open_timeout=10, close_timeout=0.5) as ws:
            await ws.send(json.dumps({"setup": setup}))
            await asyncio.wait_for(ws.recv(), 10)
            t0 = time.monotonic()

            async def send():
                for n, i in enumerate(range(0, len(pcm), step)):
                    await asyncio.sleep(max(0, t0 + n * 0.1 - time.monotonic()))
                    await ws.send(json.dumps({"realtimeInput": {"audio": {
                        "data": base64.b64encode(pcm[i:i + step]).decode(), "mimeType": "audio/pcm;rate=16000"}}}))
                await ws.send(json.dumps({"realtimeInput": {"audioStreamEnd": True}}))

            job = asyncio.create_task(send())
            said, stop = t0 + begin / 32000, t0 + end / 32000
            try:
                # A fixed end: messages can go on after the sound has stopped.
                end_at = t0 + len(pcm) / 32000 + 3.5
                while True:
                    m = json.loads(await asyncio.wait_for(ws.recv(), max(0.01, end_at - time.monotonic())))
                    r["messages"] = r.get("messages", 0) + 1
                    c, now = m.get("serverContent") or {}, time.monotonic()
                    r["usage"] = m.get("usageMetadata") or r["usage"]
                    if (c.get("interimInputTranscription") or {}).get("text") and r["first"] is None:
                        r["first"] = now - said
                    if t := (c.get("inputTranscription") or {}).get("text"):
                        r["first"] = r["first"] if r["first"] is not None else now - said
                        r["text"] += t if not r["text"] or t.startswith(" ") else " " + t
                        r["final"] = now - stop
            except asyncio.TimeoutError:
                pass
            finally:
                job.cancel()
    except Exception as e:  # the message may carry the address, never the key
        r["error"] = f"{type(e).__name__}: {str(e).replace(k, '***')[:200]}"
    return r


def commands(texts):
    js = ("const h=require(process.argv[1]),S=Object.keys(require(process.argv[2]).search);"
          "console.log(JSON.stringify(JSON.parse(require('fs').readFileSync(0,'utf8')).map(t=>h(t,S).filter(c=>!c.dropped)"
          ".map(c=>c.kind==='open'?'open '+c.name:c.kind==='search'?'search '+c.q+' '+c.site:c.t))))")
    out = subprocess.run(["node", "-e", js, str(HERE / "../app/ui/hear.js"), str(HERE / "../engine/src/freefall/sites.json")],
                         input=json.dumps(texts), capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


async def main():
    k = key()
    todo = [s for s in json.loads((HERE / "sentences.json").read_text(encoding="utf-8")) if (REC / f"{s['id']}.wav").exists()]
    print(f"{len(todo)} recordings")
    gate = asyncio.Semaphore(5)
    began = time.monotonic()

    async def run(s, names):
        async with gate:
            try:
                r = await asyncio.wait_for(one(s, k, names), 25)
            except asyncio.TimeoutError:
                r = dict(id=s["id"], first=None, final=None, text="", usage=None, error="took over 25 s")
            print(f"  {time.monotonic() - began:4.0f}s sentence {s['id']} {'names' if names else 'plain'} "
                  f"messages={r.get('messages')} {r['error'] or 'ok'}", file=sys.stderr, flush=True)
            return r

    runs = (("no names list", None), ("with names list", NAMES))
    everything = await asyncio.gather(*(run(s, names) for _, names in runs for s in todo))
    for n, (label, _) in enumerate(runs):
        got = everything[n * len(todo):][: len(todo)]
        cmds = commands([r["text"] for r in got])
        print(f"\n=== {label}")
        bad = total = good = 0
        for s, r, c in zip(todo, got, cmds):
            ok = [words(x) for x in c] == [words(x) for x in s["want"]]
            good += ok
            bad += wrong(words(s["say"]), words(r["text"]))
            total += len(words(s["say"]))
            sec = lambda v: "  -  " if v is None else f"{v:4.1f}s"
            print(f"{'OK ' if ok else 'BAD'} {s['id']:2} first {sec(r['first'])} final {sec(r['final'])}  {r['text'] or r['error'] or '(nothing)'}")
            if not ok:
                print(f"        said: {s['say']}\n        commands: {c}")
        print(f"commands {good}/{len(todo)}, wrong words {bad}/{total} ({100 * bad / max(total, 1):.0f}%)")
        print("usage of one:", json.dumps(next((r["usage"] for r in got if r["usage"]), None)))


asyncio.run(main())
