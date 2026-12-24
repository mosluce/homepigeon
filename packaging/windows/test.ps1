# Installs, upgrades while it runs, and removes: test.ps1 <setup.exe> <version>
# For a computer that may lose its homepigeon, such as a CI runner.
param([string]$Setup, [string]$Version)
$ErrorActionPreference = 'Stop'

$place = "$env:LOCALAPPDATA\Programs\homepigeon"
$data = "$env:LOCALAPPDATA\homepigeon"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Test-Path $place) { throw 'homepigeon is installed here already' }

function Install {
  $p = Start-Process $Setup '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
  if ($p.ExitCode -ne 0) { throw "the installer failed: $($p.ExitCode)" }
}
function WaitFor([string]$What, [scriptblock]$Test) {
  foreach ($i in 1..60) { if (& $Test) { return }; Start-Sleep -Milliseconds 500 }
  throw "waited too long: $What"
}
function Start-App {
  Start-Process "$place\homepigeon-app.exe" '--at-sign-in'
  WaitFor 'the broker' { Test-Path "$data\console.json" }
  WaitFor 'the console' {
    $link = & "$place\homepigeon.exe" open --print
    "$link" -match '/login\?link='
  }
}
function Get-Ours { Get-Process homepigeon, homepigeon-app -ErrorAction SilentlyContinue }

Install
if ((& "$place\homepigeon.exe" --version) -ne "homepigeon $Version") { throw 'wrong version' }
if (-not (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\homepigeon.lnk")) { throw 'no shortcut' }
Start-App
if (@(Get-Ours).Count -ne 2) { throw "unexpected processes: $(Get-Ours)" }

& "$place\homepigeon.exe" service install
$entry = (Get-ItemProperty $run).homepigeon
if ($entry -notmatch 'homepigeon-app\.exe" --at-sign-in$') { throw "wrong entry: $entry" }

Install
if (Get-Ours) { throw 'the old version still runs' }
Start-App

$p = Start-Process "$place\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "removing failed: $($p.ExitCode)" }
WaitFor 'the removal' { -not (Test-Path "$place\homepigeon.exe") }
if (Get-Ours) { throw 'it still runs' }
if ((Get-ItemProperty $run).PSObject.Properties.Name -contains 'homepigeon') { throw 'it still starts at sign-in' }
if (-not (Test-Path "$data\homepigeon.db")) { throw 'the data is gone' }
Write-Output "ok: $Setup"
