"""A local page to record the test sentences. Sound stays in recordings/ on this PC."""
import json, secrets, sys, wave
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

HERE = Path(__file__).parent
OUT = Path.home() / "code_bao/SkyAgent/speech-recordings"
OUT.mkdir(mode=0o700, exist_ok=True)
SENTENCES = json.loads((HERE / "sentences.json").read_text(encoding="utf-8"))
IDS = {s["id"] for s in SENTENCES}
TOKEN = secrets.token_urlsafe(18)
PAGE = (HERE / "record.html").read_text(encoding="utf-8")


class H(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, code, body=b"", kind="text/plain"):
        self.send_response(code)
        self.send_header("Content-Type", kind + "; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path != f"/{TOKEN}/":
            return self.send(404)
        done = [i for i in IDS if (OUT / f"{i}.wav").exists()]
        page = PAGE.replace("/*DATA*/", f"const S={json.dumps(SENTENCES, ensure_ascii=False)},DONE={json.dumps(done)};")
        self.send(200, page.encode(), "text/html")

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        part = self.path.rsplit("/", 1)
        if part[0] != f"/{TOKEN}" or not part[1].isdigit() or int(part[1]) not in IDS or not 3200 < n < 32000 * 40:
            return self.send(400)
        with wave.open(str(OUT / f"{part[1]}.wav"), "wb") as w:
            w.setnchannels(1), w.setsampwidth(2), w.setframerate(16000)
            w.writeframes(self.rfile.read(n))
        self.send(200, b"ok")


server = HTTPServer(("127.0.0.1", 8790), H)
print(f"http://localhost:8790/{TOKEN}/", flush=True)
try:
    server.serve_forever()
except KeyboardInterrupt:
    sys.exit()
