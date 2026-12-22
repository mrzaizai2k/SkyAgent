$ErrorActionPreference = "Stop"
$folder = Join-Path $env:LOCALAPPDATA "SkyAgent"
$path = Join-Path $folder ("wallpaper-" + (Get-Date -Format yyyyMMdd-HHmmss-fff) + ".json")
@{
  Desktop = Get-ItemProperty "HKCU:\Control Panel\Desktop" | Select-Object WallPaper,WallpaperStyle,TileWallpaper
  Background = (Get-ItemProperty "HKCU:\Control Panel\Colors").Background
} | ConvertTo-Json | Set-Content -LiteralPath $path -Encoding UTF8
