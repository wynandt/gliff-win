<#
.SYNOPSIS
  Live round trip: this Windows machine's gliff-windows client against
  gliff-server --headless on a Linux Hyprland host.

.DESCRIPTION
  Prints one PASS, FAIL or SKIP line per check and exits 1 on the first
  failure. SSH uses the key already set up for -Host; the script never
  asks for a password. See docs/e2e.md.

.PARAMETER SshHost
  The OpenSSH target, for example user@linux-host. -Host is the same
  parameter (Host is reserved in PowerShell).

.PARAMETER Client
  Path to gliff-windows.exe. When omitted, .\gliff-windows.exe is used
  if that file exists.

.PARAMETER ServerPath
  Remote gliff-server path, passed through as --server-path. The default
  is the name gliff-server, which must be on the remote non-interactive PATH.

.PARAMETER Ssh
  The ssh executable. The default is ssh.

.PARAMETER Frames
  Decoded pictures required before a frame check passes. The default is 8.

.PARAMETER IncludeTyping
  Opt in to the typing check. It starts foot or kitty on the Linux host,
  focuses that terminal and moves that pointer. The injected positions are
  US scan codes, and the client sends this machine's current keymap, so
  the layout in use on this machine must be US. Off by default.

.PARAMETER HyprlandSignature
  Use this Hyprland instance and no other. The signature is the directory
  name under $XDG_RUNTIME_DIR/hypr. When omitted, an instance that answers
  hyprctl is chosen. A signature that does not answer fails the run.

.PARAMETER SelfTest
  Check the console FAIL line and the remote-script bytes, then exit.
  Does not SSH and does not need -Host.
