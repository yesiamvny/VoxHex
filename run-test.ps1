# Runs the offline self-test: sends a WAV to Gemini and writes test-out.txt.
#   .\run-test.ps1                    -> hinglish.wav
#   .\run-test.ps1 english.wav        -> any file in .\test
$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$file = if ($args.Count -ge 1) { $args[0] } else { "hinglish.wav" }
$wav = Join-Path $here "test\$file"
if (-not (Test-Path $wav)) { Write-Error "missing $wav" }

$exe = Join-Path $here "target\release\dictate.exe"
if (-not (Test-Path $exe)) { Write-Error "build first: .\..\build\build.ps1 release" }

$log = Join-Path $here "dictate.log"
if (Test-Path $log) { Remove-Item $log -Force }

& $exe --test-audio $wav
Start-Sleep -Milliseconds 300
if (Test-Path (Join-Path $here "test-out.txt")) {
    Get-Content (Join-Path $here "test-out.txt") -Raw
} else {
    "no test-out.txt - see dictate.log"
    if (Test-Path $log) { Get-Content $log -Raw }
}
