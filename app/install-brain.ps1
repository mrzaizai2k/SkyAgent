param()
$ErrorActionPreference = 'Stop'
$configPath = Join-Path $env:LOCALAPPDATA 'SkyAgent/config.json'
$config = if (Test-Path -LiteralPath $configPath) { Get-Content -Raw -Encoding UTF8 -LiteralPath $configPath | ConvertFrom-Json }
$wslArgs = @()
if ($config.distro) { $wslArgs += @('-d', [string]$config.distro) }
$engine = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../engine')).Path
$source = & wsl.exe @wslArgs --exec wslpath -a -u $engine
if ($LASTEXITCODE -ne 0) { throw 'WSL could not resolve the engine directory' }
$root = if ($config.wsl_root) { [string]$config.wsl_root } else {
    & wsl.exe @wslArgs --exec printenv HOME
    if ($LASTEXITCODE -ne 0) { throw 'WSL could not resolve HOME' }
}
if (!$config.wsl_root) { $root = "$root/code_bao/SkyAgent" }
$script = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'install-brain.sh')).Replace("`r", '')
& wsl.exe @wslArgs --exec bash -c $script install-brain $root $source
if ($LASTEXITCODE -ne 0) { throw 'Engine installation failed' }