#>
[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
  [Parameter(Mandatory = $true, ParameterSetName = 'Run')]
  [Alias('Host')]
  [string]$SshHost,
  [string]$Client = '',
  [string]$ServerPath = 'gliff-server',
  [string]$Ssh = 'ssh',
  [ValidateRange(1, 200)]
  [int]$Frames = 8,
  [switch]$IncludeTyping,
  [string]$HyprlandSignature = '',
  [Parameter(Mandatory = $true, ParameterSetName = 'SelfTest')]
  [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
# Script parameters live in script scope. Name the count once so nested
# functions and $script:Frames are the same value.
$script:Frames = $Frames

$script:Failed = $false
$script:Check = 'remote'
$script:Cleaned = $false
$script:Began = $false
$script:Typing = $false
$script:Proc = $null
$script:Hwnd = [IntPtr]::Zero
$script:ServerPids = @()
$script:RunId = ''
$script:Run = ''
$script:HelperBytes = $null
$script:RemoteLog = ''
$script:Utf8 = New-Object System.Text.UTF8Encoding $false
$script:HyprSig = ''

function Write-Result([string]$Word, [string]$Name, [string]$Detail) {
  $line = if ($Detail) {
    "{0} {1}: {2}" -f $Word, $Name, $Detail
  } else {
    "{0} {1}" -f $Word, $Name
  }
  [Console]::Out.WriteLine($line)
  [Console]::Out.Flush()
}

function Write-Failure([string]$Name, [string]$Detail) {
  if (-not $script:Failed) {
    Write-Result 'FAIL' $Name $Detail
    $script:Failed = $true
  }
  throw ("FAIL {0}: {1}" -f $Name, $Detail)
}

function ConvertTo-RemoteScript([string]$Text) {
  $clean = $Text.TrimStart([char]0xFEFF) -replace "`r", ''
  if (-not $clean.EndsWith("`n")) { $clean += "`n" }
  $encoding = New-Object System.Text.UTF8Encoding $false
  $bytes = $encoding.GetBytes($clean)
  if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) {
    $stripped = New-Object byte[] ($bytes.Length - 3)
    [Array]::Copy($bytes, 3, $stripped, 0, $stripped.Length)
    $bytes = $stripped
  }
  return ,$bytes
}

function Invoke-SelfTest {
  $dirty = [char]0xFEFF + "#!/bin/bash`r`necho hi`r`n"
  $bytes = ConvertTo-RemoteScript $dirty
  if ($bytes -isnot [byte[]]) {
    Write-Result 'FAIL' 'self-test' 'remote script bytes were split into the pipeline'
    exit 1
  }
  if ($bytes.Length -lt 2 -or $bytes[0] -ne 0x23 -or $bytes[1] -ne 0x21) {
    Write-Result 'FAIL' 'self-test' 'remote script bytes do not start with a shebang'
    exit 1
  }
  foreach ($one in $bytes) {
    if ($one -eq 0x0D -or $one -eq 0xFE -or $one -eq 0xFF) {
      Write-Result 'FAIL' 'self-test' 'remote script bytes still contain a BOM or CR'
      exit 1
    }
  }
  $helperPath = Join-Path $PSScriptRoot 'remote\e2e-remote.sh'
  $real = ConvertTo-RemoteScript ([IO.File]::ReadAllText($helperPath))
  if ($real.Length -lt 2 -or $real[0] -ne 0x23 -or $real[1] -ne 0x21) {
    Write-Result 'FAIL' 'self-test' 'e2e-remote.sh does not start with #! after normalisation'
    exit 1
  }
  foreach ($one in $real) {
    if ($one -eq 0x0D) {
      Write-Result 'FAIL' 'self-test' 'e2e-remote.sh still contains CR after normalisation'
      exit 1
    }
  }

  function Get-Sample {
    Write-Result 'FAIL' 'sample' 'boom'
    return 'payload'
  }
  $buffer = New-Object System.IO.StringWriter
  $previous = [Console]::Out
  [Console]::SetOut($buffer)
  try {
    $captured = Get-Sample
  } finally {
    [Console]::SetOut($previous)
  }
  $capturedText = if ($null -eq $captured) { '' } else { [string]$captured }
  if ($capturedText -ne 'payload') {
    Write-Result 'FAIL' 'self-test' 'a FAIL line was captured by an assignment'
    exit 1
  }
  if ($buffer.ToString() -notmatch 'FAIL sample: boom') {
    Write-Result 'FAIL' 'self-test' 'the FAIL line did not reach the console writer'
    exit 1
  }
  $script:HyprSig = 'zzz-live'
  $withSig = (Get-RemoteCommand begin run) -join ' '
  $script:HyprSig = ''
  $withoutSig = (Get-RemoteCommand pids) -join ' '
  if ($withSig -ne 'GLIFF_E2E_HYPR_SIG=zzz-live bash -s -- begin run') {
    Write-Result 'FAIL' 'self-test' 'the Hyprland signature is not set on the remote command'
    exit 1
  }
  if ($withoutSig -ne 'bash -s -- pids') {
    Write-Result 'FAIL' 'self-test' 'the remote command gained an unexpected prefix'
    exit 1
  }
  Write-Result 'PASS' 'self-test' 'FAIL lines stay on the console, and the remote script has no BOM or CR'
}

function Get-Field($Obj, [string]$Name) {
  if ($null -eq $Obj) { return $null }
  $found = $Obj.PSObject.Properties[$Name]
  if ($null -eq $found) { return $null }
  return $found.Value
}

function Get-List($Value) {
  if ($null -eq $Value) { return ,@() }
  $items = @()
  foreach ($item in @($Value)) { $items += $item }
  return ,$items
}

function Format-WinArg([string]$Text) {
  if ([string]::IsNullOrEmpty($Text)) { return '""' }
  if ($Text -notmatch '[\s"]') { return $Text }
  $escaped = $Text -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1'
  return '"' + $escaped + '"'
}

function Format-WinArgument([string[]]$Words) {
  $quoted = @()
  foreach ($word in $Words) { $quoted += (Format-WinArg $word) }
  return ($quoted -join ' ')
}

function Get-RemoteCommand {
  param([Parameter(ValueFromRemainingArguments = $true)][string[]]$RemoteArgs)
  # OpenSSH does not forward a local environment variable. The signature is
  # restricted to a shell-safe charset and is set on the remote command.
  $remote = @('bash', '-s', '--')
  if ($RemoteArgs) { $remote += $RemoteArgs }
  if ($script:HyprSig) {
    $remote = @("GLIFF_E2E_HYPR_SIG=$($script:HyprSig)") + $remote
  }
  return ,$remote
}

function Invoke-Remote {
  param([Parameter(ValueFromRemainingArguments = $true)][string[]]$RemoteArgs)
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $script:Ssh
  $all = @('-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '--', $script:SshHost) + (Get-RemoteCommand @RemoteArgs)
  $psi.Arguments = Format-WinArgument $all
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  [void]$proc.Start()
  $outTask = $proc.StandardOutput.ReadToEndAsync()
  $errTask = $proc.StandardError.ReadToEndAsync()
  $stdin = $proc.StandardInput.BaseStream
  $stdin.Write($script:HelperBytes, 0, $script:HelperBytes.Length)
  $stdin.Flush()
  $stdin.Close()
  if (-not $proc.WaitForExit(30000)) {
    try { $proc.Kill() } catch { $null = $_ }
    Write-Failure $script:Check ("timed out: " + ($RemoteArgs -join ' '))
  }
  $stdout = ''
  $stderr = ''
  try { $stdout = $outTask.Result } catch { $null = $_ }
  try { $stderr = $errTask.Result } catch { $null = $_ }
  if ($stderr -and $script:RemoteLog) {
    Add-Content -Path $script:RemoteLog -Value $stderr -ErrorAction SilentlyContinue
  }
  if ($proc.ExitCode -ne 0) {
    $detail = ($stderr + $stdout).Trim()
    if ($detail.Length -gt 400) { $detail = $detail.Substring(0, 400) }
    Write-Failure $script:Check ("{0} failed: {1}" -f ($RemoteArgs -join ' '), $detail)
  }
  return $stdout
}

function Read-JsonFile([string]$Path) {
  for ($attempt = 0; $attempt -lt 5; $attempt++) {
    try {
      if (-not (Test-Path -LiteralPath $Path)) { return $null }
      $text = [IO.File]::ReadAllText($Path)
      if (-not $text) {
        Start-Sleep -Milliseconds 50
        continue
      }
      return ($text | ConvertFrom-Json)
    } catch {
      Start-Sleep -Milliseconds 50
    }
  }
  return $null
}

function Get-FileSha256([string]$Path) {
  return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLower()
}

function Get-TreeHash([string]$Root) {
  $map = @{}
  if (-not (Test-Path -LiteralPath $Root)) { return $map }
  $files = Get-ChildItem -LiteralPath $Root -Recurse -File
  foreach ($file in $files) {
    $rel = $file.FullName.Substring($Root.Length).TrimStart('\', '/') -replace '\\', '/'
    $map[$rel] = Get-FileSha256 $file.FullName
  }
  return $map
}

function Get-HashLine([string]$Text) {
  $map = @{}
  foreach ($line in ($Text -split "`n")) {
    $trimmed = $line.Trim()
    if ($trimmed -match '^HASH ([0-9a-fA-F]{64}) (.+)$') {
      $map[$Matches[2]] = $Matches[1].ToLower()
    }
  }
  return $map
}

function Test-SameHash($Left, $Right) {
  if ($Left.Count -eq 0 -or $Left.Count -ne $Right.Count) { return $false }
  foreach ($key in $Left.Keys) {
    if (-not $Right.ContainsKey($key)) { return $false }
    if ($Left[$key] -ne $Right[$key]) { return $false }
  }
  return $true
}

function Get-RemotePid {
  $ids = @()
  $out = Invoke-Remote 'pids'
  foreach ($line in ($out -split "`n")) {
    if ($line.Trim() -match '^PID ([0-9]+)$') { $ids += $Matches[1] }
  }
  return ,$ids
}

function Get-FreshPid($Before, $After) {
  $fresh = @()
  foreach ($procId in (Get-List $After)) {
    $seen = $false
    foreach ($old in (Get-List $Before)) {
      if ([string]$old -eq [string]$procId) { $seen = $true }
    }
    if (-not $seen) { $fresh += [string]$procId }
  }
  return ,$fresh
}

function Get-RemoteText {
  $out = Invoke-Remote 'clip-get-text'
  foreach ($line in ($out -split "`n")) {
    $trimmed = $line.Trim()
    if ($trimmed -eq 'B64') { return '' }
    if ($trimmed.StartsWith('B64 ')) {
      $payload = $trimmed.Substring(4).Trim()
      if (-not $payload) { return '' }
      $bytes = [Convert]::FromBase64String($payload)
      return [Text.Encoding]::UTF8.GetString($bytes)
    }
  }
  Write-Failure 'clipboard-text' 'remote paste had no answer'
}

function Get-RemoteTextFromType {
  $out = Invoke-Remote 'type-get' $script:RunId
  foreach ($line in ($out -split "`n")) {
    $trimmed = $line.Trim()
    if ($trimmed.StartsWith('B64 ')) {
      $payload = $trimmed.Substring(4).Trim()
      if (-not $payload) { return '' }
      $bytes = [Convert]::FromBase64String($payload)
      return [Text.Encoding]::UTF8.GetString($bytes).TrimEnd("`r", "`n")
    }
  }
  return ''
}

function Get-Monitor {
  $list = @()
  $out = Invoke-Remote 'monitors'
  foreach ($line in ($out -split "`n")) {
    if ($line.Trim() -match '^MON (\S+) ([0-9]+) ([0-9]+)$') {
      $list += [pscustomobject]@{
        Name   = $Matches[1]
        Width  = [int]$Matches[2]
        Height = [int]$Matches[3]
      }
    }
  }
  return ,$list
}

function Get-ShownSession($Stats) {
  $sessions = Get-List (Get-Field $Stats 'sessions')
  foreach ($session in $sessions) {
    if ((Get-Field $session 'shown') -eq $true) { return $session }
  }
  if ($sessions.Count -gt 0) { return $sessions[0] }
  return $null
}

function Get-AppliedResize($Stats) {
  $last = $null
  foreach ($record in (Get-List (Get-Field $Stats 'resizes'))) {
    if ($null -ne (Get-Field $record 'applied_ms')) { $last = $record }
  }
  return $last
}

function Test-Decoder([string]$Label, [string]$Kind) {
  if ([string]::IsNullOrEmpty($Label)) { return $false }
  $suffix = ([string][char]0x2192) + $Kind
  return $Label.EndsWith($suffix)
}

function Write-MachineConfig([string]$Dir, [bool]$Sharp, [bool]$Gpu) {
  New-Item -ItemType Directory -Force -Path $Dir | Out-Null
  $sharpText = 'false'
  $gpuText = 'false'
  if ($Sharp) { $sharpText = 'true' }
  if ($Gpu) { $gpuText = 'true' }
  $body = @"
machines = ["$script:SshHost"]

[overrides."$script:SshHost"]
screen = "own"
share_clipboard = true
sharp_colour = $sharpText
gpu_decode = $gpuText
"@
  [IO.File]::WriteAllText((Join-Path $Dir 'config.toml'), $body.Trim() + "`n", $script:Utf8)
}

function Invoke-GliffClient([string[]]$Words) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $script:Exe
  $psi.Arguments = Format-WinArgument $Words
  $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.WorkingDirectory = Split-Path -Parent $script:Exe
  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  [void]$proc.Start()
  $null = $proc.StandardOutput.ReadToEndAsync()
  $null = $proc.StandardError.ReadToEndAsync()
  $script:Proc = $proc
  $script:Hwnd = [IntPtr]::Zero
}

function Read-OwnedHwnd([string]$Dir) {
  $path = Join-Path $Dir 'hwnd.txt'
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    if (Test-Path -LiteralPath $path) {
      $text = [IO.File]::ReadAllText($path).Trim()
      if ($text) { return [IntPtr]::new([int64]$text) }
    }
    if ($null -ne $script:Proc -and $script:Proc.HasExited) { break }
    Start-Sleep -Milliseconds 200
  }
  return [IntPtr]::Zero
}

function Close-GliffClient {
  $proc = $script:Proc
  if ($null -eq $proc) { return }
  if ($proc.HasExited) {
    $script:Proc = $null
    return
  }
  $hwnd = $script:Hwnd
  if ($hwnd -ne [IntPtr]::Zero) {
    $owner = [uint32]0
    [void][E2eWindow]::GetWindowThreadProcessId($hwnd, [ref]$owner)
    if ($owner -eq [uint32]$proc.Id) {
      [void][E2eWindow]::PostMessage($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
      if ($proc.WaitForExit(5000)) {
        $script:Proc = $null
        return
      }
    }
  }
  try { $proc.Kill() } catch { $null = $_ }
  try { [void]$proc.WaitForExit(2000) } catch { $null = $_ }
  $script:Proc = $null
}

function Clear-Run {
  if ($script:Cleaned) { return }
  $script:Cleaned = $true
  try { Close-GliffClient } catch { $null = $_ }
  if (-not $script:Began) { return }
  try {
    $words = @('cleanup', $script:RunId)
    foreach ($procId in (Get-List $script:ServerPids)) {
      if ($procId) { $words += [string]$procId }
    }
    Invoke-Remote @words | Out-Null
  } catch {
    if ($script:RemoteLog) {
      Add-Content -Path $script:RemoteLog -Value $_.Exception.Message -ErrorAction SilentlyContinue
    }
  }
}

function Wait-FrameReport([string]$Path, [bool]$NeedHash, [int]$Seconds) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $deadline) {
    $report = Read-JsonFile $Path
    $count = Get-Field $report 'frames'
    $hash = [string](Get-Field $report 'sha256')
    if ($null -ne $count -and [int64]$count -ge $Frames) {
      if (-not $NeedHash -or $hash -match '^[0-9a-f]{64}$') { return $report }
    }
    if ($null -ne $script:Proc -and $script:Proc.HasExited) { return $report }
    Start-Sleep -Milliseconds 250
  }
  return (Read-JsonFile $Path)
}

