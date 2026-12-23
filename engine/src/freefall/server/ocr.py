"""Read the text in a picture with Windows' own OCR, on this PC only.

One helper (powershell.exe, reached from WSL) stays ready and answers one
picture at a time. Anything that goes wrong means "no text": the caller then
relies on the model, as without OCR.
"""

from __future__ import annotations

import asyncio
import base64
import contextlib
import json
import shutil
from io import BytesIO

from PIL import Image, ImageChops

READ_S = 3.0
START_S = 15.0
SCALE = 2  # the pictures are at most 1280 wide: small text is read better enlarged
MAX_SIDE = 2560
LINE_LIMIT = 8 << 20
PAD = 12
CHANGED = 8  # of 255: dark panels differ this little from a dark page; less is JPEG noise

_SCRIPT = r"""
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=New-Object Text.UTF8Encoding $false
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Storage.Streams.InMemoryRandomAccessStream,Windows.Foundation,ContentType=WindowsRuntime]
$as=([System.WindowsRuntimeSystemExtensions].GetMethods()|?{$_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'})[0]
function W($o,$t){$k=$as.MakeGenericMethod($t).Invoke($null,@($o));$null=$k.Wait();$k.Result}
$e=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if($null -eq $e){exit 3}
[Console]::Out.WriteLine('ready');[Console]::Out.Flush()
while($null -ne ($l=[Console]::In.ReadLine())){
 try{
  $s=New-Object Windows.Storage.Streams.InMemoryRandomAccessStream
  $w=[System.IO.WindowsRuntimeStreamExtensions]::AsStreamForWrite($s)
  $b=[Convert]::FromBase64String($l);$w.Write($b,0,$b.Length);$w.Flush();$s.Seek(0)
  $d=W ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($s)) ([Windows.Graphics.Imaging.BitmapDecoder])
  $i=W ($d.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
  $r=W ($e.RecognizeAsync($i)) ([Windows.Media.Ocr.OcrResult])
  $o=@($r.Lines|%{$y=($_.Words|%{$_.BoundingRect.Y}|Measure-Object -Minimum).Minimum;$x=($_.Words|%{$_.BoundingRect.X}|Measure-Object -Minimum).Minimum;,@($_.Text,[int]$x,[int]$y)})
  $j=if($o.Count){ConvertTo-Json -InputObject $o -Compress -Depth 4}else{'[]'}
  $s.Dispose()
 }catch{$j='null'}
 [Console]::Out.WriteLine($j);[Console]::Out.Flush()
}
"""


def changed_box(before: bytes, after: bytes) -> tuple[int, int, int, int] | None:
    """The part of the screen that differs, a little wider; None if nothing does."""
    a, b = (Image.open(BytesIO(j)).convert("L") for j in (before, after))
    if a.size != b.size:
        return (0, 0, *b.size)
    box = ImageChops.difference(a, b).point(lambda v: 255 if v > CHANGED else 0).getbbox()
    if box is None:
        return None
    return max(0, box[0] - PAD), max(0, box[1] - PAD), min(b.width, box[2] + PAD), min(b.height, box[3] + PAD)


def _crop(jpeg: bytes, box, scale: float = SCALE) -> tuple[bytes, float]:
    im = Image.open(BytesIO(jpeg)).convert("RGB").crop(box)
    scale = min(scale, MAX_SIDE / max(im.size))
    # Windows' reader needs at least 40 pixels each way.
    im = im.resize((max(40, round(im.width * scale)), max(40, round(im.height * scale))), Image.Resampling.LANCZOS)
    out = BytesIO()
    im.save(out, "BMP")
    return out.getvalue(), scale


class Reader:
    def __init__(self) -> None:
        self.proc = None
        self.lock = asyncio.Lock()
        self.broken = False

    async def start(self) -> bool:
        async with self.lock:
            return await self._start()

    async def _start(self) -> bool:
        if self.proc is not None and self.proc.returncode is None:
            return True
        exe = shutil.which("powershell.exe") or "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe"
        code = base64.b64encode(_SCRIPT.encode("utf-16-le")).decode()
        if self.broken:
            return False
        try:
            self.proc = await asyncio.create_subprocess_exec(
                exe, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", code,
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
                limit=LINE_LIMIT,
            )
            async with asyncio.timeout(START_S):
                if (await self.proc.stdout.readline()).strip() == b"ready":
                    return True
        except (OSError, TimeoutError, ValueError):
            pass
        self.broken = True  # not again in this session: the model answers
        self.close()
        return False

    async def read(self, jpeg: bytes, box, scale: float = SCALE) -> list[tuple[str, int, int]] | None:
        """Lines of text as (text, x, y) in the picture's own pixels."""
        async with self.lock:
            if not await self._start():
                return None
            data, scale = await asyncio.to_thread(_crop, jpeg, box, scale)
            try:
                async with asyncio.timeout(READ_S):
                    self.proc.stdin.write(base64.b64encode(data) + b"\n")
                    await self.proc.stdin.drain()
                    rows = json.loads(await self.proc.stdout.readline())
                return None if rows is None else [
                    (str(t), int(box[0] + x / scale), int(box[1] + y / scale)) for t, x, y in rows
                ]
            except (OSError, TimeoutError, ValueError, TypeError):
                self.close()  # an answer may still be on its way: start afresh
                return None
            except asyncio.CancelledError:
                self.close()
                raise

    def close(self) -> None:
        if self.proc is not None and self.proc.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                self.proc.kill()
        self.proc = None


READER = Reader()
