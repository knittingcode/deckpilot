# Uninstalling the NSIS installation (packaging/windows/installer-hooks.nsh):
#
#   pwsh tools/ci/check-nsis-uninstall.ps1 -Setup <DeckPilot_..._x64-setup.exe> -Dir <empty folder>
#
# Installs the built installer silently into <folder>, gives the current
# user an autostart entry as the agent writes it (the value "DeckPilot
# Agent" of HKCU\...\Run, and its Task Manager flag), uninstalls silently,
# and checks what is left. Repeated for each case:
#
#   1. an update (/UPDATE, as the updater runs the old uninstaller) keeps
#      the entry of this installation;
#   2. uninstalling removes the entry of this installation, the path not
#      quoted (as 0.16.0 and earlier agents wrote it, with a trailing space);
#   3. the same with the path quoted (as later agents write it);
#   4. an entry of another installation is kept;
#   5. an entry whose path only starts like this installation's agent is
#      kept.
#
# In every case the user's data directory (%APPDATA%\io.github.
# knittingcode.deckpilot) is kept: a marker file placed there before must
# still be there. Runs on a throwaway CI runner (it changes the current
# user's Run key, and restores what was there afterwards); nothing is
# started at login and no agent runs.
param(
  [Parameter(Mandatory = $true)] [string] $Setup,
  [Parameter(Mandatory = $true)] [string] $Dir
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approvedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$name = 'DeckPilot Agent'
$data = Join-Path $env:APPDATA 'io.github.knittingcode.deckpilot'
$marker = Join-Path $data 'uninstall-check.marker'
$setupPath = (Resolve-Path $Setup).Path
$failures = 0

function Fail([string] $message) {
  Write-Host "::error::$message"
  $script:failures++
}

function Get-Entry([string] $key) {
  $item = Get-ItemProperty -Path $key -Name $name -ErrorAction SilentlyContinue
  if ($null -eq $item) { return $null }
  return $item.$name
}

function Install-DeckPilot {
  $process = Start-Process $setupPath -Wait -PassThru -ArgumentList @('/S', "/D=$Dir")
  if ($process.ExitCode -ne 0) { throw "silent installation into $Dir failed: $($process.ExitCode)" }
  if (-not (Test-Path (Join-Path $Dir 'deckpilot-agent.exe'))) { throw "no deckpilot-agent.exe in $Dir after installing" }
}

# `_?=<dir>` (last, unquoted) runs the uninstaller in place, so -Wait waits
# for it (otherwise it copies itself to %TEMP% and returns at once).
function Uninstall-DeckPilot([switch] $Update) {
  $arguments = @('/S')
  if ($Update) { $arguments += '/UPDATE' }
  $arguments += "_?=$Dir"
  $process = Start-Process (Join-Path $Dir 'uninstall.exe') -Wait -PassThru -ArgumentList $arguments
  if ($process.ExitCode -ne 0) { throw "silent uninstallation of $Dir failed: $($process.ExitCode)" }
}

function Set-Entry([string] $value) {
  New-Item -Path $runKey -Force | Out-Null
  New-ItemProperty -Path $runKey -Name $name -Value $value -PropertyType String -Force | Out-Null
  New-Item -Path $approvedKey -Force | Out-Null
  # Enabled, as auto-launch writes it.
  New-ItemProperty -Path $approvedKey -Name $name -Value ([byte[]](2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)) -PropertyType Binary -Force | Out-Null
}

function Remove-Entry {
  Remove-ItemProperty -Path $runKey -Name $name -ErrorAction SilentlyContinue
  Remove-ItemProperty -Path $approvedKey -Name $name -ErrorAction SilentlyContinue
}

# check <case> <entry> [-Update] [-Kept]
function Check([string] $case, [string] $entry, [switch] $Update, [switch] $Kept) {
  Install-DeckPilot
  Set-Entry $entry
  Uninstall-DeckPilot -Update:$Update
  $run = Get-Entry $runKey
  $approved = Get-Entry $approvedKey
  if ($Kept) {
    if ($run -ne $entry) { Fail "$case`: the entry '$entry' was not kept (now: '$run')" }
    elseif ($null -eq $approved) { Fail "$case`: the Task Manager flag of '$entry' was removed" }
    else { Write-Host "ok   $case`: kept '$entry'" }
  } else {
    if ($null -ne $run) { Fail "$case`: the entry '$run' was not removed" }
    elseif ($null -ne $approved) { Fail "$case`: the Task Manager flag was not removed" }
    else { Write-Host "ok   $case`: removed '$entry'" }
  }
  if (-not (Test-Path $marker)) { Fail "$case`: the data directory $data lost its marker file" }
  Remove-Entry
}

$before = Get-Entry $runKey
$beforeApproved = Get-Entry $approvedKey
$createdData = -not (Test-Path $data)
New-Item -ItemType Directory -Path $data -Force | Out-Null
Set-Content -Path $marker -Value 'user data that uninstalling keeps'
New-Item -ItemType Directory -Path $Dir -Force | Out-Null
$agent = Join-Path $Dir 'deckpilot-agent.exe'
try {
  Check 'update (/UPDATE)' "`"$agent`" " -Update -Kept
  Check 'uninstall, unquoted path' "$agent "
  Check 'uninstall, quoted path' "`"$agent`" "
  Check 'uninstall, another installation' 'C:\Program Files\DeckPilot\deckpilot-agent.exe ' -Kept
  Check 'uninstall, a look-alike path' "$($agent).old " -Kept
} finally {
  Remove-Entry
  if ($null -ne $before) { New-ItemProperty -Path $runKey -Name $name -Value $before -PropertyType String -Force | Out-Null }
  if ($null -ne $beforeApproved) { New-ItemProperty -Path $approvedKey -Name $name -Value $beforeApproved -PropertyType Binary -Force | Out-Null }
  Remove-Item -Path $marker -Force -ErrorAction SilentlyContinue
  if ($createdData) { Remove-Item -Path $data -Recurse -Force -ErrorAction SilentlyContinue }
}
if ($failures -gt 0) {
  Write-Host "$failures case(s) failed"
  exit 1
}
Write-Host 'uninstalling: autostart entry of this installation removed, updates and other entries kept, user data kept'