function Add-TrackedServer($Before) {
  $after = Get-RemotePid
  $fresh = Get-FreshPid $Before $after
  foreach ($procId in (Get-List $fresh)) { $script:ServerPids += [string]$procId }
  return ,$fresh
}

if ($PSBoundParameters.ContainsKey('SelfTest') -and $SelfTest) {
  Invoke-SelfTest
  exit 0
}

if ($HyprlandSignature -and $HyprlandSignature -notmatch '^[A-Za-z0-9._-]+$') {
  Write-Result 'FAIL' 'hyprland' '-HyprlandSignature may contain only letters, digits, dot, underscore and hyphen.'
  exit 1
}
$script:HyprSig = $HyprlandSignature

if ($SshHost -notmatch '^[A-Za-z0-9._+-]+@[A-Za-z0-9._-]+$') {
  Write-Result 'FAIL' 'host' '-Host must look like user@linux-host, with key auth already set up. Passwords are not accepted.'
  exit 1
}
if (-not $Client) {
  $candidate = Join-Path (Get-Location) 'gliff-windows.exe'
  if (Test-Path -LiteralPath $candidate) {
    $Client = $candidate
  } else {
    Write-Result 'FAIL' 'client' 'Pass -Client with the path to gliff-windows.exe.'
    exit 1
  }
}
if (-not (Test-Path -LiteralPath $Client)) {
  Write-Result 'FAIL' 'client' "No such file: $Client"
  exit 1
}
$script:Proc = $null
$script:SshHost = $SshHost
$script:Ssh = $Ssh
$script:Exe = (Resolve-Path -LiteralPath $Client).Path
$script:Proc = $null

$helperPath = Join-Path $PSScriptRoot 'remote\e2e-remote.sh'
if (-not (Test-Path -LiteralPath $helperPath)) {
  Write-Result 'FAIL' 'script' "Missing $helperPath"
  exit 1
}
$script:HelperBytes = ConvertTo-RemoteScript ([IO.File]::ReadAllText($helperPath))

if (-not $env:LOCALAPPDATA) {
  Write-Result 'FAIL' 'localappdata' '%LOCALAPPDATA% is not set. The script keeps its files only there.'
  exit 1
}

# These checks belong to the Linux server, a probe, or a Linux client.
# They are named so the run lines up with upstream scripts/e2e.sh.
Write-Result 'SKIP' 'probe' 'server-only (gliff-probe protocols, gpu, surfaces, round-trips)'
Write-Result 'SKIP' 'pipeline' 'server-only (gliff-probe capture to 4:4:4)'
Write-Result 'SKIP' 'low-bandwidth' 'the client does not pass --low-bandwidth; sharp colour off is its Single420 session (frames-cpu)'
Write-Result 'SKIP' 'server-video-cpu' 'the client launches gliff-server --stdio --headless and does not pass --video'
Write-Result 'SKIP' 'sensitive-clipboard' 'server test; the client already refuses x-kde-passwordManagerHint'
Write-Result 'SKIP' 'rotated-output' 'server capture; the client does not rotate the remote output'
Write-Result 'SKIP' 'odd-output' 'server capture; the client asks for an even size'
Write-Result 'SKIP' 'mirror-fallback' 'server GBM fallback; the client mirrors by naming an output, which this run does not'
Write-Result 'SKIP' 'keymap-input-method' 'the client does not switch keymap through fcitx5'
Write-Result 'SKIP' 'shortcut-inhibit' 'Linux gliff client only'

try {
  if (-not ('E2eWindow' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class E2eWindow {
  [StructLayout(LayoutKind.Sequential)]
  public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr insertAfter, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
}
'@
  }

  $script:RunId = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ')
  $root = Join-Path $env:LOCALAPPDATA 'gliff-windows\e2e'
  $script:Run = Join-Path $root $script:RunId
  New-Item -ItemType Directory -Force -Path $script:Run | Out-Null
  $script:RemoteLog = Join-Path $script:Run 'remote-err.log'
  $script:Proc = $null
  $script:Check = 'remote-ready'

  $pidsBefore = Get-RemotePid
  $monBefore = Get-Monitor
  $script:Began = $true
  $ready = Invoke-Remote 'begin' $script:RunId $ServerPath
  $sig = 'unknown'
  if ([string]$ready -match 'sig=([A-Za-z0-9._-]+)') { $sig = $Matches[1] }
  Write-Result 'PASS' 'remote-ready' "Hyprland instance $sig is answering. wl-clipboard, hyprctl and gliff-server are usable. The Wayland text clipboard was saved before any write."
  $script:Check = 'remote'

  $bridge = Join-Path $script:Run 'bridge'
  New-Item -ItemType Directory -Force -Path $bridge | Out-Null
  [IO.File]::WriteAllText((Join-Path $bridge 'offer-text'), 'e2e-from-client', $script:Utf8)
  Invoke-Remote 'clip-set-text' 'e2e-from-host' | Out-Null

  $cpuConfig = Join-Path $script:Run 'cpu-config'
  $cpuLogs = Join-Path $script:Run 'cpu-logs'
  $cpuStats = Join-Path $script:Run 'cpu-stats.json'
  $cpuFrames = Join-Path $script:Run 'cpu-frames.json'
  Write-MachineConfig $cpuConfig $false $false
  Invoke-GliffClient @(
    '--headless', '--no-activate',
    '--config-dir', $cpuConfig,
    '--log-dir', $cpuLogs,
    '--stats-out', $cpuStats,
    '--frame-report', $cpuFrames,
    '--e2e-dir', $bridge,
    '--server-path', $ServerPath,
    '--ssh', $Ssh,
    $script:SshHost
  )
  $script:Hwnd = Read-OwnedHwnd $bridge
  if ($script:Hwnd -eq [IntPtr]::Zero) {
    Write-Failure 'frames-cpu' "the client did not write hwnd.txt under $script:Run"
  }
  $report = Wait-FrameReport $cpuFrames $true 45
  $count = Get-Field $report 'frames'
  $hash = [string](Get-Field $report 'sha256')
  $sampling = [string](Get-Field $report 'sampling')
  if ($null -eq $count -or [int64]$count -lt $script:Frames -or $hash -notmatch '^[0-9a-f]{64}$' -or $sampling -ne '420') {
    Write-Failure 'frames-cpu' "wanted at least $script:Frames frames, sampling 420 and a sha256. See $cpuFrames"
  }
  $stats = Read-JsonFile $cpuStats
  $shown = Get-ShownSession $stats
  $video = [string](Get-Field (Get-Field $shown 'stream') 'video')
  if (-not (Test-Decoder $video 'CPU')) {
    Write-Failure 'frames-cpu' "the stats video label is not a CPU decode. See $cpuStats"
  }
  $fresh = Add-TrackedServer $pidsBefore
  $freshList = Get-List $fresh
  if ($freshList.Count -ne 1) {
    Write-Failure 'frames-cpu' "expected one new gliff-server --stdio --headless process, found $($freshList.Count)"
  }
  $ownServer = [string]$freshList[0]
  $mons = Get-Monitor
  $newMon = @()
  foreach ($mon in (Get-List $mons)) {
    $known = $false
    foreach ($old in (Get-List $monBefore)) {
      if ($old.Name -eq $mon.Name) { $known = $true }
    }
    if (-not $known) { $newMon += $mon }
  }
  if ($newMon.Count -ne 1) {
    Write-Failure 'frames-cpu' "expected one new headless monitor, found $($newMon.Count)"
  }
  $monitorName = $newMon[0].Name
  Write-Result 'PASS' 'frames-cpu' ("{0} frames, sampling 420, sha256 {1}, video {2}. Single420 because sharp colour is off." -f $count, $hash, $video)

  $baseline = $null
  $deadline = (Get-Date).AddSeconds(15)
  while ((Get-Date) -lt $deadline) {
    $baseline = Get-AppliedResize (Read-JsonFile $cpuStats)
    if ($null -ne $baseline) { break }
    Start-Sleep -Milliseconds 250
  }
  if ($null -eq $baseline) {
    Write-Failure 'resize' "no applied resize in $cpuStats"
  }
  $baseW = [int](Get-Field $baseline 'width')
  $baseH = [int](Get-Field $baseline 'height')
  $owner = [uint32]0
  [void][E2eWindow]::GetWindowThreadProcessId($script:Hwnd, [ref]$owner)
  if ($owner -ne [uint32]$script:Proc.Id) {
    Write-Failure 'resize' 'the hwnd file is not this client process'
  }
  $rect = New-Object E2eWindow+RECT
  [void][E2eWindow]::GetWindowRect($script:Hwnd, [ref]$rect)
  $flags = [uint32]0x0016
  $grownW = ($rect.Right - $rect.Left) + 80
  $grownH = ($rect.Bottom - $rect.Top) + 64
  $moved = [E2eWindow]::SetWindowPos($script:Hwnd, [IntPtr]::Zero, 0, 0, $grownW, $grownH, $flags)
  if (-not $moved) {
    Write-Failure 'resize' 'SetWindowPos failed on the client window'
  }
  $wantW = $baseW + 80
  $wantH = $baseH + 64
  $applied = $null
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    $record = Get-AppliedResize (Read-JsonFile $cpuStats)
    if ($null -ne $record -and [int](Get-Field $record 'width') -eq $wantW -and [int](Get-Field $record 'height') -eq $wantH) {
      $applied = $record
      break
    }
    Start-Sleep -Milliseconds 250
  }
  if ($null -eq $applied) {
    Write-Failure 'resize' "stats did not record an applied ${wantW}x${wantH} resize. See $cpuStats"
  }
  $sized = $false
  $deadline = (Get-Date).AddSeconds(15)
  while ((Get-Date) -lt $deadline) {
    foreach ($mon in (Get-List (Get-Monitor))) {
      if ($mon.Name -eq $monitorName -and $mon.Width -eq $wantW -and $mon.Height -eq $wantH) {
        $sized = $true
      }
    }
    if ($sized) { break }
    Start-Sleep -Milliseconds 500
  }
  if (-not $sized) {
    Write-Failure 'resize' "monitor $monitorName did not become ${wantW}x${wantH}"
  }
  Write-Result 'PASS' 'resize' "client window grew by 80x64; applied view and headless monitor are ${wantW}x${wantH}"

  $localText = $false
  $remoteText = $false
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline) {
    $recv = Join-Path $bridge 'recv-text'
    if (-not $localText -and (Test-Path -LiteralPath $recv)) {
      if ([IO.File]::ReadAllText($recv) -eq 'e2e-from-host') { $localText = $true }
    }
    if (-not $remoteText -and (Get-RemoteText) -eq 'e2e-from-client') { $remoteText = $true }
    if ($localText -and $remoteText) { break }
    Start-Sleep -Seconds 1
  }
  if (-not $localText -or -not $remoteText) {
    Write-Failure 'clipboard-text' "text did not arrive both ways. See $bridge and $script:RemoteLog"
  }
  Write-Result 'PASS' 'clipboard-text' 'host to client and client to host'

  $octet = New-Object byte[] 1048576
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($octet)
  $offerOctet = Join-Path $bridge 'offer-octet'
  [IO.File]::WriteAllBytes($offerOctet, $octet)
  Remove-Item -LiteralPath (Join-Path $bridge 'offer-text') -ErrorAction SilentlyContinue
  $localOctetHash = Get-FileSha256 $offerOctet
  $remoteOctet = $false
  $deadline = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $deadline) {
    $pasted = Get-HashLine (Invoke-Remote 'clip-get-octet' $script:RunId)
    if ($pasted.ContainsKey('octet') -and $pasted['octet'] -eq $localOctetHash) {
      $remoteOctet = $true
      break
    }
    Start-Sleep -Seconds 1
  }
  if (-not $remoteOctet) {
    Write-Failure 'clipboard-binary' 'the host did not paste the 1 MiB client offer'
  }
  $hostOctet = Get-HashLine (Invoke-Remote 'clip-set-octet' $script:RunId)
  if (-not $hostOctet.ContainsKey('octet')) {
    Write-Failure 'clipboard-binary' 'the host did not publish its 1 MiB item'
  }
  $recvOctet = Join-Path $bridge 'recv-octet'
  $gotHost = $false
  $deadline = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $deadline) {
    if ((Test-Path -LiteralPath $recvOctet) -and (Get-FileSha256 $recvOctet) -eq $hostOctet['octet']) {
      $gotHost = $true
      break
    }
    Start-Sleep -Milliseconds 500
  }
  if (-not $gotHost) {
    Write-Failure 'clipboard-binary' "the client did not store the host 1 MiB item. See $bridge"
  }
  Write-Result 'PASS' 'clipboard-binary' '1 MiB application/octet-stream both ways'

  Remove-Item -LiteralPath $offerOctet -ErrorAction SilentlyContinue
  $offerFiles = Join-Path $bridge 'offer-files'
  New-Item -ItemType Directory -Force -Path (Join-Path $offerFiles 'photos\sub') | Out-Null
  $bin = New-Object byte[] 65536
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bin)
  [IO.File]::WriteAllBytes((Join-Path $offerFiles 'photos\a.bin'), $bin)
  [IO.File]::WriteAllText((Join-Path $offerFiles 'photos\sub\b.txt'), 'from-client', $script:Utf8)
  [IO.File]::WriteAllText((Join-Path $offerFiles 'solo.txt'), 'solo-client', $script:Utf8)
  $localTree = Get-TreeHash $offerFiles
  $remoteTree = $false
  $deadline = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $deadline) {
    $pastedTree = Get-HashLine (Invoke-Remote 'hash-uris')
    if (Test-SameHash $localTree $pastedTree) {
      $remoteTree = $true
      break
    }
    Start-Sleep -Seconds 1
  }
  if (-not $remoteTree) {
    Write-Failure 'clipboard-files' 'the host did not receive the client file tree'
  }
  $hostTree = Get-HashLine (Invoke-Remote 'offer-tree' $script:RunId)
  $recvFiles = Join-Path $bridge 'recv-files'
  $gotTree = $false
  $deadline = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $deadline) {
    if ((Test-Path -LiteralPath $recvFiles) -and (Test-SameHash $hostTree (Get-TreeHash $recvFiles))) {
      $gotTree = $true
      break
    }
    Start-Sleep -Milliseconds 500
  }
  if (-not $gotTree) {
    Write-Failure 'clipboard-files' "the client did not store the host file tree. See $recvFiles"
  }
  Write-Result 'PASS' 'clipboard-files' 'photos/a.bin (64 KiB), photos/sub/b.txt and solo.txt both ways'

  $stats = Read-JsonFile $cpuStats
  $sent = Get-List (Get-Field (Get-Field $stats 'input') 'keymap_sent')
  if ($sent.Count -lt 1) {
    Write-Failure 'keymap' 'input.keymap_sent is empty'
  }
  $devices = Invoke-Remote 'devices'
  $sawKeyboard = $false
  foreach ($line in ($devices -split "`n")) {
    if ($line.ToLower().Contains('gliff')) { $sawKeyboard = $true }
  }
  if (-not $sawKeyboard) {
    Write-Failure 'keymap' 'hyprctl devices lists no keyboard whose name contains gliff'
  }
  Write-Result 'PASS' 'keymap' 'a keymap was sent and a gliff virtual keyboard is present'

  if ($IncludeTyping) {
    Invoke-Remote 'type-begin' $script:RunId | Out-Null
    $script:Typing = $true
    [IO.File]::WriteAllText((Join-Path $bridge 'type.txt'), 'gliffe2e', $script:Utf8)
    $done = Join-Path $bridge 'type.done'
    $typedOk = $false
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
      if (Test-Path -LiteralPath $done) {
        $body = Get-RemoteTextFromType
        if ($body -eq 'gliffe2e') { $typedOk = $true; break }
      }
      Start-Sleep -Milliseconds 300
    }
    Invoke-Remote 'type-end' $script:RunId | Out-Null
    $script:Typing = $false
    if (-not $typedOk) {
      Write-Failure 'typing' "the focused terminal did not receive gliffe2e. See $bridge and $script:RemoteLog. This check assumes a US layout on this machine."
    }
    Write-Result 'PASS' 'typing' 'gliffe2e landed in the terminal the script started'
  } else {
    Write-Result 'SKIP' 'typing' 'opt in with -IncludeTyping. It focuses a terminal on the Linux host and moves that pointer. Positions are US scan codes, so the layout on this machine must be US.'
  }

  $stats = Read-JsonFile $cpuStats
  $shown = Get-ShownSession $stats
  $retriesBefore = 0
  if ($null -ne (Get-Field $shown 'retries')) { $retriesBefore = [int](Get-Field $shown 'retries') }
  $pidsAtDrop = Get-RemotePid
  Invoke-Remote 'kill' $ownServer | Out-Null
  $resumed = $false
  $sawGap = $false
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline) {
    $stats = Read-JsonFile $cpuStats
    $shown = Get-ShownSession $stats
    $status = [string](Get-Field $shown 'status')
    if ($null -eq $shown -or $status -eq 'reconnecting' -or $status -eq 'connecting') { $sawGap = $true }
    if ($status -eq 'gave_up') {
      Write-Failure 'reconnect' "the client gave up. See $cpuStats"
    }
    if ($sawGap -and $status -eq 'streaming') {
      $retriesNow = [int](Get-Field $shown 'retries')
      $framesNow = [int64](Get-Field $shown 'frames')
      if ($retriesNow -gt $retriesBefore -and $framesNow -ge $script:Frames) {
        $resumed = $true
        break
      }
    }
    Start-Sleep -Milliseconds 200
  }
  if (-not $resumed) {
    Write-Failure 'reconnect' "the session did not return to streaming with a higher retry count. See $cpuStats"
  }
  $afterDrop = Get-FreshPid $pidsAtDrop (Get-RemotePid)
  $afterList = Get-List $afterDrop
  if ($afterList.Count -ne 1) {
    Write-Failure 'reconnect' "expected one new headless server after the drop, found $($afterList.Count)"
  }
  $script:ServerPids += [string]$afterList[0]
  Write-Result 'PASS' 'reconnect' 'the headless server was killed; the client streamed again'

  Close-GliffClient

  $sharpConfig = Join-Path $script:Run 'sharp-config'
  $sharpLogs = Join-Path $script:Run 'sharp-logs'
  $sharpStats = Join-Path $script:Run 'sharp-stats.json'
  $sharpFrames = Join-Path $script:Run 'sharp-frames.json'
  $sharpBridge = Join-Path $script:Run 'sharp-bridge'
  Write-MachineConfig $sharpConfig $true $false
  $beforeSharp = Get-RemotePid
  Invoke-GliffClient @(
    '--headless', '--no-activate', '--no-clipboard',
    '--exit-after-frames', "$script:Frames",
    '--config-dir', $sharpConfig,
    '--log-dir', $sharpLogs,
    '--stats-out', $sharpStats,
    '--frame-report', $sharpFrames,
    '--e2e-dir', $sharpBridge,
    '--server-path', $ServerPath,
    '--ssh', $Ssh,
    $script:SshHost
  )
  $script:Hwnd = Read-OwnedHwnd $sharpBridge
  $sharpReport = Wait-FrameReport $sharpFrames $false 45
  if ($null -ne $script:Proc -and -not $script:Proc.HasExited) {
    if (-not $script:Proc.WaitForExit(15000)) { Close-GliffClient }
  }
  Close-GliffClient
  $null = Add-TrackedServer $beforeSharp
  $sharpCount = Get-Field $sharpReport 'frames'
  $sharpSampling = [string](Get-Field $sharpReport 'sampling')
  if ($null -eq $sharpCount -or [int64]$sharpCount -lt $script:Frames -or $sharpSampling -ne '444') {
    Write-Failure 'frames-sharp' "wanted sampling 444. See $sharpFrames"
  }
  Write-Result 'PASS' 'frames-sharp' 'sharp colour, sampling 444 (Dual420)'

  $gpuConfig = Join-Path $script:Run 'gpu-config'
  $gpuLogs = Join-Path $script:Run 'gpu-logs'
  $gpuStats = Join-Path $script:Run 'gpu-stats.json'
  $gpuFrames = Join-Path $script:Run 'gpu-frames.json'
  $gpuBridge = Join-Path $script:Run 'gpu-bridge'
  Write-MachineConfig $gpuConfig $false $true
  $beforeGpu = Get-RemotePid
  Invoke-GliffClient @(
    '--headless', '--no-activate', '--no-clipboard',
    '--exit-after-frames', "$script:Frames",
    '--config-dir', $gpuConfig,
    '--log-dir', $gpuLogs,
    '--stats-out', $gpuStats,
    '--frame-report', $gpuFrames,
    '--e2e-dir', $gpuBridge,
    '--server-path', $ServerPath,
    '--ssh', $Ssh,
    $script:SshHost
  )
  $script:Hwnd = Read-OwnedHwnd $gpuBridge
  $gpuReport = Wait-FrameReport $gpuFrames $false 45
  $gpuStatsObj = $null
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    $gpuStatsObj = Read-JsonFile $gpuStats
    $gpuShown = Get-ShownSession $gpuStatsObj
    $gpuVideo = [string](Get-Field (Get-Field $gpuShown 'stream') 'video')
    if ($gpuVideo) { break }
    if ($null -ne $script:Proc -and $script:Proc.HasExited) { break }
    Start-Sleep -Milliseconds 250
  }
  if ($null -ne $script:Proc -and -not $script:Proc.HasExited) { Close-GliffClient }
  Close-GliffClient
  $null = Add-TrackedServer $beforeGpu
  $gpuCount = Get-Field $gpuReport 'frames'
  if ($null -eq $gpuCount -or [int64]$gpuCount -lt $script:Frames) {
    Write-Failure 'frames-gpu' "no decoded frames. See $gpuFrames"
  }
  $gpuShown = Get-ShownSession $gpuStatsObj
  $gpuVideo = [string](Get-Field (Get-Field $gpuShown 'stream') 'video')
  if (Test-Decoder $gpuVideo 'GPU') {
    Write-Result 'PASS' 'frames-gpu' "video $gpuVideo"
  } elseif (Test-Decoder $gpuVideo 'CPU') {
    Write-Result 'SKIP' 'frames-gpu' "frames arrived but this machine decoded on the CPU ($gpuVideo)"
  } else {
    Write-Failure 'frames-gpu' "frames arrived but the video label is missing. See $gpuStats"
  }

  Write-Result 'PASS' 'done' "evidence is in $script:Run"
} catch {
  if (-not $script:Failed) {
    Write-Result 'FAIL' 'script' $_.Exception.Message
    $script:Failed = $true
  }
} finally {
  Clear-Run
}

if ($script:Failed) { exit 1 }
[Console]::Out.WriteLine('E2E PASS')
[Console]::Out.Flush()
exit 0
